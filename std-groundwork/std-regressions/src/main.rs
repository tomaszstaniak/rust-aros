//! std regressions on AROS: files, processes, threads, networking, streams
//! and the terminal. Each case runs on its own; a watchdog ends a hung run.
//!
//! stdreg [--tty yes|no] [--net] [--fat] [--deep] [--only GROUP] [--log FILE] [DIR]
//! stdreg --exe
//!   --tty   what stdout must be (a console, or redirected to a file)
//!   --net   a loopback TCP/IP stack is required (otherwise SKIP)
//!   --fat   DIR is on a FAT volume, which has limits of its own
//!   --deep  DIR takes files whose full name is longer than 1024 bytes; never
//!           on SFS, whose handler that brings down
//!   --log   also append every line to FILE, opened and closed per line, so
//!           it can be read while the program runs or after it hangs
//! Prints PASS/FAIL per check, LIMIT for a recorded deviation on this target
//! (does not fail the run), SKIP for an unavailable facility, NOTE for
//! information, and STDREG PASS or STDREG FAIL at the end (return code 20).
//! --exe only checks std::env::current_exe, for starts by different names.
//! Started from Workbench (C:WBRun) it does the same and leaves the line in
//! stdreg.workbench next to the program.
//! A case still running after two minutes is reported as TIMEOUT; the
//! program cannot end itself safely then (exit from another thread is not
//! supported on AROS), so the run has to be stopped from outside.
mod stacks;

use std::{
    collections::BTreeSet,
    env, fs,
    io::{self, BufRead, Read, Seek, SeekFrom, Write},
    net::{TcpListener, TcpStream, UdpSocket},
    path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::{atomic::{AtomicU32, Ordering}, mpsc, Arc, Barrier, Condvar, Mutex, OnceLock, RwLock},
    thread,
    time::{Duration, Instant, SystemTime},
};

static LOG: OnceLock<std::path::PathBuf> = OnceLock::new();

/// One output line: stdout, and the log file when one is given.
fn say(line: &str) {
    println!("{line}");
    if let Some(p) = LOG.get() {
        if let Ok(mut f) = fs::OpenOptions::new().create(true).append(true).open(p) {
            let _ = writeln!(f, "{line}");
        }
    }
}

macro_rules! say {
    ($($a:tt)*) => { say(&format!($($a)*)) };
}
mod dates; // after the macro it uses

struct Report {
    failed: Vec<String>,
    passes: usize,
    fat: bool,
    deep: bool,
}

fn abi() -> &'static str {
    if cfg!(target_arch = "aarch64") {
        "pi"
    } else if cfg!(target_abi = "abiv1") {
        "v1"
    } else {
        "v11"
    }
}

impl Report {
    /// A check with a recorded deviation on some targets: there a failure
    /// prints LIMIT with the reason instead of failing the run. A pass there
    /// is printed as XPASS so the record can be dropped.
    fn known(&mut self, id: &str, ok: bool, why: impl AsRef<str>, limits: &[(&str, &str, &str)]) {
        match limits.iter().find(|(a, _, _)| *a == abi()) {
            Some((_, class, note)) if !ok => say!("LIMIT {class} {id}: {} ({note})", why.as_ref()),
            Some((_, class, _)) => say!("XPASS {id}: passes; recorded LIMIT {class} can go"),
            None => self.check(id, ok, why),
        }
    }
    /// A check that a FAT volume cannot meet, whatever the target.
    fn not_on_fat(&mut self, id: &str, ok: bool, why: impl AsRef<str>, note: &str) {
        if self.fat && !ok {
            say!("LIMIT SYSTEM {id}: {} ({note})", why.as_ref());
        } else {
            self.check(id, ok, why);
        }
    }
    fn check(&mut self, id: &str, ok: bool, why: impl AsRef<str>) {
        if ok {
            self.passes += 1;
            say!("PASS {id}");
        } else {
            say!("FAIL {id}: {}", why.as_ref());
            self.failed.push(id.to_owned());
        }
    }
}

static CURRENT: Mutex<(String, Option<Instant>)> = Mutex::new((String::new(), None));
/// AROS ends a program only after all its threads have ended: the watchdog
/// must stop by itself.
static DONE: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
const CASE_LIMIT: Duration = Duration::from_secs(120);

fn watchdog() {
    thread::spawn(|| {
        let mut reported = String::new();
        loop {
            thread::sleep(Duration::from_secs(1));
            if DONE.load(std::sync::atomic::Ordering::SeqCst) {
                return;
            }
            let c = CURRENT.lock().unwrap_or_else(|e| e.into_inner());
            if let (name, Some(start)) = &*c {
                if start.elapsed() > CASE_LIMIT && *name != reported {
                    reported = name.clone();
                    let line = format!("TIMEOUT {name}: no end within {}s; stop the run from outside", CASE_LIMIT.as_secs());
                    drop(c);
                    say(&line);
                    eprintln!("{line}");
                }
            }
        }
    });
}

