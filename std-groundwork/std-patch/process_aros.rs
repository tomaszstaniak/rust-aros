//! Child processes on AROS ABIv1.
//!
//! posixc's `vfork` cannot be used on mainline AROS, and AROS starts a
//! program from a command line, not from an argument vector. A `Command`
//! therefore becomes one quoted line that the shell runs through
//! `SystemTagList` (`rs_proc_run` in libc-aros).
//!
//! The call is synchronous, so each child gets a thread that makes it and
//! records the return code. The thread also holds the child's ends of the
//! pipes and closes them when the command has ended, which is what gives a
//! reader of the parent's ends its end of file. Waiting is a condition
//! variable; nothing is polled.
//!
//! Limits: `kill` sends the Ctrl-C break signal, which a command honours
//! only if it checks for it; `env_clear`, `uid`, `gid`, `groups`, process
//! groups and `pre_exec` closures have no effect; a bare command name is
//! looked up by the shell, so a missing one is reported by the exit status
//! of the shell and not by `spawn`.
#![forbid(unsafe_op_in_unsafe_fn)]

use libc::c_int;

use super::common::*;
use crate::ffi::{CString, c_char, c_long, c_void};
use crate::io::{self, ErrorKind};
use crate::num::NonZero;
use crate::os::unix::ffi::OsStrExt;
use crate::process::StdioPipes;
use crate::sync::atomic::{AtomicU32, Ordering};
use crate::sync::{Arc, Condvar, Mutex};
use crate::{fmt, ptr};

unsafe extern "C" {
    fn rs_proc_run(
        command: *const c_char,
        cwd: *const c_char,
        fd_in: c_int,
        fd_out: c_int,
        fd_err: c_int,
        keys: *const *const c_char,
        values: *const *const c_char,
        count: usize,
        token: *const c_void,
        status: *mut c_int,
    ) -> c_long;
    fn rs_proc_break(token: *const c_void) -> c_int;
}

/// What the thread of a child leaves behind: the return code of the
/// command, or the DOS error that kept it from starting.
type Outcome = Result<c_int, c_long>;

struct Shared {
    outcome: Mutex<Option<Outcome>>,
    ended: Condvar,
}

/// Appends `arg` to a shell line. The shell's escape character is `*`.
fn quote_into(arg: &[u8], line: &mut Vec<u8>) {
    let plain = !arg.is_empty()
        && !arg.iter().any(|&b| matches!(b, b' ' | b'\t' | b'\n' | b'"' | b'*' | b';' | b'<' | b'>' | b'|' | b'$' | b'`'));
    if plain {
        line.extend_from_slice(arg);
        return;
    }
    line.push(b'"');
    for &b in arg {
        match b {
            b'"' => line.extend_from_slice(b"*\""),
            b'*' => line.extend_from_slice(b"**"),
            b'\n' => line.extend_from_slice(b"*N"),
            _ => line.push(b),
        }
    }
    line.push(b'"');
}

/// A program linked with -nix gets Unix path names from posixc (argv[0], so
/// current_exe, and getcwd): "/RAM/dir/prog". The shell and DOS Lock() take
/// AmigaDOS names, "RAM:dir/prog". Converts those forms, as posixc does for
/// its own calls; a name with a volume or device part is left alone, and so
/// is everything when the program does not use Unix names.
fn dos_path(path: &[u8]) -> Vec<u8> {
    let unix_names = crate::env::current_dir().is_ok_and(|d| d.as_os_str().as_bytes().first() == Some(&b'/'));
    if !unix_names || path.contains(&b':') {
        return path.to_vec();
    }
    // "." is dropped; ".." is an empty part, which DOS reads as the parent.
    let mut parts = path
        .split(|&b| b == b'/')
        .filter(|c| !c.is_empty() && *c != b".")
        .map(|c| if c == b".." { &b""[..] } else { c });
    let mut out = Vec::new();
    if path.first() == Some(&b'/') {
        match parts.next() {
            Some(volume) if !volume.is_empty() => {
                out.extend_from_slice(volume);
                out.push(b':');
            }
            _ => return path.to_vec(),
        }
    }
    for (i, part) in parts.enumerate() {
        if i > 0 {
            out.push(b'/');
        }
        out.extend_from_slice(part);
    }
    out
}

