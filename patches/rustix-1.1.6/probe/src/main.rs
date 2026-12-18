use rustix::{fs as rfs, io as rio};
use std::{
    fs,
    io::{self, Read, Seek, Write},
    path::Path,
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

fn ensure(ok: bool, what: &str) -> io::Result<()> {
    if !ok {
        return Err(io::Error::other(what.to_owned()));
    }
    Ok(())
}

fn run() -> io::Result<()> {
    // A test directory may be given (a disk volume instead of RAM:).
    let base = match std::env::args_os().nth(1) {
        Some(dir) => std::path::PathBuf::from(dir),
        None => std::env::current_dir()?,
    };
    println!("base {:?}", base);
    let mut seed = [0u8; 32];
    getrandom::fill(&mut seed).map_err(|_| io::Error::other("getentropy"))?;
    let out = rustix::stdio::stdout();
    let cells = terminal_size::terminal_size_of(out);
    println!("tty {} console {:?}", rustix::termios::isatty(out), cells);
    match rustix::termios::tcgetwinsize(out) {
        Ok(w) => ensure(
            w.ws_row > 0
                && w.ws_col > 0
                && cells
                    == Some((
                        terminal_size::Width(w.ws_col),
                        terminal_size::Height(w.ws_row),
                    )),
            "console size",
        )?,
        Err(e) => ensure(
            e.raw_os_error() == libc::ENOTTY && cells.is_none(),
            "unexpected console error",
        )?,
    }
    let dir = tempdir_in(&base)?;
    let root = dir.path().to_owned();
    println!("tempdir {:?}", root);
    let p = root.join("one");
    let q = root.join("two");
    let mut f = fs::OpenOptions::new()
        .read(true)
        .write(true)
        .create_new(true)
        .open(&p)?;
    ensure(
        terminal_size::terminal_size_of(&f).is_none(),
        "regular file tty",
    )?;
    ensure(rio::write(&f, b"hello")? == 5, "write")?;
    f.rewind()?;
    let mut buf = [0; 5];
    let other = rio::dup(&f)?;
    ensure(
        rio::read(&other, &mut buf)? == 5 && &buf == b"hello",
        "dup read",
    )?;
    drop(other);
    ensure(rio::read(&f, &mut buf)? == 0, "EOF")?;
    println!("IO OK");
    let st = rfs::fstat(&f)?;
    ensure(st.st_size == 5, "size")?;
    println!("stat {} {} {}", st.st_dev, st.st_ino, st.st_size);
    drop(f);
    ensure(
        matches!(fs::File::create_new(&p),Err(e) if e.kind()==io::ErrorKind::AlreadyExists),
        "create_new collision",
    )?;
    rfs::rename(&p, &q)?;
    ensure(fs::read(&q)? == b"hello", "rename")?;
    rfs::unlink(&q)?;
    ensure(
        rfs::unlink(&q) == Err(rio::Errno::NOENT),
        "missing file errno",
    )?;
    ensure(rfs::unlink("bad\0path") == Err(rio::Errno::INVAL), "NUL")?;
    println!("FS OK");
    errors(&root)?;
    named(&root)?;
    extra_handles(&root)?;
    unnamed(&root)?;
    persist(&root)?;
    race(&root)?;
    nested(&root)?;
    match dir.close() {
        Ok(()) => println!("TempDir close OK"),
        Err(e) if !cfg!(target_abi = "abiv1") && e.kind() == io::ErrorKind::Unsupported => {
            ensure(
                matches!(fs::remove_dir_all(&root), Err(e) if e.raw_os_error()==Some(libc::ENOTSUP)),
                "remove_dir_all mismatch",
            )?;
            fs::remove_dir(&root)?;
            println!("LIMIT PORT TempDir close ENOTSUP, empty rmdir OK");
        }
        Err(e) => return Err(e),
    }
    ensure(!root.try_exists()?, "cleanup")?;
    Ok(())
}

fn named(root: &Path) -> io::Result<()> {
    let normal = NamedTempFile::new_in(root)?;
    let normal_path = normal.path().to_owned();
    normal.close()?;
    ensure(!normal_path.try_exists()?, "normal close")?;
    let automatic = NamedTempFile::new_in(root)?;
    let automatic_path = automatic.path().to_owned();
    drop(automatic);
    ensure(!automatic_path.try_exists()?, "automatic cleanup")?;
    println!("close and drop OK");
    let mut file = NamedTempFile::new_in(root)?;
    file.write_all(b"first")?;
    file.flush()?;
    let path = file.path().to_owned();
    let mut text = String::new();
    file.reopen()?.read_to_string(&mut text)?;
    ensure(text == "first", "reopen")?;
    println!("NamedTempFile OK");
    let old = root.join("original");
    fs::rename(&path, &old)?;
    let mut replace = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&path)?;
    replace.write_all(b"other")?;
    drop(replace);
    let result = file.reopen();
    ensure(
        matches!(result,Err(e) if e.kind()==io::ErrorKind::NotFound && e.to_string().contains("original tempfile has been replaced")),
        "replacement identity",
    )?;
    println!("replacement rejected");
    let (handle, temp_path) = file.into_parts();
    drop(handle);
    ensure(fs::read(&path)? == b"other", "replacement contents")?;
    temp_path.close()?;
    fs::remove_file(old)?;

    ensure(!path.try_exists()?, "NamedTempFile cleanup")
}