type Case = fn(&mut Report, &Path) -> io::Result<()>;

fn run_case(r: &mut Report, root: &Path, name: &str, f: Case) {
    say!("== {name}");
    *CURRENT.lock().unwrap_or_else(|e| e.into_inner()) = (name.to_owned(), Some(Instant::now()));
    let dir = root.join(name);
    match fs::create_dir(&dir) {
        Ok(()) => {
            if let Err(e) = f(r, &dir) {
                r.check(name, false, format!("case stopped: {e}"));
            }
            if let Err(e) = fs::remove_dir_all(&dir) {
                r.check(&format!("{name}.cleanup"), false, e.to_string());
            }
        }
        Err(e) => r.check(name, false, format!("setup: {e}")),
    }
    *CURRENT.lock().unwrap_or_else(|e| e.into_inner()) = (String::new(), None);
}

fn file_times(r: &mut Report, root: &Path) -> io::Result<()> {
    let time = |secs| SystemTime::UNIX_EPOCH + Duration::from_secs(secs);
    // The FAT handler of ABIv11 rounds a time up by two seconds.
    let same = |got: SystemTime, want: SystemTime| got == want || got == want + Duration::from_secs(2);
    // 2001-09-09 and 2023-11-14; even, because FAT counts in two seconds.
    let (first, second) = (time(1_000_000_000), time(1_700_000_000));
    let step = |name: &'static str| move |e: io::Error| io::Error::new(e.kind(), format!("{name}: {e}"));
    let p = root.join("times.txt");
    let mut f = fs::File::create(&p)?;
    f.write_all(b"x")?;
    // The handler dates the file again when a handle that wrote is closed.
    f.set_modified(first).map_err(step("time on the written file"))?;
    let copy = f.try_clone()?;
    drop(f);
    drop(copy);
    let after = fs::metadata(&p)?.modified()?;
    r.check("files.times_open", same(after, first), format!("{after:?}"));
    fs::OpenOptions::new().append(true).open(&p)?.write_all(b"z")?;
    let handler_dates = fs::metadata(&p)?.modified()? != after;
    let mut f = fs::OpenOptions::new().append(true).open(&p)?;
    f.set_modified(first).map_err(step("time before a write"))?;
    f.write_all(b"y")?;
    drop(f);
    let after = fs::metadata(&p)?.modified()?;
    if handler_dates {
        r.check("files.times_write_after", after > second, format!("{after:?}"));
    } else {
        say!("LIMIT SYSTEM files.times_write_after: the handler does not date a file it appends to");
    }
    let f = fs::File::open(&p)?;
    f.set_times(fs::FileTimes::new().set_accessed(first).set_modified(second)).map_err(step("time on a read handle"))?;
    drop(f);
    let got = fs::metadata(&p)?.modified()?;
    r.check("files.times_handle", same(got, second), format!("{got:?}"));
    fs::set_times(&p, fs::FileTimes::new().set_modified(first)).map_err(step("time by name"))?;
    let got = fs::metadata(&p)?.modified()?;
    r.check("files.times_name", same(got, first), format!("{got:?}"));
    let e = fs::set_times(&p, fs::FileTimes::new().set_accessed(second));
    r.check("files.times_access_only", matches!(&e, Err(e) if e.kind() == io::ErrorKind::Unsupported), format!("{e:?}"));
    let e = fs::set_times(&p, fs::FileTimes::new().set_modified(time(1)));
    r.check("files.times_before_1978", e.is_err(), "accepted");
    let e = fs::set_times(root.join("absent"), fs::FileTimes::new().set_modified(first));
    r.check("files.times_absent", matches!(&e, Err(e) if e.kind() == io::ErrorKind::NotFound), format!("{e:?}"));
    let d = root.join("times.dir");
    fs::create_dir(&d)?;
    fs::set_times(&d, fs::FileTimes::new().set_modified(first)).map_err(step("time on a directory"))?;
    let got = fs::metadata(&d)?.modified()?;
    r.check("files.times_directory", same(got, first), format!("{got:?}"));
    // Through a link: the file changes; the link itself has no time.
    let l = root.join("times.lnk");
    match std::os::unix::fs::symlink(&p, &l) {
        Err(e) => say!("SKIP files.times_link: {e}"),
        Ok(()) => {
            fs::set_times(&l, fs::FileTimes::new().set_modified(second))?;
            let got = fs::metadata(&p)?.modified()?;
            r.check("files.times_link", same(got, second), format!("{got:?}"));
            let e = fs::set_times_nofollow(&l, fs::FileTimes::new().set_modified(first));
            let got = fs::metadata(&p)?.modified()?;
            r.check("files.times_nofollow", e.is_err() && same(got, second), format!("{e:?} {got:?}"));
            fs::remove_file(&l)?;
        }
    }
    fs::remove_dir(&d)?;
    fs::remove_file(&p)?;
    r.check("env.os_name", std::env::consts::OS == "aros", std::env::consts::OS);
    Ok(())
}