fn c_string(bytes: &[u8]) -> io::Result<CString> {
    CString::new(bytes)
        .map_err(|_| io::const_error!(ErrorKind::InvalidInput, "nul byte found in provided data"))
}

fn stream(stdio: &ChildStdio) -> c_int {
    stdio.fd().unwrap_or(-1)
}

////////////////////////////////////////////////////////////////////////////////
// Command
////////////////////////////////////////////////////////////////////////////////

impl Command {
    pub fn spawn(
        &mut self,
        default: Stdio,
        needs_stdin: bool,
    ) -> io::Result<(Process, StdioPipes)> {
        if self.saw_nul() {
            return Err(io::const_error!(
                ErrorKind::InvalidInput,
                "nul byte found in provided data",
            ));
        }
        if self.get_chroot().is_some() {
            return Err(io::const_error!(ErrorKind::Unsupported, "chroot not supported on AROS"));
        }

        // A program named by a path can be checked here. A bare name may be
        // a shell command, a resident or on the shell's path.
        let program = self.get_program().to_owned();
        let named_by_path = program.as_bytes().iter().any(|&b| b == b':' || b == b'/');
        if named_by_path && self.get_current_dir().is_none() {
            crate::fs::metadata(&program)?;
        }
        if let Some(dir) = self.get_current_dir() {
            if !crate::fs::metadata(dir)?.is_dir() {
                return Err(io::const_error!(ErrorKind::NotADirectory, "not a directory"));
            }
        }

        let mut line = Vec::new();
        quote_into(&dos_path(program.as_bytes()), &mut line);
        for arg in self.get_args() {
            line.push(b' ');
            quote_into(arg.as_bytes(), &mut line);
        }
        let line = c_string(&line)?;
        let cwd = match self.get_current_dir() {
            Some(dir) => Some(c_string(&dos_path(dir.as_os_str().as_bytes()))?),
            None => None,
        };
        let mut keys = Vec::new();
        let mut values = Vec::new();
        for (key, value) in self.get_envs() {
            keys.push(c_string(key.as_bytes())?);
            values.push(match value {
                Some(value) => Some(c_string(value.as_bytes())?),
                None => None,
            });
        }

        let (ours, theirs) = self.setup_io(default, needs_stdin)?;
        // Ids start where libc-aros expects them (RS_PROC_FIRST_ID), so that
        // `libc::kill(child.id())` reaches the child.
        static NEXT_ID: AtomicU32 = AtomicU32::new(0x4000_0000);
        let id = NEXT_ID.fetch_add(1, Ordering::Relaxed);
        let shared = Arc::new(Shared { outcome: Mutex::new(None), ended: Condvar::new() });
        let thread_shared = shared.clone();
        crate::thread::Builder::new()
            .name("child process".to_owned())
            .spawn(move || {
                let key_pointers: Vec<*const c_char> = keys.iter().map(|k| k.as_ptr()).collect();
                let value_pointers: Vec<*const c_char> =
                    values.iter().map(|v| v.as_ref().map_or(ptr::null(), |v| v.as_ptr())).collect();
                let mut status: c_int = 0;
                let error = unsafe {
                    rs_proc_run(
                        line.as_ptr(),
                        cwd.as_ref().map_or(ptr::null(), |dir| dir.as_ptr()),
                        stream(&theirs.stdin),
                        stream(&theirs.stdout),
                        stream(&theirs.stderr),
                        key_pointers.as_ptr(),
                        value_pointers.as_ptr(),
                        key_pointers.len(),
                        id as usize as *const c_void,
                        &mut status,
                    )
                };
                // Closing the child's ends lets the parent's readers finish;
                // do it before anyone is told that the child has ended.
                drop(theirs);
                let outcome = if error == 0 { Ok(status) } else { Err(error) };
                *thread_shared.outcome.lock().unwrap_or_else(|e| e.into_inner()) = Some(outcome);
                thread_shared.ended.notify_all();
            })?;

        Ok((Process { id, shared, status: None }, ours))
    }

