#!/usr/bin/env python3
"""Teach a copy of rust-src's `std` about target_os = "aros".

Usage: patch-std.py <path to library/std/src>

AROS is a unix-family target for std's purposes: real pthreads, real POSIX
file I/O. What it lacks (fork, mmap, dynamic loading) std can live without.
Every edit below adds "aros" next to an existing small target, usually haiku,
so the diff stays reviewable against upstream.
"""
import os, re, sys

STD = sys.argv[1]

def edit(rel, fn):
    p = os.path.join(STD, rel)
    s = open(p).read()
    t = fn(s)
    if t == s:
        sys.exit(f"  {rel}: an edit found nothing to change; std differs from the supported version")
    else:
        open(p, "w").write(t)
        print(f"  patched {rel}")

def add_after(s, anchor, extra, count=1):
    assert anchor in s, f"anchor not found: {anchor!r}"
    return s.replace(anchor, anchor + extra, count)

print("patching std at", STD)
# .patched is written after the last step; .patching marks a run that has
# begun. The edits are not idempotent, so a copy with .patching and without
# .patched (a step failed, or the run was stopped) is refused, not completed.
marker = os.path.join(STD, "os/aros/.patched")
partial = os.path.join(STD, "os/aros/.patching")
if os.path.exists(marker):
    print("  already patched; restore a clean rust-src copy to re-apply"); sys.exit(0)
if os.path.exists(partial):
    sys.exit("  an earlier run stopped part-way; restore a clean rust-src copy")
os.makedirs(os.path.join(STD, "os/aros"), exist_ok=True)
open(partial, "w").write("aros std patch in progress\n")

# 1. os::aros module: raw types and MetadataExt, modelled on os::haiku.
os.makedirs(os.path.join(STD, "os/aros"), exist_ok=True)
for f in ("mod.rs", "raw.rs", "fs.rs"):
    src = open(os.path.join(STD, "os/haiku", f)).read().replace("haiku", "aros").replace("Haiku", "AROS")
    # haiku's fs.rs carries per-item stability for st_crtime; strip duplicate attrs
    src = re.sub(r'#\[stable\(feature = "metadata_ext2", since = "[0-9.]+"\)\]\n(\s*#\[stable)', r'\1', src)
    open(os.path.join(STD, "os/aros", f), "w").write(src)
print("  created os/aros/{mod,raw,fs}.rs from os/haiku")

edit("os/mod.rs", lambda s: add_after(s, '#[cfg(target_os = "haiku")]\npub mod haiku;', '\n#[cfg(target_os = "aros")]\npub mod aros;'))
edit("os/unix/mod.rs", lambda s: add_after(s, '    #[cfg(target_os = "haiku")]\n    pub use crate::os::haiku::*;', '\n    #[cfg(target_os = "aros")]\n    pub use crate::os::aros::*;'))

# 2. args: AROS' C startup hands argc/argv to main; use the "really_init"
#    path that stores them from the main() entry, like haiku does.
edit("sys/args/unix.rs", lambda s: s.replace('    target_os = "haiku",\n', '    target_os = "haiku",\n    target_os = "aros",\n', 1))

# 3. random: route AROS through the libc-aros getentropy adapter.
edit("sys/random/mod.rs", lambda s: add_after(s, '    target_os = "emscripten" => {\n        mod getentropy;\n        pub use getentropy::fill_bytes;\n    }',
     '\n    target_os = "aros" => {\n        mod getentropy;\n        pub use getentropy::fill_bytes;\n    }'))