/// remove_dir_all of a link to a directory, however the name ends: the link
/// goes or nothing does; the directory it points to stays whole.
fn remove_links(r: &mut Report, root: &Path) -> io::Result<()> {
    let base = root.join("links");
    let target = root.join("target");
    fs::create_dir(&target)?;
    fs::write(target.join("keep.txt"), "x")?;
    for (id, ending) in [("plain", ""), ("slash", "/"), ("dot", "/."), ("two_slashes", "//"), ("parent", "/..")] {
        fs::create_dir(&base)?;
        fs::write(base.join("beside.txt"), "x")?;
        let link = base.join("l");
        if let Err(e) = std::os::unix::fs::symlink(&target, &link) {
            say!("SKIP files.remove_link: {e}");
            fs::remove_dir_all(&base)?;
            break;
        }
        let mut name = link.clone().into_os_string();
        name.push(ending);
        let answer = fs::remove_dir_all(&name);
        let kept = target.join("keep.txt").exists() && base.join("beside.txt").exists();
        let link_there = fs::symlink_metadata(&link).is_ok();
        // In AmigaDOS names "l//" is the parent of l and "." a file name.
        let parent = ending == "/.." || (matches!(ending, "//" | "/.") && cfg!(aros_paths = "dos"));
        r.check(
            &format!("files.remove_link_{id}"),
            kept && if parent { answer.is_err() && link_there } else { answer.is_ok() && !link_there },
            format!("{answer:?}, others kept {kept}, link there {link_there}"),
        );
        if link_there {
            fs::remove_file(&link)?;
        }
        fs::remove_dir_all(&base)?;
    }
    fs::remove_dir_all(&target)
}

fn files(r: &mut Report, root: &Path) -> io::Result<()> {
    let p = root.join("a.txt");
    let mut f = fs::OpenOptions::new().read(true).write(true).create_new(true).open(&p)?;
    f.write_all(b"hello world")?;
    f.seek(SeekFrom::Start(6))?;
    let mut s = String::new();
    f.read_to_string(&mut s)?;
    r.check("files.write_seek_read", s == "world", &s);
    f.set_len(5)?;
    f.sync_all()?;
    let m = f.metadata()?;
    if m.len() == 11 {
        // files.append below shows whether the file itself was shortened.
        say!("LIMIT SYSTEM files.set_len_metadata: the handler still reports the old length");
    } else {
        r.check("files.set_len_metadata", m.len() == 5 && m.is_file(), format!("{m:?}"));
    }
    let modified = m.modified()?;
    r.check(
        "files.modified_time",
        modified > SystemTime::UNIX_EPOCH + Duration::from_secs(1_700_000_000),
        format!("{modified:?}"),
    );
    file_times(r, root)?;
    let clone = f.try_clone()?;
    drop(f);
    drop(clone);
    let mut a = fs::OpenOptions::new().append(true).open(&p)?;
    a.write_all(b"!")?;
    drop(a);
    r.check("files.append", fs::read(&p)? == b"hello!", "contents");
    r.check(
        "files.create_new_existing",
        matches!(fs::File::create_new(&p), Err(e) if e.kind() == io::ErrorKind::AlreadyExists),
        "not AlreadyExists",
    );
    let q = root.join("b.txt");
    let n = fs::copy(&p, &q)?;
    r.check("files.copy", n == 6 && fs::read(&q)? == b"hello!", "copy");
    fs::rename(&q, root.join("c.txt"))?;
    r.check("files.rename", !q.exists() && root.join("c.txt").exists(), "rename");
    fs::create_dir_all(root.join("d/e/f"))?;
    for name in ["x", "y", "z"] {
        fs::write(root.join("d").join(name), name)?;
    }
    let names: BTreeSet<_> = fs::read_dir(root.join("d"))?
        .map(|e| e.map(|e| e.file_name().to_string_lossy().into_owned()))
        .collect::<io::Result<_>>()?;
    r.check("files.read_dir", names == ["e", "x", "y", "z"].map(String::from).into(), format!("{names:?}"));
    let canon = fs::canonicalize(root.join("d/e"))?;
    r.check(
        "files.canonicalize",
        canon.is_absolute() && canon.ends_with("d/e") && canon.is_dir(),
        format!("{canon:?}"),
    );
    r.check(
        "files.missing_not_found",
        matches!(fs::metadata(root.join("nothing")), Err(e) if e.kind() == io::ErrorKind::NotFound),
        "not NotFound",
    );
    // Advisory locks between two handles of this program.
    say!("STEP files.lock");
    let l1 = fs::File::open(&p)?;
    let l2 = fs::File::open(&p)?;
    l1.lock()?;
    let second = l2.try_lock();
    r.check("files.lock_exclusive", matches!(second, Err(fs::TryLockError::WouldBlock)), format!("{second:?}"));
    l1.unlock()?;
    let again = l2.try_lock();
    r.check("files.lock_after_unlock", again.is_ok(), format!("{again:?}"));
    drop((l1, l2));
    remove_links(r, root)?;
    fs::remove_dir_all(root.join("d"))?;
    r.check("files.remove_dir_all", !root.join("d").exists(), "tree left");
    Ok(())
}

