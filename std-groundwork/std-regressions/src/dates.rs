//! File times that must outlive the closing of the file: AROS handlers date
//! a file again when a handle that wrote to it is closed. Also permissions,
//! read back from the file.
use crate::{say, Report};
use std::{
    ffi::c_int,
    fs, io::{self, Write},
    os::{fd::{AsRawFd, IntoRawFd}, unix::fs::{FileExt, PermissionsExt}},
    path::Path,
    process::Command,
    sync::{Arc, Barrier},
    thread,
    time::{Duration, Instant, SystemTime},
};

// The functions libc::ftruncate and libc::dup2 are on AROS.
unsafe extern "C" {
    fn rs_fd_close(fd: c_int) -> c_int;
    fn rs_fd_ftruncate(fd: c_int, length: i64) -> c_int;
    fn rs_fd_dup2(fd: c_int, target: c_int) -> c_int;
}

fn at(secs: u64) -> SystemTime {
    SystemTime::UNIX_EPOCH + Duration::from_secs(secs)
}
/// The FAT handler of ABIv11 rounds a time up by two seconds.
fn same(got: SystemTime, want: SystemTime) -> bool {
    got == want || got == want + Duration::from_secs(2)
}
fn time(p: &Path) -> io::Result<SystemTime> {
    fs::metadata(p)?.modified()
}
/// A written file, still open, with the time `at`.
fn dated(p: &Path, at: SystemTime) -> io::Result<fs::File> {
    let mut f = fs::File::create(p)?;
    f.write_all(b"x")?;
    f.set_modified(at)?;
    Ok(f)
}

/// `--child dates-exit FILE`: leaves an open file to the end of the program.
pub fn child_exit(p: &str) -> i32 {
    match dated(Path::new(p), at(1_000_000_000)) {
        Ok(f) => {
            std::mem::forget(f);
            0
        }
        Err(_) => 1,
    }
}

/// Closes the file and says how that went, which dropping it does not.
fn close(f: fs::File) -> io::Result<()> {
    match unsafe { rs_fd_close(f.into_raw_fd()) } {
        0 => Ok(()),
        _ => Err(io::Error::last_os_error()),
    }
}

/// Files whose full name is longer than any buffer in the way: that of a DOS
/// packet (255) and the 1024 bytes C code likes. They are reached through the
/// current directory, one step at a time. The longer ones only with --deep:
/// SFS builds full names in 520 bytes without looking and brings the system
/// down (mainline nightly 20261214, the same source in ABIv11).
fn far_down(r: &mut Report, dir: &Path) -> io::Result<()> {
    // stat of ABIv11 looks a file up by its full name and gives up here, even
    // with error 0, so nothing could be read back; and the way back leaves a
    // lock on a directory, which then cannot be removed.
    if crate::abi() == "v11" {
        say!("LIMIT SYSTEM dates.path_300: stat does not reach this deep");
        return Ok(());
    }
    let home = std::env::current_dir()?;
    let step = "d".repeat(50);
    std::env::set_current_dir(dir)?;
    let mut depth = 0;
    let mut result = Ok(());
    'down: for (id, steps) in [("dates.path_300", 6), ("dates.path_1200", 24)] {
        if steps > 6 && !r.deep {
            say!("SKIP {id}: needs --deep");
            break;
        }
        while depth < steps {
            if let Err(e) = fs::create_dir(&step).and_then(|()| std::env::set_current_dir(&step)) {
                say!("NOTE {id}: no deeper than {depth} directories here: {e}");
                break 'down;
            }
            depth += 1;
        }
        let mut one = |what: &str, f: &dyn Fn() -> io::Result<SystemTime>| {
            let t = f();
            r.check(&format!("{id}.{what}"), matches!(t, Ok(t) if same(t, at(1_000_000_000))), format!("{t:?}"));
        };
        one("open", &|| {
            close(dated(Path::new("far"), at(1_000_000_000))?)?;
            time(Path::new("far"))
        });
        one("append", &|| {
            fs::write("more", "x")?;
            let mut f = fs::OpenOptions::new().append(true).open("more")?;
            f.write_all(b"y")?;
            f.set_modified(at(1_000_000_000))?;
            close(f)?;
            time(Path::new("more"))
        });
        one("read_only", &|| {
            fs::write("still", "x")?;
            let f = fs::File::open("still")?;
            f.set_modified(at(1_000_000_000))?;
            close(f)?;
            time(Path::new("still"))
        });
    }
    // Back up, one directory at a time as well.
    for _ in 0..depth {
        for f in ["far", "more", "still"] {
            let _ = fs::remove_file(f);
        }
        if let Err(e) = std::env::set_current_dir("..").and_then(|()| fs::remove_dir(&step)) {
            result = Err(e);
            break;
        }
    }
    std::env::set_current_dir(home)?;
    result
}