# 4. current_exe: nothing like /proc; fall back to the argv[0]-based search
#    that redox/haiku use.
edit("sys/paths/unix.rs", lambda s: add_after(s, '#[cfg(target_os = "rtems")]\npub fn current_exe() -> io::Result<PathBuf> {\n    crate::fs::read_to_string("sys:exe").map(PathBuf::from)\n}',
     '\n\n#[cfg(target_os = "aros")]\npub fn current_exe() -> io::Result<PathBuf> {\n    // argv[0] is the word typed in the Shell. Without a directory in it\n    // the program\'s home directory completes the name. A program started\n    // from Workbench has no arguments; its startup message names it.\n    let program = crate::env::args_os().next().map(PathBuf::from);\n    if let Some(program) = &program {\n        if program.is_absolute() || crate::os::unix::ffi::OsStrExt::as_bytes(program.as_os_str()).contains(&b\':\') {\n            return Ok(program.clone());\n        }\n    }\n    unsafe extern "C" {\n        fn rs_program_path(file: *const libc::c_char, buf: *mut libc::c_char, size: usize) -> libc::c_int;\n    }\n    let file = match &program {\n        Some(program) => {\n            let Some(file) = program.file_name() else { return Ok(program.clone()) };\n            Some(crate::ffi::CString::new(crate::os::unix::ffi::OsStrExt::as_bytes(file))?)\n        }\n        None => None,\n    };\n    let file = file.as_ref().map_or(crate::ptr::null(), |f| f.as_ptr());\n    let mut buf = vec![0u8; 256];\n    loop {\n        if unsafe { rs_program_path(file, buf.as_mut_ptr().cast(), buf.len()) } == 0 {\n            let len = buf.iter().position(|&b| b == 0).unwrap_or(buf.len());\n            buf.truncate(len);\n            return Ok(PathBuf::from(<OsString as crate::os::unix::ffi::OsStringExt>::from_vec(buf)));\n        }\n        let error = io::Error::last_os_error();\n        if error.raw_os_error() != Some(libc::ERANGE) || buf.len() >= 1 << 16 {\n            return Err(error);\n        }\n        let len = buf.len() * 2;\n        buf.resize(len, 0);\n    }\n}'))

# 5. thread names: no pthread_setname_np semantics worth relying on; opt out
#    like l4re/aix so set_name becomes a no-op.
edit("sys/thread/mod.rs", lambda s: s.replace('            target_os = "aix",\n            target_os = "wasi",\n        )))]\n        pub use unix::set_name;',
     '            target_os = "aix",\n            target_os = "aros",\n            target_os = "wasi",\n        )))]\n        pub use unix::set_name;', 1))

# 6. stat times: handled in the libc crate, whose `stat` exposes st_atime/st_atime_nsec.

# 7. os::aros::fs came from haiku, which has a creation time; AROS' stat has none.
def drop_crtime(s):
    # remove each st_crtime* item together with the attribute line above it
    s = re.sub(r'\n\s*#\[stable\([^\n]*\)\]\n\s*fn st_crtime(_nsec)?\(&self\) -> i64;', '', s)
    s = re.sub(r'\n\s*fn st_crtime(_nsec)?\(&self\) -> i64 \{[^}]*\}', '', s)
    return s
edit("os/aros/fs.rs", drop_crtime)

# 8. thread names: the opt-out above removes unix::set_name; provide a no-op.
edit("sys/thread/mod.rs", lambda s: add_after(s, '        pub use unix::set_name;', '\n        #[cfg(target_os = "aros")]\n        pub fn set_name(_name: &crate::ffi::CStr) {}'))

# 9a. linger has 8-byte fields on AROS; the libc struct carries padding fields.
edit("sys/net/connection/socket/unix.rs", lambda s: s.replace(
    '            l_linger: cmp::min(linger.unwrap_or_default().as_secs(), c_int::MAX as u64) as c_int,\n        };',
    '            l_linger: cmp::min(linger.unwrap_or_default().as_secs(), c_int::MAX as u64) as c_int,\n            #[cfg(all(target_os = "aros", not(target_abi = "abiv1")))] __pad0: 0,\n            #[cfg(all(target_os = "aros", not(target_abi = "abiv1")))] __pad1: 0,\n        };', 1))