/// std's path rules and the names the C library gives must be of one kind:
/// the target's path profile (docs/profiles.md).
fn paths(r: &mut Report, _: &Path) -> io::Result<()> {
    let dos = cfg!(aros_paths = "dos");
    say!("NOTE paths.profile {}", if dos { "dos" } else { "unix" });
    r.check("paths.dos_name", Path::new("T:x").is_absolute() == dos, "is_absolute");
    r.check("paths.unix_name", Path::new("/T/x").is_absolute() != dos, "is_absolute");
    let temp = env::temp_dir();
    r.check("paths.temp_dir", temp.is_absolute() && temp.is_dir(), format!("{temp:?}"));
    let file = temp.join("stdreg-paths");
    fs::write(&file, b"x")?;
    let canon = fs::canonicalize(&file)?;
    r.check(
        "paths.canonicalize",
        canon.is_absolute() && canon.parent().is_some_and(Path::is_dir) && fs::read(&canon)? == b"x",
        format!("{file:?} -> {canon:?}"),
    );
    fs::remove_file(&file)?;
    let before = env::current_dir()?;
    r.check("paths.current_dir", before.is_absolute() && before.is_dir(), format!("{before:?}"));
    env::set_current_dir(&temp)?;
    let there = env::current_dir()?;
    env::set_current_dir(&before)?;
    r.check(
        "paths.set_current_dir",
        fs::canonicalize(&there)? == fs::canonicalize(&temp)? && env::current_dir()? == before,
        format!("{there:?}"),
    );
    let me = env::current_exe()?;
    r.check("paths.current_exe", me.is_absolute() && me.is_file(), format!("{me:?}"));
    // The program and its directory by their canonical names.
    let program = fs::canonicalize(&me)?;
    let out = Command::new(&program).args(["--child", "cwd"]).current_dir(&temp).output()?;
    let seen = PathBuf::from(String::from_utf8_lossy(&out.stdout).trim());
    r.check(
        "paths.command",
        out.status.success() && seen.is_absolute() && fs::canonicalize(&seen)? == fs::canonicalize(&temp)?,
        format!("{program:?} in {temp:?}: {out:?}"),
    );
    Ok(())
}

