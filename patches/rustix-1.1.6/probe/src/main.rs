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
    let base = std::env::current_dir()?;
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
    named(&root)?;
    match dir.close() {
        Ok(()) => println!("TempDir close OK"),
        Err(e) if !cfg!(target_abi = "abiv1") && e.kind() == io::ErrorKind::Unsupported => {
            ensure(
                matches!(fs::remove_dir_all(&root), Err(e) if e.raw_os_error()==Some(libc::ENOTSUP)),
                "remove_dir_all mismatch",
            )?;
            fs::remove_dir(&root)?;
            println!("LIMIT TempDir close ENOTSUP, empty rmdir OK");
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

fn main() {
    match run() {
        Ok(()) => println!("RUSTIX PASS"),
        Err(e) => {
            println!("RUSTIX FAIL {:?}", e);
            std::process::exit(20)
        }
    }
}