# 9. pid_t is 64-bit on AROS while the process_group API takes i32.
edit("os/unix/process.rs", lambda s: s.replace('self.as_inner_mut().pgroup(pgroup);', 'self.as_inner_mut().pgroup(pgroup as _);', 1))
# 9b. errno lives behind ___geterrnoptr() on ABIv11 and behind stdc.library's
#     __stdc_geterrnoptr() on mainline (x86_64 ABIv1, target_abi "abiv1").
edit("sys/io/error/unix.rs", lambda s: add_after(s, '    #[cfg_attr(target_os = "haiku", link_name = "_errnop")]', '\n    #[cfg_attr(all(target_os = "aros", not(target_abi = "abiv1")), link_name = "___geterrnoptr")]\n    #[cfg_attr(all(target_os = "aros", target_abi = "abiv1"), link_name = "__stdc_geterrnoptr")]'))

# 9c. Skip the standard-fd sanitising: our poll() is bsdsocket's WaitSelect and
#     does not accept console file descriptors, and stdio is always open on AROS.
def skip_fd_sanitise(s):
    s = s.replace('            target_os = "rtems",\n            // The poll on Darwin', '            target_os = "rtems",\n            target_os = "aros",\n            // The poll on Darwin', 1)
    s = s.replace('            target_os = "horizon",\n            target_os = "vita",\n        )))]\n        {', '            target_os = "horizon",\n            target_os = "vita",\n            target_os = "aros",\n        )))]\n        {', 1)
    return s
edit("sys/pal/unix/mod.rs", skip_fd_sanitise)

# AROS implements FD_CLOEXEC through fcntl, not the BSD FIOCLEX ioctl.
# Both complementary cfg lists must choose the same implementation.
def cloexec_with_fcntl(s):
    first = s.index('    pub fn set_cloexec(')
    start = s.rfind('    #[cfg(', 0, first)
    end = s.index('    pub fn set_nonblocking(', first)
    assert start >= 0, "set_cloexec cfg missing"
    block = s[start:end]
    anchor = '        target_os = "haiku",\n'
    assert block.count(anchor) == 2, "set_cloexec cfg anchors changed"
    block = block.replace(anchor, anchor + '        target_os = "aros",\n')
    return s[:start] + block + s[end:]
edit("sys/fd/unix.rs", cloexec_with_fcntl)

# 9d. The null device is NIL: on AROS.
edit("sys/process/unix/common.rs", lambda s: add_after(s, '    target_os = "vxworks" => {\n        const DEV_NULL: &CStr = c"/null";\n    }', '\n    target_os = "aros" => {\n        const DEV_NULL: &CStr = c"NIL:";\n    }'))

# 9e. read_output needs poll() on non-blocking pipes, which AROS cannot do;
#     substitute a thread-based version (source kept beside this script).
HERE = os.path.dirname(os.path.abspath(__file__))
_ro = open(os.path.join(HERE, "read_output_aros.rs")).read()
edit("sys/process/unix/common.rs", lambda s: s.replace("pub fn read_output(\n    out: ChildPipe,", _ro + "pub fn read_output(\n    out: ChildPipe,", 1))

# 9e2. Mainline (ABIv1): posixc's vfork cannot be used, so Command runs through
#      the shell on a thread of its own (source kept beside this script, C
#      side in libc-aros/csrc/process_aros.c). ABIv11 keeps the vfork path.
import shutil
shutil.copyfile(os.path.join(HERE, "process_aros.rs"), os.path.join(STD, "sys/process/unix/aros.rs"))
edit("sys/process/unix/mod.rs", lambda s: add_after(s, 'cfg_select! {\n',
     '    all(target_os = "aros", target_abi = "abiv1") => {\n        mod aros;\n        use aros as imp;\n    }\n'))

# 9f. Condvar deadlines stay on CLOCK_REALTIME. The ABIv11 pthread library has
#     no pthread_condattr_setclock; mainline has it since 0f9874ae23, but both
#     turn the deadline into an interval for timer.device as the wait begins,
#     so setting the clock during a wait does not change its length and a
#     monotonic clock would gain nothing.
def condvar_realtime(s):
    # the default impl excludes these platforms, the fallback impl includes them
    s = s.replace('    target_os = "redox",\n    target_os = "teeos",\n)))]',
                  '    target_os = "redox",\n    target_os = "teeos",\n    target_os = "aros",\n)))]', 1)
    s = s.replace('    target_os = "redox",\n    target_os = "teeos",\n))]',
                  '    target_os = "redox",\n    target_os = "teeos",\n    target_os = "aros",\n))]', 1)
    return s