fn threads(r: &mut Report, _: &Path) -> io::Result<()> {
    say!("STEP threads.spawn");
    let counter = Arc::new(Mutex::new(0u32));
    let handles: Vec<_> = (0..4)
        .map(|i| {
            let c = counter.clone();
            thread::Builder::new().name(format!("worker{i}")).spawn(move || {
                for _ in 0..1000 {
                    *c.lock().unwrap() += 1;
                }
                thread::current().name().map(str::to_owned)
            })
        })
        .collect::<io::Result<_>>()?;
    let names: Vec<_> = handles.into_iter().map(|h| h.join().ok().flatten()).collect();
    r.check("threads.spawn_join_mutex", *counter.lock().unwrap() == 4000, "count");
    r.check("threads.names", names.iter().enumerate().all(|(i, n)| n.as_deref() == Some(&format!("worker{i}"))), format!("{names:?}"));
    let mut data = [1u64, 2, 3, 4];
    thread::scope(|s| {
        for v in data.iter_mut() {
            s.spawn(move || *v *= 10);
        }
    });
    r.check("threads.scoped", data == [10, 20, 30, 40], format!("{data:?}"));
    let (tx, rx) = mpsc::channel();
    let producer = thread::spawn(move || (0..1000u32).for_each(|i| tx.send(i).unwrap()));
    let sum: u32 = rx.iter().sum();
    let _ = producer.join();
    r.check("threads.channel", sum == 499500, sum.to_string());
    let (stx, srx) = mpsc::sync_channel(1);
    let p = thread::spawn(move || (0..50u32).for_each(|i| stx.send(i).unwrap()));
    let got: Vec<_> = srx.iter().collect();
    let _ = p.join();
    r.check("threads.sync_channel", got.len() == 50, got.len().to_string());
    say!("STEP threads.condvar");
    let pair = Arc::new((Mutex::new(false), Condvar::new()));
    let start = Instant::now();
    let (lock, cv) = &*pair;
    let res = cv.wait_timeout(lock.lock().unwrap(), Duration::from_millis(200)).unwrap().1;
    let waited = start.elapsed();
    r.check("threads.condvar_timeout", res.timed_out() && waited >= Duration::from_millis(190), format!("{waited:?}"));
    let p2 = pair.clone();
    let notifier = thread::spawn(move || {
        thread::sleep(Duration::from_millis(50));
        *p2.0.lock().unwrap() = true;
        p2.1.notify_all();
    });
    let g = cv.wait_timeout_while(lock.lock().unwrap(), Duration::from_secs(10), |ready| !*ready).unwrap();
    r.check("threads.condvar_notify", *g.0 && !g.1.timed_out(), "not notified");
    drop(g);
    let _ = notifier.join();
    say!("STEP threads.barrier");
    // The owner of a Mutex must not get a second guard.
    let m = Mutex::new(0);
    let g = m.lock().unwrap();
    let second = m.try_lock();
    r.check("threads.try_lock_owner", matches!(second, Err(std::sync::TryLockError::WouldBlock)), format!("{second:?}"));
    drop(second);
    drop(g);
    say!("STEP threads.relock");
    let me = env::current_exe()?;
    let out = Command::new(&me).args(["--child", "relock"]).output()?;
    let text = String::from_utf8_lossy(&out.stdout);
    let err = String::from_utf8_lossy(&out.stderr);
    r.check(
        "threads.mutex_relock_refused",
        out.status.code() == Some(3) && err.contains("failed to lock mutex") && !text.contains("relocked"),
        format!("{:?} {text:?} {err:?}", out.status),
    );
    let barrier = Arc::new(Barrier::new(3));
    let bs: Vec<_> = (0..3).map(|_| { let b = barrier.clone(); thread::spawn(move || b.wait().is_leader()) }).collect();
    let leaders = bs.into_iter().filter_map(|h| h.join().ok()).filter(|l| *l).count();
    r.check("threads.barrier", leaders == 1, leaders.to_string());
    let rw = RwLock::new(5);
    {
        let a = rw.read().unwrap();
        let b = rw.read().unwrap();
        r.check("threads.rwlock_readers", *a + *b == 10, "readers");
    }
    *rw.write().unwrap() += 1;
    r.check("threads.rwlock_writer", *rw.read().unwrap() == 6, "writer");
    static ONCE: OnceLock<u32> = OnceLock::new();
    let vals: Vec<_> = (0..4).map(|i| thread::spawn(move || *ONCE.get_or_init(|| i))).filter_map(|h| h.join().ok()).collect();
    r.check("threads.oncelock", vals.windows(2).all(|w| w[0] == w[1]) && vals.len() == 4, format!("{vals:?}"));
    // Thread-local destructors run when a thread ends.
    static DROPS: Mutex<u32> = Mutex::new(0);
    struct D;
    impl Drop for D {
        fn drop(&mut self) {
            *DROPS.lock().unwrap() += 1;
        }
    }
    thread_local!(static T: D = const { D });
    let ts: Vec<_> = (0..3).map(|_| thread::spawn(|| T.with(|_| ()))).collect();
    ts.into_iter().for_each(|h| { let _ = h.join(); });
    let drops = *DROPS.lock().unwrap();
    r.check("threads.tls_destructors", drops == 3, drops.to_string());
    let t = Instant::now();
    thread::sleep(Duration::from_millis(100));
    let slept = t.elapsed();
    r.check("threads.sleep", slept >= Duration::from_millis(100) && slept < Duration::from_secs(2), format!("{slept:?}"));
    let parked = thread::current();
    let unparker = thread::spawn(move || {
        thread::sleep(Duration::from_millis(30));
        parked.unpark();
    });
    let t = Instant::now();
    thread::park_timeout(Duration::from_secs(10));
    r.check("threads.park_unpark", t.elapsed() < Duration::from_secs(5), format!("{:?}", t.elapsed()));
    let _ = unparker.join();
    say!("NOTE threads.available_parallelism {:?}", thread::available_parallelism());
    Ok(())
}

/// Panics that unwind: caught, with the destructors run, on both kinds of task.
fn panics(r: &mut Report, _: &Path) -> io::Result<()> {
    if cfg!(not(panic = "unwind")) {
        say!("SKIP panics: built with panic=abort");
        return Ok(());
    }
    struct Count<'a>(&'a AtomicU32);
    impl Drop for Count<'_> {
        fn drop(&mut self) {
            self.0.fetch_add(1, Ordering::SeqCst);
        }
    }
    #[inline(never)]
    fn fall(depth: u32, n: &AtomicU32) -> u32 {
        let _c = Count(n);
        if depth == 0 { panic!("expected panic") }
        fall(depth - 1, n) + 1
    }
    say!("STEP panics.catch");
    let n = AtomicU32::new(0);
    let caught = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| fall(9, &n)));
    r.check("panics.catch", caught.is_err() && n.load(Ordering::SeqCst) == 10, format!("{n:?}"));
    say!("STEP panics.thread");
    let joined = thread::spawn(|| {
        let n = AtomicU32::new(0);
        fall(3, &n)
    })
    .join();
    let text = joined.as_ref().err().and_then(|e| e.downcast_ref::<&str>().copied());
    r.check("panics.thread_join", text == Some("expected panic"), format!("{text:?}"));
    let lock = Arc::new(Mutex::new(0));
    let l = lock.clone();
    let _ = thread::spawn(move || {
        let _held = l.lock();
        panic!("expected panic with a lock")
    })
    .join();
    r.check("panics.poisoned_lock", lock.lock().is_err(), "not poisoned");
    Ok(())
}

