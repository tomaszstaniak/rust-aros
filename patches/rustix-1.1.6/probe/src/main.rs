//! rustix, tempfile and std file checks for AROS.
//!
//! Two kinds of result, kept apart:
//! - regression checks (`PASS`/`FAIL`): behaviour the port guarantees on every
//!   target; any failure fails the run;
//! - diagnostics: platform behaviour compared with POSIX. `POSIX` means it
//!   matches; `LIMIT SYSTEM`/`LIMIT PORT` means it differs in a way recorded
//!   in `expect.rs` (still wrong, only known); `UNEXPECTED` is neither;
//!   `XPASS` means a recorded limit is gone.
//!
//! `--strict --fs ram|sfs|fat` also fails on `UNEXPECTED`, `XPASS` and on a
//! recorded limit that was not observed, so the table has to follow the
//! system. Each case runs in its own directory; a failed case does not stop
//! the others.
mod expect;

use rustix::{fs as rfs, io as rio};
use std::{
    fs,
    io::{self, Read, Seek, Write},
    os::fd::{AsFd, AsRawFd},
    path::{Path, PathBuf},
    time::{Duration, Instant},
};
use tempfile::{tempdir_in, NamedTempFile};

#[no_mangle]
unsafe extern "Rust" fn __getrandom_v03_custom(
    dest: *mut u8,
    len: usize,
) -> Result<(), getrandom::Error> {
    for start in (0..len).step_by(256) {
        // SAFETY: getrandom provides len writable bytes for this call.
        if unsafe { libc::getentropy(dest.add(start).cast(), (len - start).min(256)) } != 0 {
            return Err(getrandom::Error::UNEXPECTED);
        }
    }
    Ok(())
}

pub struct Report {
    strict: bool,
    fs: Option<String>,
    failed: Vec<String>,
    seen: Vec<String>,
    passes: usize,
}

impl Report {
    fn pass(&mut self, id: &str) {
        self.passes += 1;
        println!("PASS {id}");
    }
    fn fail(&mut self, id: &str, why: String) {
        println!("FAIL {id}: {why}");
        self.failed.push(id.to_owned());
    }
    fn check(&mut self, id: &str, ok: bool, why: &str) {
        if ok {
            self.pass(id)
        } else {
            self.fail(id, why.to_owned())
        }
    }
    /// Compare a platform behaviour with POSIX and with the recorded table.
    fn observe(&mut self, id: &str, posix: &str, observed: &str) {
        self.seen.push(id.to_owned());
        let known = expect::lookup(id, expect::abi(), self.fs.as_deref());
        match known {
            _ if observed == posix => match known {
                Some(k) => {
                    println!("XPASS {id}: now {observed} as POSIX; table has LIMIT {} {}", k.class, k.observed);
                    if self.strict {
                        self.failed.push(id.to_owned());
                    }
                }
                None => println!("POSIX {id}: {observed}"),
            },
            Some(k) if k.observed == observed => {
                println!("LIMIT {} {id}: {observed} (POSIX: {posix}; {})", k.class, k.note)
            }
            _ => {
                let table = known.map(|k| format!("; table: {}", k.observed)).unwrap_or_default();
                println!("UNEXPECTED {id}: {observed} (POSIX: {posix}{table})");
                if self.strict {
                    self.failed.push(id.to_owned());
                }
            }
        }
    }
}