edit("sys/pal/unix/sync/condvar.rs", condvar_realtime)

# 9g. available_parallelism must not fail on AROS: crates unwrap it (vello_cpu
#     0.2.0 render.rs). Mainline posixc answers _SC_NPROCESSORS_ONLN (since
#     39486f585d); any failure or the ABIv11 SDK, which has no such selector,
#     reports 1: exec schedules these targets on one CPU. Kernel APIC counts
#     are not CPUs exec uses and are not consulted. (The ARM PAL in
#     sys/thread/aros.rs already returns 1.)
def parallelism_aros(s):
    anchor = '        target_os = "haiku" => {'
    assert s.count(anchor) == 1, "available_parallelism haiku arm changed"
    return s.replace(anchor, """        target_os = "aros" => {
            #[cfg(target_abi = "abiv1")]
            let cpus = unsafe { libc::sysconf(libc::_SC_NPROCESSORS_ONLN) };
            #[cfg(not(target_abi = "abiv1"))]
            let cpus: libc::c_long = 1;
            Ok(NonZero::new(if cpus > 0 { cpus as usize } else { 1 }).unwrap())
        }
""" + anchor, 1)
edit("sys/thread/unix.rs", parallelism_aros)

# 9h. File::lock/lock_shared/try_lock/try_lock_shared/unlock use flock() on a
#     fixed OS list. posixc has flock() on every AROS SDK; libc-aros routes it
#     through compat.c, which gives POSIX per-descriptor semantics in-process.
def flock_aros(s):
    anchor = '                target_vendor = "apple",\n            ) => {\n                cvt(unsafe { libc::flock('
    assert s.count(anchor) == 3, "flock lock/lock_shared/unlock arms changed"
    s = s.replace(anchor, anchor.replace('target_vendor = "apple",\n', 'target_vendor = "apple",\n                target_os = "aros",\n', 1))
    anchor = '                target_vendor = "apple",\n            ) => {\n                let result =\n                    cvt(unsafe { libc::flock('
    assert s.count(anchor) == 2, "flock try_lock arms changed"
    return s.replace(anchor, anchor.replace('target_vendor = "apple",\n', 'target_vendor = "apple",\n                target_os = "aros",\n', 1))
edit("sys/fs/unix.rs", flock_aros)

# 9g. home_dir: HOME only, never the user database. posixc's getpwuid_r opens
#     usergroup.library on the calling task's posixc base. From a pthread
#     worker that keeps the worker's base open until the program's main task
#     closes usergroup at exit, after dos.library has freed the worker's NIL:
#     handles; stdcio's __close_stdio then writes into them (mainline v1,
#     nightly 20261031). AROS joins the targets whose fallback returns None.
def home_without_userdb(s):
    anchor = '        target_os = "nuttx",\n'
    assert s.count(anchor) == 2, "home_dir fallback cfg lists changed"
    return s.replace(anchor, anchor + '        target_os = "aros",\n')
edit("sys/paths/unix.rs", home_without_userdb)

# 10. std/build.rs keeps a list of supported OSes; anything else gets restricted_std.
bp = os.path.join(STD, "..", "build.rs")
b = open(bp).read()
if '"aros"' not in b:
    b = b.replace('        || target_os == "haiku"', '        || target_os == "haiku"\n        || target_os == "aros"', 1)
    open(bp, "w").write(b); print("  patched build.rs (supported OS list)")