/// posixc protects only against writing.
const NOTE: &str = "FAT is read-only only for files protected against deletion too";

pub fn run(r: &mut Report, root: &Path) -> io::Result<()> {
    let old = at(1_000_000_000);
    let recent = at(1_700_000_000);
    let p = |name: &str| root.join(name);
    // The FAT handler of ABIv11 takes seconds for every file.
    let slow = r.fat && crate::abi() == "v11";
    let rounds = |n: u8| if slow { 3 } else { n };

    say!("STEP dates.rename");
    let f = dated(&p("a"), old)?;
    match fs::rename(p("a"), p("b")) {
        Ok(()) => {
            fs::write(p("a"), "another file")?;
            drop(f);
            let (a, b) = (time(&p("a"))?, time(&p("b"))?);
            r.check("dates.renamed_open_file", same(b, old), format!("{b:?}"));
            r.check("dates.replacement_untouched", a > recent, format!("{a:?}"));
        }
        Err(e) => say!("NOTE dates.rename: an open file cannot be renamed here: {e}"),
    }

    say!("STEP dates.no_write");
    let mut f = dated(&p("zero"), old)?;
    let n = f.write(&[])?;
    drop(f);
    let t = time(&p("zero"))?;
    r.check("dates.zero_write", n == 0 && same(t, old), format!("{t:?}"));
    let f = dated(&p("failed"), old)?;
    let e = f.write_at(b"zz", u64::MAX);
    drop(f);
    let t = time(&p("failed"))?;
    r.check("dates.failed_write", e.is_err() && same(t, old), format!("{e:?} {t:?}"));
    let f = dated(&p("truncate"), old)?;
    let rc = unsafe { rs_fd_ftruncate(f.as_raw_fd(), -1) };
    let e = io::Error::last_os_error();
    drop(f);
    let t = time(&p("truncate"))?;
    r.check("dates.failed_truncate", rc == -1 && same(t, old) && fs::read(p("truncate"))? == b"x", format!("{rc} {e} {t:?}"));
    let f = dated(&p("shorter"), old)?;
    f.set_len(0)?;
    drop(f);
    let t = time(&p("shorter"))?;
    say!("NOTE dates.truncate_after {}", if t > recent { "dated by the handler" } else { "not dated by the handler" });

    say!("STEP dates.dup2");
    let f = dated(&p("covered"), old)?;
    let other = dated(&p("other"), recent)?;
    let rc = unsafe { rs_fd_dup2(other.as_raw_fd(), f.as_raw_fd()) };
    let t = time(&p("covered"))?;
    r.check("dates.dup2_closes", rc == f.as_raw_fd() && same(t, old), format!("{rc} {t:?}"));
    drop(other);
    drop(f);
    let t = time(&p("other"))?;
    r.check("dates.dup2_copy", same(t, recent), format!("{t:?}"));
    // The DOS handles closed above may come back for other files.
    let mut wrong = 0;
    for i in 0..rounds(40) {
        fs::write(p("later"), [i])?;
        wrong += usize::from(time(&p("later"))? <= recent);
    }
    let t = (time(&p("covered"))?, time(&p("other"))?);
    r.check("dates.handles_reused", wrong == 0 && same(t.0, old) && same(t.1, recent), format!("{wrong} {t:?}"));

    say!("STEP dates.parallel");
    let mut lost = 0;
    for i in 0..rounds(60) {
        let name = p(&format!("par{}", i % 4));
        let f = dated(&name, old)?;
        let start = Arc::new(Barrier::new(4));
        let mut copies = vec![f.try_clone()?, f.try_clone()?, f.try_clone()?, f];
        let threads: Vec<_> = copies
            .drain(..)
            .map(|c| {
                let start = start.clone();
                thread::spawn(move || {
                    start.wait();
                    drop(c);
                })
            })
            .collect();
        for t in threads {
            let _ = t.join();
        }
        lost += usize::from(!same(time(&name)?, old));
    }
    r.check("dates.parallel_close", lost == 0, format!("{lost} of {} lost", rounds(60)));

    say!("STEP dates.exit");
    let me = std::env::current_exe()?;
    let s = Command::new(&me).args(["--child", "dates-exit"]).arg(p("exit")).status()?;
    let t = time(&p("exit"))?;
    r.check("dates.open_at_exit", s.success() && same(t, old), format!("{s:?} {t:?}"));

    say!("STEP dates.names");
    // DOS can tell 106 or 107 bytes of a name; SFS stores 100, FAT 255.
    for n in [100, 107, 150] {
        let name = p(&"n".repeat(n));
        let id = format!("dates.name_{n}");
        match fs::File::create(&name) {
            Err(e) => say!("NOTE {id}: no such name here: {e}"),
            Ok(mut f) => {
                f.write_all(b"x")?;
                let set = f.set_modified(old);
                let closed = close(f);
                let t = time(&name)?;
                if n > 100 {
                    // Set, or an error: never lost without a word.
                    r.check(&id, same(t, old) || set.is_err() || closed.is_err(), format!("{set:?} {closed:?} {t:?}"));
                    say!("NOTE {id} set {set:?} close {closed:?}");
                    // A directory on FAT does not list such a name in full.
                    fs::remove_file(&name)?;
                } else {
                    r.check(&id, set.is_ok() && closed.is_ok() && same(t, old), format!("{set:?} {closed:?} {t:?}"));
                }
            }
        }
    }
    say!("STEP dates.removed");
    let f = dated(&p("removed"), old)?;
    match fs::remove_file(p("removed")) {
        Ok(()) => {
            let closed = close(f);
            r.check("dates.removed", closed.is_ok() && !p("removed").exists(), format!("{closed:?}"));
        }
        Err(e) => say!("NOTE dates.removed: an open file cannot be removed here: {e}"),
    }
    say!("STEP dates.far_down");
    far_down(r, root)?;

    say!("STEP dates.permissions");
    fs::write(p("mode"), "m")?;
    let mode = |p: &Path| fs::metadata(p).map(|m| m.permissions().mode() & 0o200);
    fs::set_permissions(p("mode"), fs::Permissions::from_mode(0o444))?;
    let read_only = mode(&p("mode"))?;
    fs::set_permissions(p("mode"), fs::Permissions::from_mode(0o644))?;
    let writable = mode(&p("mode"))?;
    r.not_on_fat("dates.chmod", read_only == 0 && writable != 0, format!("{read_only:o} {writable:o}"), NOTE);
    let f = fs::OpenOptions::new().append(true).open(p("mode"))?;
    f.set_permissions(fs::Permissions::from_mode(0o444))?;
    drop(f);
    let read_only = mode(&p("mode"))?;
    r.not_on_fat("dates.fchmod", read_only == 0, format!("{read_only:o}"), NOTE);
    fs::set_permissions(p("mode"), fs::Permissions::from_mode(0o644))?;
    let e = fs::set_permissions(p("absent"), fs::Permissions::from_mode(0o644));
    r.check("dates.chmod_absent", matches!(&e, Err(e) if e.kind() == io::ErrorKind::NotFound), format!("{e:?}"));

    let mut cost = [Duration::ZERO; 2];
    for (set, sum) in cost.iter_mut().enumerate() {
        for _ in 0..rounds(50) {
            let mut f = fs::File::create(p("cost"))?;
            f.write_all(b"x")?;
            if set == 1 {
                f.set_modified(old)?;
            }
            let start = Instant::now();
            drop(f);
            *sum += start.elapsed();
        }
    }
    say!("NOTE dates.close_cost {:?} without a time, {:?} with one", cost[0] / rounds(50).into(), cost[1] / rounds(50).into());
    Ok(())
}