/// Short, stable name of an error for the table. Wrapped errors (tempfile's
/// PathError) are searched for the OS error they carry.
pub fn token(e: &io::Error) -> String {
    let mut cur: Option<&(dyn std::error::Error + 'static)> = Some(e);
    while let Some(err) = cur {
        if let Some(n) = err.downcast_ref::<io::Error>().and_then(io::Error::raw_os_error) {
            return errname(n);
        }
        cur = err.source().or_else(|| err.downcast_ref::<io::Error>().and_then(|i| i.get_ref()).map(|r| r as _));
    }
    // tempfile's PathError hides its io::Error from source(); its text
    // still carries "(os error N)".
    let text = e.to_string();
    if let Some(n) = text.split("(os error ").nth(1).and_then(|r| r.split(')').next()).and_then(|n| n.parse().ok()) {
        return errname(n);
    }
    format!("{:?}", e.kind())
}

fn errname(n: i32) -> String {
    let names = [
        (libc::EBADF, "EBADF"), (libc::EBUSY, "EBUSY"), (libc::EEXIST, "EEXIST"),
        (libc::EPERM, "EPERM"), (libc::EACCES, "EACCES"), (libc::ENOENT, "ENOENT"),
        (libc::EINVAL, "EINVAL"), (libc::ENOTSUP, "ENOTSUP"), (libc::ENOSYS, "ENOSYS"),
        (libc::EXDEV, "EXDEV"), (libc::EROFS, "EROFS"), (libc::ENOTTY, "ENOTTY"),
        (libc::EMFILE, "EMFILE"), (libc::ENETDOWN, "ENETDOWN"),
    ];
    names.iter().find(|(c, _)| *c == n).map(|(_, s)| (*s).to_owned()).unwrap_or(format!("E{n}"))
}

fn rtoken(e: rio::Errno) -> String {
    errname(e.raw_os_error())
}

fn errno() -> i32 {
    // SAFETY: libc-aros returns this task's errno location.
    unsafe { *libc::__errno() }
}

fn ensure(ok: bool, what: &str) -> io::Result<()> {
    if ok {
        Ok(())
    } else {
        Err(io::Error::other(what.to_owned()))
    }
}

type Case = fn(&mut Report, &Path) -> io::Result<()>;

fn case(r: &mut Report, root: &Path, name: &str, f: Case) {
    println!("== {name}");
    let dir = root.join(name);
    if let Err(e) = fs::create_dir(&dir) {
        return r.fail(name, format!("setup: {e}"));
    }
    if let Err(e) = f(r, &dir) {
        r.fail(name, format!("case stopped: {e}"));
    }
    if let Err(e) = remove_tree(&dir) {
        r.fail(&format!("{name}.cleanup"), format!("{e}"));
    }
}

/// The probe's own cleanup: the entry type comes from the directory listing,
/// which reports links as links on every target (ABIv11 lstat does not), so
/// it never follows a link out of its tree.
fn remove_tree(p: &Path) -> io::Result<()> {
    for e in fs::read_dir(p)?.collect::<Vec<_>>() {
        let e = e?;
        if e.file_type()?.is_dir() {
            remove_tree(&e.path())?;
        } else {
            fs::remove_file(e.path())?;
        }
    }
    fs::remove_dir(p)
}

fn text(p: &Path) -> io::Result<String> {
    Ok(String::from_utf8_lossy(&fs::read(p)?).into_owned())
}

/// read, write, dup, fstat, rename, unlink and their errors.
fn basic(r: &mut Report, root: &Path) -> io::Result<()> {
    let p = root.join("one");
    let q = root.join("two");
    let mut f = fs::OpenOptions::new().read(true).write(true).create_new(true).open(&p)?;
    r.check("io.write", rio::write(&f, b"hello")? == 5, "short write");
    f.rewind()?;
    let mut buf = [0; 5];
    let other = rio::dup(&f)?;
    r.check("io.dup_read", rio::read(&other, &mut buf)? == 5 && &buf == b"hello", "dup read");
    drop(other);
    r.check("io.shared_offset_eof", rio::read(&f, &mut buf)? == 0, "offset not shared");
    let st = rfs::fstat(&f)?;
    r.check("fs.fstat_regular", st.st_size == 5 && st.st_mode & libc::S_IFMT == libc::S_IFREG, "fstat size/type");
    drop(f);
    r.check(
        "fs.create_new_collision",
        matches!(fs::File::create_new(&p), Err(e) if e.kind() == io::ErrorKind::AlreadyExists),
        "create_new over an existing name",
    );
    rfs::rename(&p, &q)?;
    r.check("fs.rename", fs::read(&q)? == b"hello" && !p.try_exists()?, "rename");
    rfs::unlink(&q)?;
    r.check("fs.unlink_missing", rfs::unlink(&q) == Err(rio::Errno::NOENT), "missing file errno");
    r.check("fs.nul_in_path", rfs::unlink("bad\0path") == Err(rio::Errno::INVAL), "NUL errno");
    // dup2 replaces the target: writes through it reach the source file.
    let d = root.join("dup2");
    let a = fs::OpenOptions::new().read(true).write(true).create_new(true).open(&d)?;
    let b = fs::OpenOptions::new().read(true).write(true).create_new(true).open(root.join("dup2b"))?;
    let mut b = std::os::fd::OwnedFd::from(b);
    rio::dup2(&a, &mut b)?;
    let n = rio::write(&b, b"via b")?;
    drop(b);
    drop(a);
    r.check(
        "io.dup2",
        n == 5 && fs::read(&d)? == b"via b" && fs::read(root.join("dup2b"))?.is_empty(),
        "dup2 target",
    );
    Ok(())
}

/// A regular file is not a terminal.
fn tty_file(r: &mut Report, root: &Path) -> io::Result<()> {
    let p = root.join("f");
    fs::write(&p, b"x")?;
    let f = fs::File::open(&p)?;
    r.check(
        "tty.file_tcgetwinsize",
        rustix::termios::tcgetwinsize(&f) == Err(rio::Errno::from_raw_os_error(libc::ENOTTY)),
        "not ENOTTY",
    );
    r.check("tty.file_isatty", !rustix::termios::isatty(&f), "file is a tty");
    r.check("tty.file_terminal_size", terminal_size::terminal_size_of(&f).is_none(), "file has a size");
    Ok(())
}

/// One handle at a time: writing on a read-only one, reading on a write-only one.
fn access_mode(r: &mut Report, root: &Path) -> io::Result<()> {
    let p = root.join("ro");
    fs::write(&p, b"data")?;
    let ro = fs::File::open(&p)?;
    let w = rio::write(&ro, b"x");
    drop(ro);
    let after = text(&p)?;
    let seen = match w {
        Ok(_) => format!("ok, file {}", if after == "data" { "unchanged" } else { "changed" }),
        Err(e) => format!("{}, file {}", rtoken(e), if after == "data" { "unchanged" } else { "changed" }),
    };
    r.observe("mode.write_on_rdonly", "EBADF, file unchanged", &seen);
    fs::write(&p, b"data")?;
    let wo = fs::OpenOptions::new().write(true).open(&p)?;
    let mut buf = [0u8; 4];
    let seen = match rio::read(&wo, &mut buf) {
        Ok(n) => format!("ok {n} bytes"),
        Err(e) => rtoken(e),
    };
    r.observe("mode.read_on_wronly", "EBADF", &seen);
    Ok(())
}

#[derive(Clone, Copy)]
enum Mode {
    R,
    W,
    RW,
}

fn open_mode(p: &Path, m: Mode) -> io::Result<fs::File> {
    let mut o = fs::OpenOptions::new();
    match m {
        Mode::R => o.read(true),
        Mode::W => o.write(true),
        Mode::RW => o.read(true).write(true),
    };
    o.open(p)
}

/// Two handles on one file: which combinations the file system allows.
fn second_handle(r: &mut Report, root: &Path) -> io::Result<()> {
    let p = root.join("f");
    fs::write(&p, b"data")?;
    for (a, an) in [(Mode::R, "R"), (Mode::W, "W"), (Mode::RW, "RW")] {
        for (b, bn) in [(Mode::R, "R"), (Mode::W, "W"), (Mode::RW, "RW")] {
            let first = open_mode(&p, a)?;
            let seen = match open_mode(&p, b) {
                Ok(second) => {
                    drop(second);
                    "ok".to_owned()
                }
                Err(e) => token(&e),
            };
            drop(first);
            r.observe(&format!("open2.{an}.{bn}"), "ok", &seen);
        }
    }
    r.check("open2.file_intact", text(&p)? == "data", "contents changed");
    Ok(())
}

fn getfd(fd: i32) -> i32 {
    // SAFETY: plain integer fcntl command.
    unsafe { libc::fcntl(fd, libc::F_GETFD) }
}

fn dupfd(fd: i32, cmd: i32, min: i32) -> Result<i32, String> {
    // SAFETY: F_DUPFD and F_DUPFD_CLOEXEC take an int.
    let n = unsafe { libc::fcntl(fd, cmd, min) };
    if n < 0 {
        Err(errname(errno()))
    } else {
        Ok(n)
    }
}

fn close(fd: i32) {
    // SAFETY: closes a descriptor this case created and still owns.
    unsafe { libc::close(fd) };
}

/// F_DUPFD_CLOEXEC (std's try_clone) and F_DUPFD: flags of copy and
/// original, the minimum number, shared offsets, errors.
fn dupfd_cloexec(r: &mut Report, root: &Path) -> io::Result<()> {
    let p = root.join("f");
    let f = fs::OpenOptions::new().read(true).write(true).create_new(true).open(&p)?;
    let fd = f.as_raw_fd();
    // SAFETY: integer argument.
    let set = |v: i32| unsafe { libc::fcntl(fd, libc::F_SETFD, v) };
    // Original without FD_CLOEXEC: the copy has it, the original keeps none.
    ensure(set(0) == 0, "F_SETFD 0")?;
    match dupfd(fd, libc::F_DUPFD_CLOEXEC, 0) {
        Ok(c) => {
            r.check("dupfd.cloexec_new_number", c != fd, "same number");
            r.check("dupfd.cloexec_copy_flag", getfd(c) == libc::FD_CLOEXEC, "copy lacks FD_CLOEXEC");
            r.check("dupfd.cloexec_original_flag", getfd(fd) == 0, "original flags changed");
            // Same open file: the offset is shared, closing the copy keeps the original.
            rio::write(&f, b"ab")?;
            // SAFETY: lseek on the live copy.
            let pos = unsafe { libc::lseek(c, 0, libc::SEEK_CUR) };
            r.check("dupfd.cloexec_shared_offset", pos == 2, "offset not shared");
            close(c);
            r.check("dupfd.close_copy_keeps_original", rio::write(&f, b"c")? == 1, "original closed");
        }
        Err(e) => r.fail("dupfd.cloexec", e),
    }
    // Original with FD_CLOEXEC: it keeps it.
    ensure(set(libc::FD_CLOEXEC) == 0, "F_SETFD FD_CLOEXEC")?;
    match dupfd(fd, libc::F_DUPFD_CLOEXEC, 0) {
        Ok(c) => {
            r.check(
                "dupfd.cloexec_from_cloexec",
                getfd(c) == libc::FD_CLOEXEC && getfd(fd) == libc::FD_CLOEXEC,
                "flags",
            );
            close(c);
        }
        Err(e) => r.fail("dupfd.cloexec_from_cloexec", e),
    }
    // Plain F_DUPFD: POSIX clears FD_CLOEXEC on the copy.
    match dupfd(fd, libc::F_DUPFD, 0) {
        Ok(c) => {
            let flags = getfd(c);
            close(c);
            r.observe("dupfd.plain_copy_flags", "0", &flags.to_string());
        }
        Err(e) => r.fail("dupfd.plain", e),
    }
    ensure(set(0) == 0, "F_SETFD 0")?;
    // The lowest free number at or above the minimum.
    let min = fd + 20;
    match (dupfd(fd, libc::F_DUPFD_CLOEXEC, min), dupfd(fd, libc::F_DUPFD_CLOEXEC, min)) {
        (Ok(a), Ok(b)) => {
            r.check("dupfd.minimum", a >= min && b >= min && a != b, "below the minimum or reused");
            close(a);
            match dupfd(fd, libc::F_DUPFD_CLOEXEC, min) {
                Ok(c) => {
                    r.check("dupfd.lowest_free", c == a.min(b), "not the lowest free number");
                    close(c);
                }
                Err(e) => r.fail("dupfd.lowest_free", e),
            }
            close(b);
        }
        (a, b) => {
            for c in [&a, &b].into_iter().flatten() {
                close(*c);
            }
            r.fail("dupfd.minimum", format!("{a:?} {b:?}"));
        }
    }
    // Errors.
    let bad = |res: Result<i32, String>| match res {
        Ok(c) => {
            close(c);
            format!("ok {c}")
        }
        Err(e) => e,
    };
    let seen = bad(dupfd(fd, libc::F_DUPFD_CLOEXEC, -1));
    r.check("dupfd.negative_minimum", seen == "EINVAL", &format!("got {seen}, want EINVAL"));
    let seen = bad(dupfd(-1, libc::F_DUPFD_CLOEXEC, 0));
    r.check("dupfd.bad_fd", seen == "EBADF", &format!("got {seen}, want EBADF"));
    let closed = dupfd(fd, libc::F_DUPFD, 0).map_err(io::Error::other)?;
    close(closed);
    let seen = bad(dupfd(closed, libc::F_DUPFD_CLOEXEC, 0));
    r.check("dupfd.closed_fd", seen == "EBADF", &format!("got {seen}, want EBADF"));
    // std's own path: File::try_clone.
    let clone = f.try_clone();
    r.check("dupfd.std_try_clone", clone.is_ok(), &format!("{clone:?}"));
    drop(clone);
    drop(f);
    Ok(())
}

/// Operations on a file that is open elsewhere.
fn open_file_ops(r: &mut Report, root: &Path) -> io::Result<()> {
    let a = root.join("a");
    fs::write(&a, b"A")?;
    let held = fs::File::open(&a)?;
    let seen = match rfs::unlink(&a) {
        Ok(()) => "ok".into(),
        Err(e) => rtoken(e),
    };
    r.observe("open.unlink", "ok", &seen);
    if a.try_exists()? {
        let b = root.join("b");
        let seen = match rfs::rename(&a, &b) {
            Ok(()) => {
                rfs::rename(&b, &a)?;
                "ok".into()
            }
            Err(e) => rtoken(e),
        };
        r.observe("open.rename_source_to_new_name", "ok", &seen);
        fs::write(&b, b"B")?;
        let seen = match rfs::rename(&a, &b) {
            Ok(()) => "ok".into(),
            Err(e) => rtoken(e),
        };
        r.check("open.rename_failure_keeps_target", text(&b)? == if seen == "ok" { "A" } else { "B" }, "target");
        r.observe("open.rename_source_over_existing", "ok", &seen);
    }
    drop(held);
    // The target is the open one.
    let (s, t) = (root.join("s"), root.join("t"));
    fs::write(&s, b"S")?;
    fs::write(&t, b"T")?;
    let target = fs::File::open(&t)?;
    let seen = match rfs::rename(&s, &t) {
        Ok(()) => "ok".into(),
        Err(e) => rtoken(e),
    };
    drop(target);
    r.observe("open.rename_over_open_target", "ok", &seen);
    // Nothing open.
    let (s, t) = (root.join("s2"), root.join("t2"));
    fs::write(&s, b"S")?;
    fs::write(&t, b"T")?;
    let seen = match rfs::rename(&s, &t) {
        Ok(()) => {
            r.check("closed.rename_over_existing_result", text(&t)? == "S" && !s.try_exists()?, "contents");
            "ok".into()
        }
        Err(e) => rtoken(e),
    };
    r.observe("closed.rename_over_existing", "ok", &seen);
    let seen = match fs::hard_link(&t, root.join("hard")) {
        Ok(()) => "ok".into(),
        Err(e) => token(&e),
    };
    r.observe("link.hard", "ok", &seen);
    let seen = match std::os::unix::fs::symlink(&t, root.join("soft")) {
        Ok(()) => {
            let m = fs::symlink_metadata(root.join("soft"))?;
            if m.file_type().is_symlink() { "ok".into() } else { "ok, lstat not a link".into() }
        }
        Err(e) => token(&e),
    };
    r.observe("link.soft", "ok", &seen);
    Ok(())
}

/// NamedTempFile close, drop, reopen and detection of a replaced file.
fn tempfile_named(r: &mut Report, root: &Path) -> io::Result<()> {
    let t = NamedTempFile::new_in(root)?;
    let p = t.path().to_owned();
    let closed = t.close();
    r.check("tempfile.close", closed.is_ok() && !p.try_exists()?, &format!("{closed:?}"));
    let t = NamedTempFile::new_in(root)?;
    let p = t.path().to_owned();
    drop(t);
    r.check("tempfile.drop", !p.try_exists()?, "name left");
    let mut file = NamedTempFile::new_in(root)?;
    file.write_all(b"first")?;
    file.flush()?;
    let path = file.path().to_owned();
    match file.reopen() {
        Ok(mut f) => {
            let mut s = String::new();
            f.read_to_string(&mut s)?;
            r.check("tempfile.reopen_contents", s == "first", "contents");
            r.observe("tempfile.reopen", "ok", "ok");
        }
        Err(e) => r.observe("tempfile.reopen", "ok", &token(&e)),
    }
    // Replace the name: reopen must refuse the different file.
    let old = root.join("original");
    fs::rename(&path, &old)?;
    let mut replace = fs::OpenOptions::new().write(true).create_new(true).open(&path)?;
    replace.write_all(b"other")?;
    drop(replace);
    let result = file.reopen();
    r.check(
        "tempfile.replacement_detected",
        matches!(&result, Err(e) if e.kind() == io::ErrorKind::NotFound && e.to_string().contains("original tempfile has been replaced")),
        &format!("{result:?}"),
    );
    drop(result);
    let (handle, temp_path) = file.into_parts();
    drop(handle);
    r.check("tempfile.replacement_untouched", fs::read(&path)? == b"other", "contents");
    temp_path.close()?;
    r.check("tempfile.temppath_close", !path.try_exists()?, "name left");
    Ok(())
}

/// close() with a second handle open must say whether it removed the name.
fn tempfile_extra(r: &mut Report, root: &Path) -> io::Result<()> {
    for how in ["reopen", "try_clone"] {
        let t = NamedTempFile::new_in(root)?;
        let path = t.path().to_owned();
        let extra = if how == "reopen" { t.reopen() } else { t.as_file().try_clone() };
        let extra = match extra {
            Ok(e) => e,
            Err(e) => {
                r.observe(&format!("tempfile.extra_{how}"), "ok", &token(&e));
                drop(t);
                continue;
            }
        };
        let closed = t.close();
        let exists = path.try_exists()?;
        r.check(&format!("tempfile.extra_{how}_close_honest"), closed.is_ok() != exists, "result disagrees with the file");
        let seen = match &closed {
            Ok(()) => "removed".into(),
            Err(e) => format!("{} kept", token(e)),
        };
        r.observe(&format!("tempfile.close_with_{how}_open"), "removed", &seen);
        drop(extra);
        if path.try_exists()? {
            fs::remove_file(&path)?;
        }
        // drop cannot report an error.
        let t = NamedTempFile::new_in(root)?;
        let path = t.path().to_owned();
        let extra = if how == "reopen" { t.reopen()? } else { t.as_file().try_clone()? };
        drop(t);
        let left = path.try_exists()?;
        drop(extra);
        r.observe(&format!("tempfile.drop_with_{how}_open"), "removed", if left { "kept" } else { "removed" });
        if left {
            fs::remove_file(&path)?;
        }
    }
    Ok(())
}

/// tempfile::tempfile() deletes the name right after creating the file.
fn tempfile_unnamed(r: &mut Report, root: &Path) -> io::Result<()> {
    let mut f = tempfile::tempfile_in(root)?;
    f.write_all(b"scratch")?;
    f.rewind()?;
    let mut s = String::new();
    f.read_to_string(&mut s)?;
    r.check("tempfile.unnamed_io", s == "scratch", "readback");
    let open_names = fs::read_dir(root)?.count();
    drop(f);
    let names = fs::read_dir(root)?.count();
    r.observe("tempfile.unnamed_names", "0 open, 0 after", &format!("{open_names} open, {names} after"));
    Ok(())
}

/// persist() replaces, persist_noclobber() never replaces.
fn tempfile_persist(r: &mut Report, root: &Path) -> io::Result<()> {
    let target = root.join("target");
    let mut a = NamedTempFile::new_in(root)?;
    a.write_all(b"A")?;
    let seen = match a.persist_noclobber(&target) {
        Ok(_) => {
            r.check("persist.noclobber_new_contents", text(&target)? == "A", "contents");
            let mut b = NamedTempFile::new_in(root)?;
            b.write_all(b"B")?;
            let res = b.persist_noclobber(&target);
            r.check(
                "persist.noclobber_existing",
                matches!(&res, Err(e) if e.error.kind() == io::ErrorKind::AlreadyExists) && text(&target)? == "A",
                "replaced or wrong error",
            );
            "ok".into()
        }
        Err(e) => {
            r.check("persist.noclobber_failure_no_target", !target.try_exists()?, "target created");
            fs::write(&target, b"A")?;
            token(&e.error)
        }
    };
    r.observe("persist.noclobber_new", "ok", &seen);
    let mut c = NamedTempFile::new_in(root)?;
    c.write_all(b"C")?;
    let c_path = c.path().to_owned();
    let seen = match c.persist(&target) {
        Ok(f) => {
            drop(f);
            r.check("persist.over_existing_result", text(&target)? == "C" && !c_path.try_exists()?, "contents");
            "ok".into()
        }
        Err(e) => {
            r.check("persist.failure_keeps_target", text(&target)? == "A", "target changed");
            let t = token(&e.error);
            drop(e.file);
            t
        }
    };
    r.observe("persist.over_existing", "ok", &seen);
    Ok(())
}

/// A barrier with a deadline: a thread that stops, or the deadline, releases
/// the others instead of leaving them waiting.
struct Gate {
    n: usize,
    state: std::sync::Mutex<(usize, bool)>,
    cv: std::sync::Condvar,
}

impl Gate {
    fn wait(&self, round: usize, deadline: Instant) -> io::Result<()> {
        let mut s = self.state.lock().map_err(|_| io::Error::other("gate poisoned"))?;
        s.0 += 1;
        self.cv.notify_all();
        loop {
            if s.1 {
                return Err(io::Error::other("another thread stopped"));
            }
            if s.0 >= (round + 1) * self.n {
                return Ok(());
            }
            let left = deadline.saturating_duration_since(Instant::now());
            if left.is_zero() {
                s.1 = true;
                self.cv.notify_all();
                return Err(io::Error::from(io::ErrorKind::TimedOut));
            }
            s = self.cv.wait_timeout(s, left).map_err(|_| io::Error::other("gate poisoned"))?.0;
        }
    }
    fn abort(&self) {
        if let Ok(mut s) = self.state.lock() {
            s.1 = true;
        }
        self.cv.notify_all();
    }
}

/// Exclusive creation from four threads at once: exactly one winner per name.
fn race(r: &mut Report, root: &Path) -> io::Result<()> {
    use std::sync::{mpsc, Arc};
    const THREADS: usize = 4;
    const NAMES: usize = 40;
    let limit = Duration::from_secs(60);
    let deadline = Instant::now() + limit;
    let gate = Arc::new(Gate { n: THREADS, state: std::sync::Mutex::new((0, false)), cv: std::sync::Condvar::new() });
    let (tx, rx) = mpsc::channel();
    for t in 0..THREADS {
        let (gate, tx, root) = (gate.clone(), tx.clone(), root.to_owned());
        std::thread::spawn(move || {
            let mut won = Vec::new();
            let result = (|| {
                for i in 0..NAMES {
                    gate.wait(i, deadline)?;
                    match fs::File::create_new(root.join(format!("race{i}"))) {
                        Ok(_) => won.push(true),
                        Err(e) if e.kind() == io::ErrorKind::AlreadyExists => won.push(false),
                        Err(e) => return Err(e),
                    }
                }
                Ok(())
            })();
            if result.is_err() {
                gate.abort();
            }
            let _ = tx.send((t, result.map(|()| won)));
        });
    }
    drop(tx);
    let mut wins = vec![0usize; NAMES];
    let mut problems = Vec::new();
    for _ in 0..THREADS {
        let left = deadline.saturating_duration_since(Instant::now()) + Duration::from_secs(5);
        match rx.recv_timeout(left) {
            Ok((_, Ok(won))) => {
                for (i, w) in won.into_iter().enumerate() {
                    wins[i] += w as usize;
                }
            }
            Ok((t, Err(e))) => problems.push(format!("thread {t}: {e}")),
            Err(e) => {
                gate.abort();
                problems.push(format!("no answer within {}s: {e}", left.as_secs()));
                break;
            }
        }
    }
    if problems.is_empty() {
        let bad: Vec<_> = wins.iter().enumerate().filter(|(_, n)| **n != 1).collect();
        r.check("race.create_new_exclusive", bad.is_empty(), &format!("names without exactly one winner: {bad:?}"));
    } else {
        r.fail("race.create_new_exclusive", problems.join("; "));
    }
    Ok(())
}

fn tree(top: &Path, dirs: usize, levels: usize, files: usize) -> io::Result<()> {
    for d in 0..dirs {
        let mut dir = top.join(format!("d{d}"));
        for level in 0..levels {
            dir = dir.join(format!("l{level}"));
            fs::create_dir_all(&dir)?;
            for f in 0..files {
                fs::write(dir.join(format!("f{f}")), b"x")?;
            }
        }
    }
    Ok(())
}

/// remove_dir_all on a tree several levels deep.
fn rmdir_nested(r: &mut Report, root: &Path) -> io::Result<()> {
    let top = root.join("tree");
    tree(&top, 3, 3, 12)?;
    match fs::remove_dir_all(&top) {
        Ok(()) => r.check("rmdir.nested", !top.try_exists()?, "tree left"),
        Err(e) => r.fail("rmdir.nested", format!("{e} ({})", token(&e))),
    }
    Ok(())
}

/// remove_dir_all must not leave the tree through a link inside it, and
/// on a link given as the root removes only the link.
fn rmdir_links(r: &mut Report, root: &Path) -> io::Result<()> {
    let outside = root.join("outside");
    fs::create_dir_all(outside.join("sub"))?;
    fs::write(outside.join("keep"), b"k")?;
    fs::write(outside.join("sub/keep"), b"k")?;
    let file = root.join("outside-file");
    fs::write(&file, b"k")?;
    let top = root.join("tree");
    tree(&top, 1, 2, 2)?;
    let abs = std::path::absolute(&outside)?;
    if let Err(e) = std::os::unix::fs::symlink(&abs, top.join("d0/dirlink")) {
        r.observe("rmdir.links_possible", "ok", &token(&e));
        return Ok(());
    }
    r.observe("rmdir.links_possible", "ok", "ok");
    std::os::unix::fs::symlink(std::path::absolute(&file)?, top.join("d0/l0/filelink"))?;
    let kind = fs::symlink_metadata(top.join("d0/dirlink"))?.file_type();
    let entry = fs::read_dir(top.join("d0"))?
        .filter_map(Result::ok)
        .find(|e| e.file_name() == "dirlink")
        .map(|e| e.file_type());
    // std's path-based removal takes the type from the listing.
    r.check("rmdir.listing_reports_link", matches!(&entry, Some(Ok(t)) if t.is_symlink()), &format!("{entry:?}"));
    r.observe("link.lstat_of_link_in_tree", "link", if kind.is_symlink() { "link" } else if kind.is_dir() { "dir" } else { "file" });
    let res = fs::remove_dir_all(&top);
    let intact = outside.join("keep").try_exists()? && outside.join("sub/keep").try_exists()? && file.try_exists()?;
    r.check("rmdir.links_not_followed", intact, "files outside the tree were removed");
    r.check("rmdir.links_tree_removed", res.is_ok() && !top.try_exists()?, &format!("{res:?}"));
    // The root itself is a link: only the link may go.
    let link = root.join("rootlink");
    std::os::unix::fs::symlink(&abs, &link)?;
    let lkind = match fs::symlink_metadata(&link) {
        Ok(m) if m.file_type().is_symlink() => "link".to_owned(),
        Ok(m) if m.is_dir() => "dir".to_owned(),
        Ok(_) => "file".to_owned(),
        Err(e) => token(&e),
    };
    r.observe("link.lstat_of_dir_link", "link", &lkind);
    let target = fs::read_link(&link).map(|_| "ok".to_owned()).unwrap_or_else(|e| token(&e));
    r.observe("link.read_link", "ok", &target);
    let through = fs::read_dir(&link).map(|d| format!("{} entries", d.count())).unwrap_or_else(|e| token(&e));
    r.observe("link.read_dir_through_link", "2 entries", &through);
    let before = listing(&outside)?;
    let res = fs::remove_dir_all(&link);
    let after = listing(&outside)?;
    r.check("rmdir.root_link_outside_intact", before == after && after.len() == 3, &format!("before {before:?}, after {after:?}"));
    let gone = !fs::read_dir(root)?.filter_map(Result::ok).any(|e| e.file_name() == "rootlink");
    let seen = match &res {
        Ok(()) if gone => "ok, link removed".to_owned(),
        Ok(()) => "ok, link left".to_owned(),
        Err(e) => format!("{}, link {}", token(e), if gone { "removed" } else { "left" }),
    };
    r.observe("rmdir.root_link", "ok, link removed", &seen);
    Ok(())
}

/// Names below a directory, from the listing (links are not followed).
fn listing(dir: &Path) -> io::Result<Vec<String>> {
    let mut out = Vec::new();
    for e in fs::read_dir(dir)? {
        let e = e?;
        out.push(e.file_name().to_string_lossy().into_owned());
        if e.file_type()?.is_dir() {
            for n in listing(&e.path())? {
                out.push(format!("{}/{n}", e.file_name().to_string_lossy()));
            }
        }
    }
    out.sort();
    Ok(out)
}

/// A file open inside the tree: the error is reported, nothing outside is
/// touched, and once it is closed a second call finishes.
fn rmdir_open_file(r: &mut Report, root: &Path) -> io::Result<()> {
    let top = root.join("tree");
    tree(&top, 2, 2, 4)?;
    let keep = root.join("sibling");
    fs::write(&keep, b"k")?;
    let held = fs::File::open(top.join("d1/l0/f2"))?;
    let first = fs::remove_dir_all(&top);
    let seen = match &first {
        Ok(()) => "ok".into(),
        Err(e) => token(e),
    };
    r.observe("rmdir.open_file", "ok", &seen);
    r.check(
        "rmdir.open_file_reported",
        first.is_ok() != top.join("d1/l0/f2").try_exists()?,
        "result disagrees with the tree",
    );
    drop(held);
    r.check("rmdir.open_file_sibling", keep.try_exists()?, "sibling removed");
    let second = fs::remove_dir_all(&top);
    r.check("rmdir.retry_after_close", second.is_ok() && !top.try_exists()?, &format!("{second:?}"));
    Ok(())
}

extern "C" {
    // The C library's own answers, for comparison with libc-aros.
    #[link_name = "fstat"]
    fn c_fstat(fd: libc::c_int, st: *mut libc::stat) -> libc::c_int;
    #[link_name = "isatty"]
    fn c_isatty(fd: libc::c_int) -> libc::c_int;
}

fn kind_of(fd: impl AsFd) -> String {
    match rfs::fstat(&fd) {
        Ok(st) => match st.st_mode & libc::S_IFMT {
            libc::S_IFIFO => "fifo".into(),
            libc::S_IFSOCK => "socket".into(),
            libc::S_IFREG => "file".into(),
            libc::S_IFCHR => "char".into(),
            m => format!("mode {m:o}"),
        },
        Err(e) => rtoken(e),
    }
}

fn raw_kind(fd: i32) -> String {
    // SAFETY: zeroed integer struct filled by the C library.
    let mut st: libc::stat = unsafe { std::mem::zeroed() };
    let rc = unsafe { c_fstat(fd, &mut st) };
    let tty = unsafe { c_isatty(fd) };
    if rc < 0 {
        format!("fstat {} isatty {tty}", errname(errno()))
    } else {
        format!("fstat mode {:o} isatty {tty}", st.st_mode & libc::S_IFMT)
    }
}

/// fstat and isatty on pipe ends, sockets and the standard streams.
fn descriptor_kinds(r: &mut Report, _: &Path) -> io::Result<()> {
    let (pr, pw) = io::pipe()?;
    for (name, fd) in [("pipe_read", pr.as_fd()), ("pipe_write", pw.as_fd())] {
        let kind = kind_of(fd);
        let tty = rustix::termios::isatty(fd);
        let seen = format!("{kind}, {}", if tty { "a tty" } else { "not a tty" });
        if expect::abi() == "v11" {
            // ABIv11 pipes are the C library's own descriptors.
            r.observe(&format!("kinds.{name}"), "fifo, not a tty", &seen);
        } else {
            r.check(&format!("kinds.{name}"), seen == "fifo, not a tty", &seen);
        }
        println!("NOTE kinds.{name}: C library alone: {}", raw_kind(fd.as_raw_fd()));
    }
    drop((pr, pw));
    match std::net::TcpListener::bind("127.0.0.1:0") {
        Ok(l) => {
            let s = std::net::TcpStream::connect(l.local_addr()?)?;
            let (a, _) = l.accept()?;
            for (name, fd) in [("listener", l.as_fd()), ("stream", s.as_fd()), ("accepted", a.as_fd())] {
                let kind = kind_of(fd);
                let tty = rustix::termios::isatty(fd);
                r.check(&format!("kinds.socket_{name}"), kind == "socket" && !tty, &format!("fstat {kind}, isatty {tty}"));
                println!("NOTE kinds.socket_{name}: C library alone: {}", raw_kind(fd.as_raw_fd()));
            }
            let clone = s.try_clone();
            r.observe("net.try_clone", "ok", &match &clone {
                Ok(_) => "ok".into(),
                Err(e) => token(e),
            });
        }
        // A machine without a running TCP/IP stack: nothing to compare.
        Err(e) => println!("NOTE kinds.socket: no loopback socket ({}), socket checks skipped", token(&e)),
    }
    for (name, fd) in [("stdin", 0), ("stdout", 1), ("stderr", 2)] {
        // SAFETY: the standard descriptors stay open for the program's life.
        let b = unsafe { std::os::fd::BorrowedFd::borrow_raw(fd) };
        println!("NOTE kinds.{name}: {} isatty {}", kind_of(b), rustix::termios::isatty(b));
    }
    Ok(())
}

const CASES: [(&str, Case); 15] = [
    ("basic", basic),
    ("tty_file", tty_file),
    ("access_mode", access_mode),
    ("second_handle", second_handle),
    ("dupfd", dupfd_cloexec),
    ("open_file_ops", open_file_ops),
    ("tempfile_named", tempfile_named),
    ("tempfile_extra", tempfile_extra),
    ("tempfile_unnamed", tempfile_unnamed),
    ("tempfile_persist", tempfile_persist),
    ("race", race),
    ("rmdir_nested", rmdir_nested),
    ("rmdir_links", rmdir_links),
    ("rmdir_open_file", rmdir_open_file),
    ("descriptor_kinds", descriptor_kinds),
];

fn console(r: &mut Report) {
    let out = rustix::stdio::stdout();
    let cells = terminal_size::terminal_size_of(out);
    println!("tty {} console {:?}", rustix::termios::isatty(out), cells);
    match rustix::termios::tcgetwinsize(out) {
        Ok(w) => r.check(
            "tty.stdout_size",
            w.ws_row > 0 && w.ws_col > 0 && cells == Some((terminal_size::Width(w.ws_col), terminal_size::Height(w.ws_row))),
            "size disagrees",
        ),
        Err(e) => r.check("tty.stdout_size", e.raw_os_error() == libc::ENOTTY && cells.is_none(), "unexpected error"),
    }
}

/// `--size`: only the console answers, for checks before and after a resize.
fn size() {
    let out = rustix::stdio::stdout();
    let tty = rustix::termios::isatty(out);
    let cells = terminal_size::terminal_size_of(out);
    match rustix::termios::tcgetwinsize(out) {
        Ok(w) => println!(
            "SIZE tty {tty} rows {} cols {} xpixel {} ypixel {} terminal_size {:?}",
            w.ws_row, w.ws_col, w.ws_xpixel, w.ws_ypixel, cells
        ),
        Err(e) => println!("SIZE tty {tty} error {e:?} terminal_size {:?}", cells),
    }
}

fn usage() -> ! {
    println!("usage: rxprobe [--strict --fs ram|sfs|fat] [--only CASE] [DIR] | --size");
    std::process::exit(10)
}

fn main() {
    let mut r = Report { strict: false, fs: None, failed: Vec::new(), seen: Vec::new(), passes: 0 };
    let mut base: Option<PathBuf> = None;
    let mut only: Option<String> = None;
    let mut args = std::env::args().skip(1);
    while let Some(a) = args.next() {
        match a.as_str() {
            "--size" => return size(),
            "--strict" => r.strict = true,
            "--fs" => match args.next() {
                Some(f) if ["ram", "sfs", "fat"].contains(&f.as_str()) => r.fs = Some(f),
                _ => usage(),
            },
            "--only" => only = Some(args.next().unwrap_or_else(|| usage())),
            s if s.starts_with("--") => usage(),
            _ => base = Some(a.into()),
        }
    }
    if r.strict && r.fs.is_none() {
        usage()
    }
    let base = match base {
        Some(b) => b,
        None => std::env::current_dir().unwrap_or_else(|_| usage()),
    };
    println!("rxprobe abi {} fs {:?} strict {} base {:?}", expect::abi(), r.fs, r.strict, base);
    let mut seed = [0u8; 32];
    let entropy = getrandom::fill(&mut seed);
    r.check("entropy", entropy.is_ok(), "getentropy");
    console(&mut r);
    let dir = match tempdir_in(&base) {
        Ok(d) => d,
        Err(e) => {
            println!("RUSTIX FAIL tempdir: {e}");
            std::process::exit(20)
        }
    };
    let root = dir.path().to_owned();
    println!("tempdir {root:?}");
    for (name, f) in CASES {
        if only.as_deref().is_none_or(|o| o == name) {
            case(&mut r, &root, name, f);
        }
    }
    let closed = dir.close();
    r.check("tempdir.close", closed.is_ok() && !root.try_exists().unwrap_or(true), &format!("{closed:?}"));
    if r.strict && only.is_none() {
        for id in expect::recorded(expect::abi(), r.fs.as_deref()) {
            if !r.seen.iter().any(|s| s == id) {
                println!("MISSING {id}: recorded limit not observed");
                r.failed.push(id.to_owned());
            }
        }
    }
    if r.failed.is_empty() {
        println!("RUSTIX PASS {} checks{}", r.passes, if r.strict { ", strict" } else { "" });
    } else {
        println!("RUSTIX FAIL {}: {}", r.failed.len(), r.failed.join(" "));
        std::process::exit(20)
    }
}