# 11. paths: an AmigaDOS volume or assign ends with ':' (`RAM:`, `Work:`).
#     Pushing onto one must not add '/', which there means "parent", and a
#     pushed path that names its own volume (`RAM:x`) replaces the base, as an
#     absolute path does elsewhere. Path::is_absolute is left as it is.
def aros_volume_push(s):
    anchor = """            need_sep = false
        }

        let need_clear = if cfg!(target_os = "cygwin") {"""
    assert anchor in s, "PathBuf::_push changed shape"
    s = s.replace(anchor, """            need_sep = false
        }

        // AROS: `RAM:` + `x` is `RAM:x`; `RAM:/x` would be RAM:'s parent.
        if cfg!(target_os = "aros") && buf.last() == Some(&b':') {
            need_sep = false
        }
        // AROS: a path naming its volume (`Work:x`) does not depend on `self`.
        let aros_volume = cfg!(target_os = "aros")
            && path.inner.as_encoded_bytes().split(|&b| b == b'/').next().is_some_and(|first| first.contains(&b':'));

        let need_clear = aros_volume || if cfg!(target_os = "cygwin") {""", 1)
    return s
edit("path.rs", aros_volume_push)

# 12. remove_dir_all: the modern implementation needs directory descriptors
#     (openat, fdopendir, unlinkat on a directory fd). Mainline posixc has
#     them (its open ignores O_NOFOLLOW; the entry types from the listing keep
#     std out of linked directories); the ABIv11 C library does not, and libc-aros answers ENOTSUP.
#     There, use std's path-based fallback, as std does for redox, vita, nto
#     and the other targets without directory descriptors. It takes the type
#     of each entry from the directory listing, which reports soft links as
#     links, so it does not recurse into linked directories. For the path
#     itself it uses lstat; the ABIv11 C library's lstat follows links, and
#     libc-aros answers it for the last component (rs_fs_lstat), so a link
#     given as the path is removed as a link; when the handler's answer
#     cannot be read, that lstat fails and remove_dir_all stops there rather
#     than enter what may be a linked directory. It re-checks each entry by
#     path, so it is open to a rename race between the check and the
#     removal, which the descriptor version closes. AROS has no privilege
#     separation that such a race could cross.
def remove_dir_fallback_aros(s):
    anchor = '    target_os = "l4re",\n    miri\n))]\nmod remove_dir_impl {\n    pub use crate::sys::fs::common::remove_dir_all;'
    assert anchor in s, "remove_dir_impl fallback changed shape"
    s = s.replace(anchor, anchor.replace('    target_os = "l4re",\n', '    target_os = "l4re",\n    all(target_os = "aros", not(target_abi = "abiv1")),\n'), 1)
    anchor = '    target_os = "l4re",\n    miri\n)))]\nmod remove_dir_impl {'
    assert anchor in s, "remove_dir_impl modern cfg changed shape"
    s = s.replace(anchor, anchor.replace('    target_os = "l4re",\n', '    target_os = "l4re",\n    all(target_os = "aros", not(target_abi = "abiv1")),\n'), 1)
    return s
edit("sys/fs/unix.rs", remove_dir_fallback_aros)

# 12a. remove_dir_all of a name with something after the last component. With
#      `link/` or `link/.` POSIX and the C libraries mean what the link points
#      to, and the contents of a directory elsewhere would go; here it is the
#      link, as without the ending. `..` at the end is an error before
#      anything is removed (POSIX rmdir and rm refuse it as well).
def remove_dir_all_ending(s):
    anchor = "    // FIXME: use with_native_path on all platforms\n    #[cfg(not(windows))]\n    return imp::remove_dir_all(path);\n"
    assert s.count(anchor) == 1, "remove_dir_all changed shape"
    return s.replace(anchor, """    #[cfg(target_os = "aros")]
    let path = {
        let path = path.components().as_path();
        if let Some(crate::path::Component::ParentDir) = path.components().next_back() {
            return Err(io::const_error!(
                io::ErrorKind::InvalidInput,
                "the path of a directory tree to remove ends in `..`",
            ));
        }
        path
    };
""" + anchor)
edit("sys/fs/mod.rs", remove_dir_all_ending)