fn own_stacks(r: &mut Report, _: &Path) -> io::Result<()> {
    let result = stacks::run(|step| say!("STEP stacks: {step}"));
    say!("NOTE stacks.switches {result:?}");
    r.check("stacks.coroutines", matches!(result, Ok(n) if n > 0), format!("{result:?}"));
    Ok(())
}

fn process(r: &mut Report, root: &Path) -> io::Result<()> {
    let me = env::current_exe()?;
    say!("NOTE process.current_exe {me:?}");
    say!("STEP process.status");
    let st = Command::new(&me).args(["--child", "exit", "3"]).status()?;
    r.check("process.exit_status", st.code() == Some(3), format!("{st:?}"));
    say!("STEP process.output");
    let out = Command::new(&me).args(["--child", "args", "a b", "c"]).output()?;
    r.check(
        "process.args_output",
        out.status.success() && String::from_utf8_lossy(&out.stdout).trim() == "a b|c",
        format!("{out:?}"),
    );
    say!("STEP process.env");
    let out = Command::new(&me).args(["--child", "env"]).env("STDREG_X", "value 1").output()?;
    r.known(
        "process.env",
        String::from_utf8_lossy(&out.stdout).trim() == "value 1",
        format!("{out:?}"),
        &[("v11", "PORT", "Command::env does not reach the child; std passes it in execve's envp, cause in the C library not established")],
    );
    say!("STEP process.pipes");
    let mut child = Command::new(&me)
        .args(["--child", "upper"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()?;
    let mut input = child.stdin.take().ok_or_else(|| io::Error::other("stdin"))?;
    input.write_all(b"line one\nline two\n")?;
    drop(input);
    let out = child.wait_with_output()?;
    r.check(
        "process.stdin_stdout_stderr",
        out.status.success() && out.stdout == b"LINE ONE\nLINE TWO\n" && out.stderr == b"done\n",
        format!("{out:?}"),
    );
    say!("STEP process.current_dir");
    let out = Command::new(&me).args(["--child", "cwd"]).current_dir(root).output()?;
    let seen = String::from_utf8_lossy(&out.stdout).trim().to_owned();
    let want = root.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    r.check("process.current_dir", out.status.success() && seen.ends_with(&want), format!("{out:?}"));
    say!("STEP process.missing");
    let missing = me.with_file_name("stdreg-does-not-exist");
    let res = Command::new(&missing).status();
    r.check("process.missing_program", matches!(&res, Err(e) if e.kind() == io::ErrorKind::NotFound), format!("{res:?}"));
    say!("STEP process.try_wait");
    let mut c = Command::new(&me).args(["--child", "exit", "0"]).spawn()?;
    let start = Instant::now();
    let mut done = None;
    while start.elapsed() < Duration::from_secs(30) {
        if let Some(s) = c.try_wait()? {
            done = Some(s);
            break;
        }
        thread::sleep(Duration::from_millis(20));
    }
    if done.is_none() {
        done = Some(c.wait()?);
    }
    r.check("process.try_wait", done.is_some_and(|s| s.success()), format!("{done:?}"));
    Ok(())
}

fn streams(r: &mut Report, _: &Path) -> io::Result<()> {
    // More than the pipe holds at once, written from another thread.
    say!("STEP streams.large");
    let (mut rd, mut wr) = io::pipe()?;
    let writer = thread::spawn(move || -> io::Result<()> {
        let block = [7u8; 4096];
        for _ in 0..64 {
            wr.write_all(&block)?;
        }
        Ok(())
    });
    let mut all = Vec::new();
    rd.read_to_end(&mut all)?;
    let wrote = writer.join().map_err(|_| io::Error::other("writer panicked"))?;
    r.check("streams.pipe_large", wrote.is_ok() && all.len() == 64 * 4096 && all.iter().all(|b| *b == 7), format!("{} bytes", all.len()));
    say!("STEP streams.lines");
    let (rd, mut wr) = io::pipe()?;
    wr.write_all(b"a\nbb\nccc")?;
    drop(wr);
    let lines: Vec<_> = io::BufReader::new(rd).lines().collect::<io::Result<_>>()?;
    r.check("streams.pipe_lines_eof", lines == ["a", "bb", "ccc"], format!("{lines:?}"));
    say!("STEP streams.broken");
    let (rd, wr) = io::pipe()?;
    drop(rd);
    let res = (&wr).write(b"x");
    r.known(
        "streams.pipe_broken",
        matches!(&res, Err(e) if e.kind() == io::ErrorKind::BrokenPipe),
        format!("{res:?}"),
        &[("v11", "SYSTEM", "the C library pipe accepts a write after the reader closed")],
    );
    let mut out = io::stdout().lock();
    writeln!(out, "NOTE streams.stdout_lock ok")?;
    out.flush()?;
    drop(out);
    eprintln!("NOTE streams.stderr ok");
    Ok(())
}

fn net(r: &mut Report, _: &Path, required: bool) -> io::Result<()> {
    let l = match TcpListener::bind("127.0.0.1:0") {
        Ok(l) => l,
        Err(e) if !required => {
            say!("SKIP net: {e}");
            return Ok(());
        }
        Err(e) => return Err(e),
    };
    let addr = l.local_addr()?;
    say!("STEP net.connect");
    let mut c = TcpStream::connect(addr)?;
    let (mut s, peer) = l.accept()?;
    r.check("net.accept_peer", peer.ip().is_loopback(), peer.to_string());
    // One thread, so in turns; net-threads covers sockets across threads.
    say!("STEP net.transfer");
    let mut total = 0;
    let block = [5u8; 8192];
    let mut buf = [0u8; 8192];
    for _ in 0..16 {
        c.write_all(&block)?;
        s.read_exact(&mut buf)?;
        total += buf.iter().filter(|b| **b == 5).count();
    }
    r.check("net.tcp_transfer", total == 16 * 8192, total.to_string());
    say!("STEP net.timeout");
    s.set_read_timeout(Some(Duration::from_millis(300)))?;
    let t = Instant::now();
    let res = s.read(&mut buf);
    r.check(
        "net.read_timeout",
        matches!(&res, Err(e) if matches!(e.kind(), io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut))
            && t.elapsed() >= Duration::from_millis(250),
        format!("{res:?} after {:?}", t.elapsed()),
    );
    c.shutdown(std::net::Shutdown::Write)?;
    s.set_read_timeout(None)?;
    let res = s.read(&mut buf);
    r.check("net.shutdown_eof", matches!(res, Ok(0)), format!("{res:?}"));
    say!("STEP net.udp");
    let u1 = UdpSocket::bind("127.0.0.1:0")?;
    let u2 = UdpSocket::bind("127.0.0.1:0")?;
    u1.send_to(b"datagram", u2.local_addr()?)?;
    u2.set_read_timeout(Some(Duration::from_secs(5)))?;
    let (n, from) = u2.recv_from(&mut buf)?;
    r.check("net.udp", &buf[..n] == b"datagram" && from == u1.local_addr()?, format!("{n} from {from}"));
    let res = TcpStream::connect(l.local_addr().map(|mut a| { a.set_port(1); a })?);
    r.check("net.refused", matches!(&res, Err(e) if e.kind() == io::ErrorKind::ConnectionRefused), format!("{res:?}"));
    let resolved = std::net::ToSocketAddrs::to_socket_addrs("localhost:80").map(|i| i.collect::<Vec<_>>());
    say!("NOTE net.localhost {resolved:?}");
    let clone = c.try_clone();
    say!("NOTE net.try_clone {:?}", clone.as_ref().map(|_| ()).map_err(|e| e.kind()));
    Ok(())
}

fn child(args: &[String]) -> ! {
    let code = match args.first().map(String::as_str) {
        Some("exit") => args.get(1).and_then(|n| n.parse().ok()).unwrap_or(1),
        Some("dates-exit") => dates::child_exit(&args[1]),
        Some("args") => {
            println!("{}", args[1..].join("|"));
            0
        }
        Some("cwd") => {
            println!("{}", env::current_dir().map(|d| d.display().to_string()).unwrap_or_default());
            0
        }
        Some("env") => {
            println!("{}", env::var("STDREG_X").unwrap_or_default());
            0
        }
        Some("relock") => {
            // std must deadlock or panic here; a second guard would alias.
            // abort() on AROS opens a requester, so leave through exit(3).
            std::panic::set_hook(Box::new(|info| {
                eprintln!("{info}");
                std::process::exit(3)
            }));
            let m = Mutex::new(0);
            let a = m.lock();
            let b = m.lock();
            println!("relocked {}", a.is_ok() && b.is_ok());
            0
        }
        Some("upper") => {
            let mut s = String::new();
            let ok = io::stdin().read_to_string(&mut s).is_ok();
            print!("{}", s.to_uppercase());
            eprintln!("done");
            if ok { 0 } else { 1 }
        }
        _ => 2,
    };
    let _ = io::stdout().flush();
    std::process::exit(code)
}

/// current_exe names this very file: it is there and starts like the program
/// in memory does.
fn exe() -> (bool, String) {
    match env::current_exe() {
        Ok(p) => (p.is_absolute() && p.is_file() && p.file_name().is_some_and(|n| n.eq_ignore_ascii_case("stdreg")), format!("{p:?}")),
        Err(e) => (false, e.to_string()),
    }
}

fn main() {
    let argv0 = env::args_os().next();
    if argv0.is_none() || env::args().nth(1).as_deref() == Some("--exe") {
        let (ok, what) = exe();
        let line = format!("{} exe {what} from {argv0:?}", if ok { "PASS" } else { "FAIL" });
        if argv0.is_none() {
            // Workbench: no console; the current directory is the program's.
            let _ = fs::write("stdreg.workbench", line + "\n");
        } else {
            println!("{line}");
        }
        std::process::exit(if ok { 0 } else { 20 });
    }
    let args: Vec<String> = env::args().skip(1).collect();
    if args.first().map(String::as_str) == Some("--child") {
        child(&args[1..]);
    }
    let (mut tty, mut need_net, mut fat, mut deep, mut base, mut only) = (None, false, false, false, None, None);
    let mut it = args.iter();
    while let Some(a) = it.next() {
        match a.as_str() {
            "--tty" => tty = it.next().map(|v| v == "yes"),
            "--net" => need_net = true,
            "--fat" => fat = true,
            "--deep" => deep = true,
            "--only" => only = it.next().cloned(),
            "--log" => {
                let _ = LOG.set(it.next().map(Into::into).unwrap_or_default());
            }
            s if s.starts_with("--") => {
                say!("usage: stdreg [--tty yes|no] [--net] [--fat] [--deep] [--only GROUP] [--log FILE] [DIR] | --exe");
                std::process::exit(10)
            }
            _ => base = Some(a.clone()),
        }
    }
    watchdog();
    let mut r = Report { failed: Vec::new(), passes: 0, fat, deep };
    use std::io::IsTerminal;
    let terminal = (io::stdin().is_terminal(), io::stdout().is_terminal(), io::stderr().is_terminal());
    say!("NOTE terminal stdin {} stdout {} stderr {}", terminal.0, terminal.1, terminal.2);
    if let Some(want) = tty {
        r.check("terminal.stdout_is_terminal", terminal.1 == want, format!("is_terminal {}", terminal.1));
    }
    r.check("env.args", env::args().count() == args.len() + 1, "argument count");
    unsafe { env::set_var("STDREG_SELF", "1") };
    r.check("env.set_get", env::var("STDREG_SELF").as_deref() == Ok("1"), "var");
    unsafe { env::remove_var("STDREG_SELF") };
    r.check("env.remove", env::var("STDREG_SELF").is_err(), "var left");
    let now = SystemTime::now().duration_since(SystemTime::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0);
    r.check("time.system_time", now > 1_780_000_000, now.to_string());
    let base = base.map(Into::into).unwrap_or_else(|| env::current_dir().unwrap_or_default());
    let root = std::path::PathBuf::from(&base).join(format!("stdreg-{}", std::process::id()));
    if let Err(e) = fs::create_dir(&root) {
        say!("STDREG FAIL setup {root:?}: {e}");
        DONE.store(true, std::sync::atomic::Ordering::SeqCst);
        std::process::exit(20)
    }
    say!("root {root:?}");
    let cases: [(&str, Case); 8] = [("files", files), ("dates", dates::run), ("paths", paths), ("threads", threads), ("panics", panics), ("stacks", own_stacks), ("process", process), ("streams", streams)];
    let wanted = |name: &str| only.as_deref().is_none_or(|o: &str| o == name);
    for (name, f) in cases {
        if wanted(name) {
            run_case(&mut r, &root, name, f);
        }
    }
    if wanted("net") {
        say!("== net");
        *CURRENT.lock().unwrap_or_else(|e| e.into_inner()) = ("net".into(), Some(Instant::now()));
        if let Err(e) = net(&mut r, &root, need_net) {
            r.check("net", false, format!("case stopped: {e}"));
        }
    }
    *CURRENT.lock().unwrap_or_else(|e| e.into_inner()) = (String::new(), None);
    DONE.store(true, std::sync::atomic::Ordering::SeqCst);
    let removed = fs::remove_dir(&root);
    r.check("cleanup", removed.is_ok(), format!("{removed:?}"));
    if r.failed.is_empty() {
        say!("STDREG PASS {} checks", r.passes);
    } else {
        say!("STDREG FAIL {}: {}", r.failed.len(), r.failed.join(" "));
        let _ = io::stdout().flush();
        std::process::exit(20)
    }
}