/// Error paths must report the error, not a short success.
fn errors(root: &Path) -> io::Result<()> {
    let p = root.join("ro");
    fs::write(&p, b"data")?;
    let ro = fs::File::open(&p)?;
    // POSIX: EBADF. The C library decides; the backend passes its answer through.
    let w = rio::write(&ro, b"x");
    match w {
        Err(e) if e == rio::Errno::BADF => {}
        Err(e) => println!(
            "LIMIT SYSTEM write on a read-only fd fails with {e:?}, POSIX says EBADF; file now {:?}",
            String::from_utf8_lossy(&fs::read(&p)?)
        ),
        Ok(n) => println!(
            "LIMIT SYSTEM write on a read-only fd returned Ok({n}); file now {:?}",
            String::from_utf8_lossy(&fs::read(&p)?)
        ),
    }
    let t = rustix::termios::tcgetwinsize(&ro);
    ensure(
        matches!(t, Err(e) if e.raw_os_error() == libc::ENOTTY),
        "tcgetwinsize on a file is not ENOTTY",
    )?;
    ensure(!rustix::termios::isatty(&ro), "file is a tty")?;
    // A second handle for writing while one for reading is open.
    let wo = match fs::OpenOptions::new().write(true).open(&p) {
        Ok(f) => {
            drop(ro);
            f
        }
        Err(e) if e.raw_os_error() == Some(libc::EBUSY) => {
            println!("LIMIT SYSTEM opening for writing while open for reading: {e:?}");
            drop(ro);
            fs::OpenOptions::new().write(true).open(&p)?
        }
        Err(e) => return Err(e),
    };
    let mut buf = [0u8; 4];
    match rio::read(&wo, &mut buf) {
        Err(e) if e == rio::Errno::BADF => {}
        Err(e) => println!("LIMIT SYSTEM read on a write-only fd fails with {e:?}, POSIX says EBADF"),
        Ok(n) => println!("LIMIT SYSTEM read on a write-only fd returned Ok({n})"),
    }
    // dup2 replaces the target descriptor: writes through it reach the source file.
    let q = root.join("dup2");
    let a = fs::OpenOptions::new().read(true).write(true).create_new(true).open(&q)?;
    let b = fs::OpenOptions::new().read(true).write(true).create_new(true).open(root.join("dup2b"))?;
    let mut b = std::os::fd::OwnedFd::from(b);
    rio::dup2(&a, &mut b)?;
    ensure(rio::write(&b, b"via b")? == 5, "dup2 write")?;
    drop(b);
    drop(a);
    ensure(fs::read(&q)? == b"via b", "dup2 target")?;
    ensure(fs::read(root.join("dup2b"))?.is_empty(), "dup2 old file changed")?;
    drop(wo);
    for n in ["ro", "dup2", "dup2b"] {
        fs::remove_file(root.join(n))?;
    }
    println!("errors OK");
    Ok(())
}