# 13. Mutex relocking. std creates its pthread mutexes as PTHREAD_MUTEX_NORMAL
#     because POSIX makes relocking one from the owning thread deadlock, and a
#     second MutexGuard would alias the data. AROS pthread.library takes the
#     semaphore again instead (pthread_mutex_lock.c, ObtainSemaphore nests;
#     its deadlock branch is disabled), so relocking returned a second guard.
#     PTHREAD_MUTEX_ERRORCHECK makes it answer EDEADLK, and std's lock panics
#     on any error, which std documents for a relock. try_lock already
#     answers EBUSY for the owner of a non-recursive mutex.
def mutex_errorcheck_aros(s):
    anchor = "            cvt_nz(libc::pthread_mutexattr_settype(attr.0.get(), libc::PTHREAD_MUTEX_NORMAL))\n                .unwrap();"
    assert anchor in s, "mutex init changed shape"
    return s.replace(anchor,
        "            #[cfg(not(target_os = \"aros\"))]\n            let kind = libc::PTHREAD_MUTEX_NORMAL;\n"
        "            // AROS relocks a NORMAL mutex from its owner instead of deadlocking.\n"
        "            #[cfg(target_os = \"aros\")]\n            let kind = libc::PTHREAD_MUTEX_ERRORCHECK;\n"
        "            cvt_nz(libc::pthread_mutexattr_settype(attr.0.get(), kind)).unwrap();", 1)
edit("sys/pal/unix/sync/mutex.rs", mutex_errorcheck_aros)

# 14. temp_dir without TMPDIR: AROS has the assign T:, no /tmp. aros_paths names
#     the path profile (docs/profiles.md); without one, as in a std copy made
#     by make-std-toolchain.sh alone, names are Unix ones and posixc's -nix
#     mode reads /T as T:.
def temp_dir_aros(s):
    anchor = '            target_os = "android" => PathBuf::from("/data/local/tmp"),\n'
    assert s.count(anchor) == 1, "temp_dir changed shape"
    return s.replace(anchor, anchor +
        '            all(target_os = "aros", aros_paths = "dos") => PathBuf::from("T:"),\n'
        '            target_os = "aros" => PathBuf::from("/T"),\n')
edit("sys/paths/unix.rs", temp_dir_aros)

def aros_paths_cfg(s):
    anchor = "    'cfg(target_has_reliable_f16)',\n"
    assert s.count(anchor) == 1, "std's check-cfg list changed"
    return s.replace(anchor, "    'cfg(aros_paths, values(\"unix\", \"dos\"))',\n" + anchor)
edit("../Cargo.toml", aros_paths_cfg)

# 14a. Command forbids unwinding in the child between fork and exec. On ABIv11
#      the child is a vfork one and shares the memory, so after the first
#      command every panic of the parent aborted too.
def no_abort_after_vfork(s):
    anchor = "            crate::panic::always_abort();\n"
    assert s.count(anchor) == 1, "do_exec's child branch changed shape"
    return s.replace(anchor, "            #[cfg(not(target_os = \"aros\"))]\n" + anchor)
edit("sys/process/unix/unix.rs", no_abort_after_vfork)

# 15. env::consts: AROS by name, and what its shared libraries are called.
def env_consts_aros(s):
    anchor = '#[cfg(target_os = "cygwin")]\npub mod os {'
    assert s.count(anchor) == 1, "env_consts changed shape"
    return s.replace(anchor, """#[cfg(target_os = "aros")]
pub mod os {
    pub const FAMILY: &str = "unix";
    pub const OS: &str = "aros";
    pub const DLL_PREFIX: &str = "";
    pub const DLL_SUFFIX: &str = ".library";
    pub const DLL_EXTENSION: &str = "library";
    pub const EXE_SUFFIX: &str = "";
    pub const EXE_EXTENSION: &str = "";
}

""" + anchor)
edit("sys/env_consts.rs", env_consts_aros)

# Every step above has succeeded.
open(marker, "w").write("aros std patch applied\n")
os.remove(partial)
print("done")