    pub fn exec(&mut self, default: Stdio) -> io::Error {
        match self.spawn(default, true) {
            Ok((mut process, _pipes)) => match process.wait() {
                Ok(status) => crate::process::exit(status.code().unwrap_or(1)),
                Err(error) => error,
            },
            Err(error) => error,
        }
    }
}

////////////////////////////////////////////////////////////////////////////////
// Processes
////////////////////////////////////////////////////////////////////////////////

pub struct Process {
    /// A number of our own, which `libc::kill` of libc-aros understands.
    id: u32,
    shared: Arc<Shared>,
    status: Option<ExitStatus>,
}

impl Process {
    pub fn id(&self) -> u32 {
        self.id
    }

    pub fn kill(&self) -> io::Result<()> {
        if self.status.is_none() {
            unsafe { rs_proc_break(self.id as usize as *const c_void) };
        }
        Ok(())
    }

    pub fn send_signal(&self, _signal: i32) -> io::Result<()> {
        self.kill()
    }

    pub fn send_process_group_signal(&self, _signal: i32) -> io::Result<()> {
        self.kill()
    }

    fn finish(&mut self, outcome: Outcome) -> io::Result<ExitStatus> {
        match outcome {
            Ok(code) => {
                let status = ExitStatus::new(code << 8);
                self.status = Some(status);
                Ok(status)
            }
            Err(_) => {
                Err(io::const_error!(ErrorKind::Other, "the shell could not run the command"))
            }
        }
    }

    pub fn wait(&mut self) -> io::Result<ExitStatus> {
        if let Some(status) = self.status {
            return Ok(status);
        }
        let shared = self.shared.clone();
        let mut outcome = shared.outcome.lock().unwrap_or_else(|e| e.into_inner());
        loop {
            if let Some(outcome) = *outcome {
                return self.finish(outcome);
            }
            outcome = shared.ended.wait(outcome).unwrap_or_else(|e| e.into_inner());
        }
    }

    pub fn try_wait(&mut self) -> io::Result<Option<ExitStatus>> {
        if let Some(status) = self.status {
            return Ok(Some(status));
        }
        let outcome = *self.shared.outcome.lock().unwrap_or_else(|e| e.into_inner());
        match outcome {
            Some(outcome) => self.finish(outcome).map(Some),
            None => Ok(None),
        }
    }
}

/// The return code of the command in the place where Unix keeps an exit
/// code, so that `ExitStatusExt` reads it the usual way.
#[derive(PartialEq, Eq, Clone, Copy, Debug, Default)]
pub struct ExitStatus(c_int);

impl ExitStatus {
    pub fn new(status: c_int) -> ExitStatus {
        ExitStatus(status)
    }

    pub fn exit_ok(&self) -> Result<(), ExitStatusError> {
        match NonZero::try_from(self.0) {
            Ok(failure) => Err(ExitStatusError(failure)),
            Err(_) => Ok(()),
        }
    }

    pub fn code(&self) -> Option<i32> {
        Some(self.0 >> 8)
    }

    pub fn signal(&self) -> Option<i32> {
        None
    }

    pub fn core_dumped(&self) -> bool {
        false
    }

    pub fn stopped_signal(&self) -> Option<i32> {
        None
    }

    pub fn continued(&self) -> bool {
        false
    }

    pub fn into_raw(&self) -> c_int {
        self.0
    }
}

impl From<c_int> for ExitStatus {
    fn from(a: c_int) -> ExitStatus {
        ExitStatus(a)
    }
}

impl fmt::Display for ExitStatus {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "exit code: {}", self.0 >> 8)
    }
}

#[derive(PartialEq, Eq, Clone, Copy, Debug)]
pub struct ExitStatusError(NonZero<c_int>);

impl Into<ExitStatus> for ExitStatusError {
    fn into(self) -> ExitStatus {
        ExitStatus(self.0.into())
    }
}

impl ExitStatusError {
    pub fn code(self) -> Option<NonZero<i32>> {
        ExitStatus(self.0.into()).code().map(|st| st.try_into().unwrap())
    }
}