/// Another handle on a NamedTempFile keeps the file open. close() must say so.
fn extra_handles(root: &Path) -> io::Result<()> {
    for how in ["reopen", "try_clone"] {
        let t = NamedTempFile::new_in(root)?;
        let path = t.path().to_owned();
        let extra = if how == "reopen" { t.reopen()? } else { t.as_file().try_clone()? };
        match t.close() {
            Ok(()) => {
                ensure(!path.try_exists()?, "close reported success but the file is still there")?;
                println!("{how}: close removed the file while another handle was open");
            }
            Err(e) => {
                ensure(path.try_exists()?, "close failed but the file is gone")?;
                println!("LIMIT SYSTEM {how}: close with another open handle fails: {e} ({:?})", e.raw_os_error());
            }
        }
        drop(extra);
        if path.try_exists()? {
            fs::remove_file(&path)?;
        }
        // Dropping instead of close: the error cannot be reported, the name stays.
        let t = NamedTempFile::new_in(root)?;
        let path = t.path().to_owned();
        let extra = if how == "reopen" { t.reopen()? } else { t.as_file().try_clone()? };
        drop(t);
        let left = path.try_exists()?;
        drop(extra);
        if left {
            println!("LIMIT SYSTEM {how}: drop with another open handle leaves the file");
            fs::remove_file(&path)?;
        }
    }
    println!("extra handles OK");
    Ok(())
}

/// tempfile::tempfile() deletes the name right after creating the file.
fn unnamed(root: &Path) -> io::Result<()> {
    let dir = root.join("unnamed");
    fs::create_dir(&dir)?;
    let mut f = tempfile::tempfile_in(&dir)?;
    f.write_all(b"scratch")?;
    f.rewind()?;
    let mut s = String::new();
    f.read_to_string(&mut s)?;
    ensure(s == "scratch", "unnamed readback")?;
    let open_names = fs::read_dir(&dir)?.count();
    drop(f);
    let names = fs::read_dir(&dir)?.count();
    if open_names > 0 || names > 0 {
        println!("LIMIT SYSTEM tempfile(): {open_names} name(s) while open, {names} after drop");
        for e in fs::read_dir(&dir)? {
            fs::remove_file(e?.path())?;
        }
    } else {
        println!("tempfile(): no name left");
    }
    fs::remove_dir(&dir)?;
    println!("unnamed OK");
    Ok(())
}

/// persist() replaces, persist_noclobber() must never replace.
fn persist(root: &Path) -> io::Result<()> {
    let target = root.join("target");
    let mut a = NamedTempFile::new_in(root)?;
    a.write_all(b"A")?;
    let a_path = a.path().to_owned();
    match a.persist_noclobber(&target) {
        Ok(_) => {
            ensure(fs::read(&target)? == b"A", "noclobber contents")?;
            ensure(!a_path.try_exists()?, "noclobber left the temporary name")?;
            println!("persist_noclobber to a new name OK");
            let mut b = NamedTempFile::new_in(root)?;
            b.write_all(b"B")?;
            let r = b.persist_noclobber(&target);
            ensure(
                matches!(&r, Err(e) if e.error.kind() == io::ErrorKind::AlreadyExists),
                "noclobber over an existing name",
            )?;
            ensure(fs::read(&target)? == b"A", "noclobber replaced the target")?;
            drop(r);
        }
        Err(e) => {
            println!("LIMIT SYSTEM persist_noclobber (hard link): {} ({:?})", e.error, e.error.raw_os_error());
            ensure(!target.try_exists()?, "failed noclobber created the target")?;
            fs::write(&target, b"A")?;
        }
    }
    let mut c = NamedTempFile::new_in(root)?;
    c.write_all(b"C")?;
    let c_path = c.path().to_owned();
    match c.persist(&target) {
        Ok(f) => {
            drop(f);
            ensure(fs::read(&target)? == b"C", "persist contents")?;
            ensure(!c_path.try_exists()?, "persist left the temporary name")?;
            println!("persist over an existing name OK");
        }
        Err(e) => {
            println!("LIMIT SYSTEM persist of an open file over an existing name: {} ({:?})", e.error, e.error.raw_os_error());
            ensure(fs::read(&target)? == b"A", "failed persist changed the target")?;
            drop(e.file);
        }
    }
    fs::remove_file(&target)?;
    // The same replacement with the source closed: stdc rename deletes the
    // target first, but only when it can lock the source exclusively.
    let (src, dst) = (root.join("src"), root.join("dst"));
    fs::write(&src, b"S")?;
    fs::write(&dst, b"D")?;
    match rfs::rename(&src, &dst) {
        Ok(()) => {
            ensure(fs::read(&dst)? == b"S" && !src.try_exists()?, "rename over an existing name")?;
            println!("rename of a closed file over an existing name OK");
        }
        Err(e) => {
            println!("LIMIT SYSTEM rename of a closed file over an existing name: {e:?}");
            fs::remove_file(&src)?;
        }
    }
    fs::remove_file(&dst)?;
    println!("persist OK");
    Ok(())
}

/// Exclusive creation from several threads at once: exactly one winner per name.
fn race(root: &Path) -> io::Result<()> {
    use std::sync::{Arc, Barrier};
    const THREADS: usize = 4;
    const NAMES: usize = 40;
    let barrier = Arc::new(Barrier::new(THREADS));
    let handles: Vec<_> = (0..THREADS)
        .map(|_| {
            let barrier = barrier.clone();
            let root = root.to_owned();
            std::thread::spawn(move || -> io::Result<Vec<bool>> {
                let mut won = Vec::new();
                for i in 0..NAMES {
                    barrier.wait();
                    match fs::File::create_new(root.join(format!("race{i}"))) {
                        Ok(_) => won.push(true),
                        Err(e) if e.kind() == io::ErrorKind::AlreadyExists => won.push(false),
                        Err(e) => return Err(e),
                    }
                }
                Ok(won)
            })
        })
        .collect();
    let mut wins = vec![0; NAMES];
    for h in handles {
        let won = h.join().map_err(|_| io::Error::other("race thread panicked"))??;
        for (i, w) in won.into_iter().enumerate() {
            wins[i] += w as usize;
        }
    }
    for i in 0..NAMES {
        fs::remove_file(root.join(format!("race{i}")))?;
    }
    let bad: Vec<_> = wins.iter().enumerate().filter(|(_, n)| **n != 1).collect();
    println!("race: {} names, {} without exactly one winner {:?}", NAMES, bad.len(), bad);
    ensure(bad.is_empty(), "create_new is not exclusive")
}

/// remove_dir_all on a tree with files and directories several levels deep.
fn nested(root: &Path) -> io::Result<()> {
    let top = root.join("tree");
    for d in 0..3 {
        let mut dir = top.join(format!("d{d}"));
        for level in 0..3 {
            dir = dir.join(format!("l{level}"));
            fs::create_dir_all(&dir)?;
            for f in 0..12 {
                fs::write(dir.join(format!("f{f}")), b"x")?;
            }
        }
    }
    match fs::remove_dir_all(&top) {
        Ok(()) => {
            ensure(!top.try_exists()?, "remove_dir_all left the tree")?;
            println!("remove_dir_all tree OK");
        }
        Err(e) if !cfg!(target_abi = "abiv1") && e.raw_os_error() == Some(libc::ENOTSUP) => {
            println!("LIMIT PORT remove_dir_all ENOTSUP (std without the path-based fallback)");
            remove_tree(&top)?;
        }
        Err(e) => return Err(e),
    }
    Ok(())
}

/// Cleanup for a probe-made tree only: no links are created, so plain recursion is safe here.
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

/// `--size`: only the console answers, for checks before and after a resize.
fn size() {
    let out = rustix::stdio::stdout();
    let tty = rustix::termios::isatty(out);
    let raw = rustix::termios::tcgetwinsize(out);
    let cells = terminal_size::terminal_size_of(out);
    match raw {
        Ok(w) => println!(
            "SIZE tty {tty} rows {} cols {} xpixel {} ypixel {} terminal_size {:?}",
            w.ws_row, w.ws_col, w.ws_xpixel, w.ws_ypixel, cells
        ),
        Err(e) => println!("SIZE tty {tty} error {e:?} terminal_size {:?}", cells),
    }
}

fn main() {
    if std::env::args().nth(1).as_deref() == Some("--size") {
        return size();
    }
    match run() {
        Ok(()) => println!("RUSTIX PASS"),
        Err(e) => {
            println!("RUSTIX FAIL {:?}", e);
            std::process::exit(20)
        }
    }
}
