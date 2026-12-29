//! Networking from any thread: std and, with the feature `tokio`, Tokio.
//! See README.md for the options and the expected results per network stack.
use std::io::{self, ErrorKind, Read, Write};
use std::net::{TcpListener, TcpStream, ToSocketAddrs, UdpSocket};
use std::sync::atomic::{AtomicUsize, Ordering::SeqCst};
use std::sync::{mpsc, Barrier, OnceLock};
use std::thread;
use std::time::{Duration, Instant};

static LOG: OnceLock<String> = OnceLock::new();
macro_rules! say {
    ($($t:tt)*) => {{
        let line = format!($($t)*);
        println!("{line}");
        let _ = io::stdout().flush();
        if let Some(path) = LOG.get() {
            if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(path) {
                let _ = writeln!(f, "{line}");
            }
        }
    }};
}

/// What a socket does on a thread that did not make it.
#[derive(Clone, Copy, PartialEq, Debug)]
enum Mode {
    /// One library base for the program: sockets work everywhere.
    Shared,
    /// One base per thread: only the creator may use a socket.
    PerThread,
}

struct Report {
    passes: usize,
    failed: Vec<String>,
}
impl Report {
    fn check(&mut self, name: &str, result: Result<String, String>) {
        match result {
            Ok(note) => {
                say!("PASS {name} {note}");
                self.passes += 1;
            }
            Err(why) => {
                say!("FAIL {name}: {why}");
                self.failed.push(name.into());
            }
        }
    }
    fn case(&mut self, name: &str, f: impl FnOnce() -> Result<String, String>) {
        say!("STEP {name}");
        let start = Instant::now();
        let before = free_sockets();
        let result = f();
        let ms = start.elapsed().as_millis();
        // What a case opened is closed again when it ends.
        let mut after = free_sockets();
        for _ in 0..20 {
            if after >= before { break }
            thread::sleep(Duration::from_millis(50));
            after = free_sockets();
        }
        let result = if after < before && !name.ends_with("churn") {
            result.and_then(|n| Err(format!("{} sockets left open ({n})", before - after)))
        } else {
            result
        };
        self.check(name, result.map(|n| format!("{n} ({ms} ms)")).map_err(|e| format!("{e} ({ms} ms)")));
    }
}

fn text(e: io::Error) -> String {
    format!("{e} [{:?} {:?}]", e.kind(), e.raw_os_error())
}
fn unsupported(e: &io::Error) -> bool {
    e.kind() == ErrorKind::Unsupported || e.raw_os_error() == Some(86) || e.raw_os_error() == Some(45)
}

fn dns(name: &str) -> Result<String, String> {
    let found: Vec<_> = (name, 80).to_socket_addrs().map_err(text)?.collect();
    if found.is_empty() {
        return Err("no address".into());
    }
    Ok(format!("{name} {} address(es)", found.len()))
}

fn http(name: &str) -> Result<String, String> {
    let addr = (name, 80).to_socket_addrs().map_err(text)?.next().ok_or("no address")?;
    let mut s = TcpStream::connect_timeout(&addr, Duration::from_secs(20)).map_err(text)?;
    s.set_read_timeout(Some(Duration::from_secs(20))).map_err(text)?;
    write!(s, "GET / HTTP/1.1\r\nHost: {name}\r\nConnection: close\r\n\r\n").map_err(text)?;
    let mut answer = Vec::new();
    s.read_to_end(&mut answer).map_err(text)?;
    if !answer.starts_with(b"HTTP/1.") {
        return Err(format!("unexpected answer of {} bytes", answer.len()));
    }
    Ok(format!("{} bytes", answer.len()))
}

/// A complete exchange with every socket on the calling thread.
fn exchange(rounds: usize) -> Result<String, String> {
    let listener = TcpListener::bind("127.0.0.1:0").map_err(text)?;
    let mut a = TcpStream::connect(listener.local_addr().map_err(text)?).map_err(text)?;
    let (mut b, _) = listener.accept().map_err(text)?;
    let mut buf = [0u8; 4096];
    for i in 0..rounds {
        let block = [i as u8; 4096];
        a.write_all(&block).map_err(text)?;
        b.read_exact(&mut buf).map_err(text)?;
        if buf != block {
            return Err(format!("round {i}: wrong data"));
        }
        b.write_all(&buf[..16]).map_err(text)?;
        a.read_exact(&mut buf[..16]).map_err(text)?;
    }
    drop(a);
    match b.read(&mut buf) {
        Ok(0) => Ok(format!("{rounds} rounds")),
        other => Err(format!("after close: {other:?}")),
    }
}

fn on_thread<T: Send + 'static>(f: impl FnOnce() -> Result<T, String> + Send + 'static) -> Result<T, String> {
    thread::spawn(f).join().map_err(|_| "thread panicked".to_string())?
}

fn mode() -> Result<Mode, String> {
    let socket = UdpSocket::bind("127.0.0.1:0").map_err(text)?;
    on_thread(move || match socket.local_addr() {
        Ok(_) => Ok(Mode::Shared),
        Err(e) if unsupported(&e) => Ok(Mode::PerThread),
        Err(e) => Err(text(e)),
    })
}

fn parallel_dns(names: &'static [String]) -> Result<String, String> {
    let threads: Vec<_> = (0..6)
        .map(|i| {
            thread::spawn(move || {
                for round in 0..3 {
                    // Every third lookup is of a name that does not exist:
                    // its error must not reach another thread's answer.
                    if (i + round) % 3 == 0 {
                        if dns("no-such-host.invalid").is_ok() {
                            return Err("a missing name was found".to_string());
                        }
                    } else {
                        dns(&names[(i + round) % names.len()])?;
                    }
                }
                Ok(())
            })
        })
        .collect();
    for t in threads {
        t.join().map_err(|_| "panicked".to_string())??;
    }
    Ok("6 threads, 18 lookups".into())
}

fn parallel_tcp() -> Result<String, String> {
    let threads: Vec<_> = (0..6).map(|_| thread::spawn(|| exchange(40))).collect();
    for t in threads {
        t.join().map_err(|_| "panicked".to_string())??;
    }
    Ok("6 threads x 40 rounds".into())
}

/// Accept, read and drop on three different threads.
fn handover(mode: Mode) -> Result<String, String> {
    let listener = TcpListener::bind("127.0.0.1:0").map_err(text)?;
    let addr = listener.local_addr().map_err(text)?;
    if mode == Mode::PerThread {
        let mut client = TcpStream::connect(addr).map_err(text)?;
        let (mut server, _) = listener.accept().map_err(text)?;
        let (mut server, refused) = on_thread(move || {
            let r = server.write(b"x");
            Ok((server, r))
        })?;
        if !matches!(&refused, Err(e) if unsupported(e)) {
            return Err(format!("use on another thread: {refused:?}"));
        }
        // Still intact for its owner, and closed for the peer when another
        // thread drops it, at the owner's next socket call.
        server.write_all(b"ok").map_err(text)?;
        let mut buf = [0; 2];
        client.read_exact(&mut buf).map_err(text)?;
        thread::spawn(move || drop(server)).join().map_err(|_| "panicked")?;
        return match client.read(&mut buf) {
            Ok(0) => Ok("refused elsewhere, foreign drop closes".into()),
            other => Err(format!("after a foreign drop: {other:?}")),
        };
    }
    let server = thread::spawn(move || listener.accept().map(|(s, _)| s).map_err(text));
    let mut client = on_thread(move || TcpStream::connect(addr).map_err(text))?;
    let mut server = server.join().map_err(|_| "panicked")??;
    // Blocked in read on one thread while others write to the same socket pair.
    let reader = thread::spawn(move || {
        let mut got = Vec::new();
        server.read_to_end(&mut got).map(|_| (server, got)).map_err(text)
    });
    for i in 0..8u8 {
        client = on_thread(move || client.write_all(&[i; 1000]).map(|_| client).map_err(text))?;
    }
    client.shutdown(std::net::Shutdown::Write).map_err(text)?;
    let (server, got) = reader.join().map_err(|_| "panicked")??;
    let good = got.len() == 8000 && got.iter().enumerate().all(|(i, b)| *b as usize == i / 1000);
    if !good {
        return Err(format!("{} bytes, wrong data", got.len()));
    }
    thread::spawn(move || drop(server)).join().map_err(|_| "panicked")?;
    match client.read(&mut [0; 4]) {
        Ok(0) => Ok("accept, connect, read, write and drop on different threads".into()),
        other => Err(format!("after drop: {other:?}")),
    }
}

/// Threads that start, use the network and end; more of them than a base
/// has descriptors, so leaked sockets would show.
fn churn(count: usize, mode: Mode) -> Result<String, String> {
    for i in 0..count {
        on_thread(|| exchange(1)).map_err(|e| format!("thread {i}: {e}"))?;
    }
    // Threads that end without closing what they made. A thread's own base
    // takes its sockets with it; the program's keeps them until it is full.
    for i in 0..count {
        on_thread(|| UdpSocket::bind("127.0.0.1:0").map(std::mem::forget).map_err(text))
            .or_else(|e| if mode == Mode::Shared && i >= 32 && e.contains("24") { Ok(()) } else { Err(format!("forgetting thread {i}: {e}")) })?;
    }
    Ok(format!("{count} + {count} threads"))
}

fn errors() -> Result<String, String> {
    let listener = TcpListener::bind("127.0.0.1:0").map_err(text)?;
    let addr = listener.local_addr().map_err(text)?;
    match TcpListener::bind(addr) {
        Err(e) if e.kind() == ErrorKind::AddrInUse => {}
        other => return Err(format!("second bind: {other:?}")),
    }
    drop(listener);
    match TcpStream::connect(addr) {
        Err(e) if e.kind() == ErrorKind::ConnectionRefused => {}
        other => return Err(format!("connect to a closed port: {other:?}")),
    }
    match TcpStream::connect_timeout(&addr, Duration::from_secs(5)) {
        Err(e) if e.kind() == ErrorKind::ConnectionRefused => {}
        other => return Err(format!("connect_timeout to a closed port: {other:?}")),
    }
    let udp = UdpSocket::bind("127.0.0.1:0").map_err(text)?;
    udp.set_nonblocking(true).map_err(text)?;
    match udp.recv(&mut [0; 4]) {
        Err(e) if e.kind() == ErrorKind::WouldBlock => {}
        other => return Err(format!("non-blocking recv: {other:?}")),
    }
    match ("no-such-host.invalid", 80).to_socket_addrs() {
        Err(e) if !unsupported(&e) => Ok(format!("missing name: {e}")),
        Err(e) => Err(text(e)),
        Ok(_) => Err("a missing name was found".into()),
    }
}

/// How many sockets this thread can still open.
fn free_sockets() -> usize {
    std::iter::from_fn(|| UdpSocket::bind("127.0.0.1:0").ok()).take(4096).collect::<Vec<_>>().len()
}

/// As many sockets as there are, then more, then all over again. The 64 (32
/// on ABIv11) are the program's with a shared base, otherwise the thread's.
fn limit() -> Result<String, String> {
    let mut counts = Vec::new();
    for round in 0..3 {
        let listener = TcpListener::bind("127.0.0.1:0").map_err(text)?;
        let addr = listener.local_addr().map_err(text)?;
        let mut held = Vec::new();
        let full = loop {
            match UdpSocket::bind("127.0.0.1:0") {
                Ok(s) => held.push(s),
                Err(e) => break e,
            }
            if held.len() > 4096 {
                return Err("no limit found".into());
            }
        };
        let too_many = |e: &io::Error| e.raw_os_error() == Some(24);
        if !too_many(&full) {
            return Err(format!("round {round}: socket: {}", text(full)));
        }
        match TcpStream::connect(addr) {
            Err(e) if too_many(&e) => {}
            other => return Err(format!("round {round}: connect without a socket left: {other:?}")),
        }
        // One place is enough to connect, but not to accept as well.
        held.pop();
        let mut client = TcpStream::connect(addr).map_err(|e| format!("round {round}: connect: {}", text(e)))?;
        match listener.accept() {
            Err(e) if too_many(&e) => {}
            other => return Err(format!("round {round}: accept without a socket left: {other:?}")),
        }
        counts.push(held.len() + 2);
        // The refused connection is still there when there is room again.
        held.pop();
        let (mut server, _) = listener.accept().map_err(|e| format!("round {round}: accept after closing one: {}", text(e)))?;
        server.write_all(b"data").map_err(text)?;
        let mut got = [0; 4];
        client.read_exact(&mut got).map_err(|e| format!("round {round}: read: {}", text(e)))?;
        // Files are counted apart from sockets.
        std::fs::metadata(std::env::current_exe().map_err(text)?).map_err(|e| format!("a file, with no socket left: {}", text(e)))?;
        drop((client, held, listener));
        exchange(5).map_err(|e| format!("round {round}: after closing: {e}"))?;
    }
    if counts.iter().any(|c| *c != counts[0]) {
        return Err(format!("sockets were lost: {counts:?}"));
    }
    if counts[0] != if cfg!(target_abi = "abiv1") { 64 } else { 32 } {
        return Err(format!("{} sockets", counts[0]));
    }
    Ok(format!("{} sockets, three times", counts[0]))
}

// The sockets of the program's own table, one level below `std`.
unsafe extern "C" {
    fn rs_socket(domain: i32, kind: i32, protocol: i32) -> i32;
}
fn descriptor(s: &impl std::os::fd::AsRawFd) -> i32 {
    s.as_raw_fd()
}

const RACERS: usize = 8;

/// `RACERS` threads run `f` at the same moment; what each returns.
fn race<T: Send>(f: impl Fn(usize) -> T + Sync) -> Vec<T> {
    let (barrier, go) = (Barrier::new(RACERS), AtomicUsize::new(0));
    thread::scope(|scope| {
        let threads: Vec<_> = (0..RACERS)
            .map(|i| {
                let (barrier, go, f) = (&barrier, &go, &f);
                scope.spawn(move || {
                    barrier.wait();
                    // The barrier wakes its threads one by one.
                    go.fetch_add(1, SeqCst);
                    let start = Instant::now();
                    while go.load(SeqCst) < RACERS && start.elapsed() < Duration::from_millis(20) {
                        std::hint::spin_loop();
                    }
                    f(i)
                })
            })
            .collect();
        threads.into_iter().map(|t| t.join().unwrap()).collect()
    })
}

/// Open sockets until `left` more are possible.
fn fill(left: usize) -> Vec<UdpSocket> {
    let mut held: Vec<_> = std::iter::from_fn(|| UdpSocket::bind("127.0.0.1:0").ok()).take(4096).collect();
    held.truncate(held.len().saturating_sub(left));
    held
}

/// What came out of a race for `left` places: as many winners, each with a
/// descriptor of its own that works, and EMFILE for the others.
fn winners<T: std::os::fd::AsRawFd>(got: &[io::Result<T>], left: usize, others: &[UdpSocket], port: impl Fn(&T) -> io::Result<u16>) -> Result<(), String> {
    let won: Vec<_> = got.iter().flatten().collect();
    if let Some(e) = got.iter().filter_map(|r| r.as_ref().err()).find(|e| e.raw_os_error() != Some(24)) {
        return Err(format!("refused with {e}"));
    }
    let mut numbers: Vec<_> = won.iter().map(|s| descriptor(*s)).chain(others.iter().map(descriptor)).collect();
    let all = numbers.len();
    numbers.sort();
    numbers.dedup();
    if numbers.len() != all {
        return Err(format!("{} of {all} sockets share a descriptor", all - numbers.len()));
    }
    for s in &won {
        port(s).map_err(|e| format!("a socket just made does not work: {}", text(e)))?;
    }
    if won.len() != left {
        return Err(format!("{} sockets in {left} places", won.len()));
    }
    Ok(())
}

/// The last places, wanted by more threads than there are.
fn last_places() -> Result<String, String> {
    let all = free_sockets();
    let (mut wrong, mut first) = (0, None);
    const ROUNDS: usize = 200;
    for round in 0..ROUNDS {
        let left = round % 4;
        let held = fill(left);
        let got = race(|_| UdpSocket::bind("127.0.0.1:0"));
        if let Err(e) = winners(&got, left, &held, |s| Ok(s.local_addr()?.port())) {
            wrong += 1;
            first.get_or_insert(format!("round {round}: {e}"));
        }
        drop((got, held));
    }
    let free = free_sockets();
    match first {
        Some(e) => Err(format!("{wrong} of {ROUNDS} rounds, {e}; {free} of {all} free afterwards")),
        None if free != all => Err(format!("{free} of {all} free afterwards")),
        None => Ok(format!("{ROUNDS} rounds")),
    }
}

/// The same with accept: the connections that find no place wait on.
fn last_accepts() -> Result<String, String> {
    let (mut wrong, mut first) = (0, None);
    const ROUNDS: usize = 60;
    for round in 0..ROUNDS {
        let left = round % 4;
        let listener = TcpListener::bind("127.0.0.1:0").map_err(text)?;
        let addr = listener.local_addr().map_err(text)?;
        let clients = (0..RACERS).map(|_| TcpStream::connect(addr)).collect::<io::Result<Vec<_>>>().map_err(text)?;
        let mut held = fill(left);
        let got = race(|_| listener.accept().map(|(s, _)| s));
        let result = winners(&got, left, &held, |s| Ok(s.peer_addr()?.port()));
        let mut served: Vec<_> = got.into_iter().flatten().collect();
        // With room again every client is served, and by its own socket.
        held.clear();
        while served.len() < RACERS {
            served.push(listener.accept().map_err(|e| format!("round {round}: a waiting connection was lost: {}", text(e)))?.0);
        }
        let mut answered = 0;
        for s in &mut served {
            let _ = s.write_all(&s.peer_addr().map_err(text)?.port().to_be_bytes());
        }
        for mut c in &clients {
            let mut port = [0; 2];
            c.set_read_timeout(Some(Duration::from_secs(5))).map_err(text)?;
            answered += usize::from(c.read_exact(&mut port).is_ok() && u16::from_be_bytes(port) == c.local_addr().map_err(text)?.port());
        }
        let result = result.and(if answered == RACERS { Ok(()) } else { Err(format!("{answered} of {RACERS} clients served")) });
        if let Err(e) = result {
            wrong += 1;
            first.get_or_insert(format!("round {round}: {e}"));
        }
    }
    first.map_or(Ok(format!("{ROUNDS} rounds")), |e| Err(format!("{wrong} of {ROUNDS} rounds, {e}")))
}

/// Making, failing, accepting and closing at once, close to the limit. No
/// more sockets than places at any time, and every place is back at the end.
fn crowded(mode: Mode) -> Result<String, String> {
    let limit = if cfg!(target_abi = "abiv1") { 64 } else { 32 };
    let all = free_sockets();
    let held = if mode == Mode::Shared { fill(6) } else { Vec::new() };
    let base = limit - all + held.len();
    let (open, most, failures) = (AtomicUsize::new(base), AtomicUsize::new(base), AtomicUsize::new(0));
    let results = race(|i| {
        let _filled = if mode == Mode::PerThread { fill(1) } else { Vec::new() };
        for n in 0..300 {
            if (n + i) % 5 == 0 {
                // No such type of socket: the place must come back.
                if unsafe { rs_socket(2, 99, 0) } >= 0 {
                    return Err("a socket of type 99".to_string());
                }
                failures.fetch_add(1, SeqCst);
                continue;
            }
            match UdpSocket::bind("127.0.0.1:0") {
                Ok(s) => {
                    // Counted after it is made and before it is closed, so
                    // never more than there are.
                    most.fetch_max(open.fetch_add(1, SeqCst) + 1, SeqCst);
                    s.local_addr().map_err(|e| format!("a socket just made does not work: {}", text(e)))?;
                    open.fetch_sub(1, SeqCst);
                }
                Err(e) if e.raw_os_error() == Some(24) && mode == Mode::Shared => {}
                Err(e) => return Err(text(e)),
            }
        }
        Ok(())
    });
    results.into_iter().collect::<Result<Vec<_>, _>>()?;
    let most = most.into_inner();
    if mode == Mode::Shared && most > limit {
        return Err(format!("{most} sockets open at once"));
    }
    drop(held);
    let free = free_sockets();
    if free != all {
        return Err(format!("{free} of {all} free afterwards"));
    }
    Ok(format!("at most {most} open, {} failures", failures.into_inner()))
}

/// Every thread has its own places, and one thread may close what another
/// has made while that one makes more.
fn own_places() -> Result<String, String> {
    let counts = race(|_| free_sockets());
    if counts.iter().any(|c| *c != 32) {
        return Err(format!("{counts:?}"));
    }
    let (send, receive) = mpsc::channel::<UdpSocket>();
    let closer = thread::spawn(move || receive.into_iter().map(drop).count());
    let mut made = 0;
    let start = Instant::now();
    while made < 500 && start.elapsed() < Duration::from_secs(20) {
        match UdpSocket::bind("127.0.0.1:0") {
            Ok(s) => {
                made += 1;
                let _ = send.send(s);
            }
            Err(e) if e.raw_os_error() == Some(24) => thread::yield_now(),
            Err(e) => return Err(text(e)),
        }
    }
    drop(send);
    let closed = closer.join().map_err(|_| "thread panicked")?;
    // Threads that end while others still drop their sockets.
    for _ in 0..40 {
        let sockets = thread::spawn(|| fill(24)).join().map_err(|_| "thread panicked")?;
        drop(sockets);
        let (send, receive) = mpsc::channel();
        let owner = thread::spawn(move || {
            for s in fill(24) {
                let _ = send.send(s);
            }
        });
        receive.into_iter().for_each(drop);
        owner.join().map_err(|_| "thread panicked")?;
    }
    let free = free_sockets();
    if made != 500 || closed != made || free != 32 {
        return Err(format!("{made} made, {closed} closed elsewhere, {free} free afterwards"));
    }
    Ok(format!("32 in each of {RACERS} threads, {closed} closed elsewhere"))
}

/// Open files must not cost sockets. On mainline both get their numbers from
/// one table of the whole system, so sockets come out above 63 here, where
/// waiting for them needs larger sets than fd_set.
fn beside_files() -> Result<String, String> {
    let exe = std::env::current_exe().map_err(text)?;
    let before = free_sockets();
    let files = (0..70).map(|_| std::fs::File::open(&exe)).collect::<io::Result<Vec<_>>>().map_err(text)?;
    let beside = free_sockets();
    if beside != before {
        return Err(format!("{before} sockets, but {beside} with {} files open", files.len()));
    }
    let listener = TcpListener::bind("127.0.0.1:0").map_err(text)?;
    let addr = listener.local_addr().map_err(text)?;
    let mut client = TcpStream::connect_timeout(&addr, Duration::from_secs(5)).map_err(text)?;
    let (mut server, _) = listener.accept().map_err(text)?;
    client.set_read_timeout(Some(Duration::from_millis(200))).map_err(text)?;
    let start = Instant::now();
    match client.read(&mut [0; 4]) {
        Err(e) if matches!(e.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut) && start.elapsed() >= Duration::from_millis(150) => {}
        other => return Err(format!("read without data: {other:?} after {:?}", start.elapsed())),
    }
    server.write_all(b"data").map_err(text)?;
    let mut got = [0; 4];
    client.read_exact(&mut got).map_err(text)?;
    exchange(5)?;
    #[cfg(feature = "tokio")]
    asynchronous::short()?;
    Ok(format!("{beside} sockets beside {} files", files.len()))
}

/// errno is the caller's: threads that fail in different ways at once.
fn error_isolation() -> Result<String, String> {
    let port = {
        let l = TcpListener::bind("127.0.0.1:0").map_err(text)?;
        l.local_addr().map_err(text)?
    };
    let threads: Vec<_> = (0..4)
        .map(|i| {
            thread::spawn(move || {
                let udp = UdpSocket::bind("127.0.0.1:0").map_err(text)?;
                udp.set_nonblocking(true).map_err(text)?;
                for _ in 0..200 {
                    if i % 2 == 0 {
                        match udp.recv(&mut [0; 4]) {
                            Err(e) if e.kind() == ErrorKind::WouldBlock => {}
                            other => return Err(format!("recv: {other:?}")),
                        }
                    } else {
                        match TcpStream::connect(port) {
                            Err(e) if e.kind() == ErrorKind::ConnectionRefused => {}
                            other => return Err(format!("connect: {other:?}")),
                        }
                    }
                }
                Ok(())
            })
        })
        .collect();
    for t in threads {
        t.join().map_err(|_| "panicked".to_string())??;
    }
    Ok("4 threads x 200 errors".into())
}

/// Leave threads waiting in the stack and return from main: the program has
/// to end. The caller sees whether it did.
fn leave_blocked(mode: Mode) -> io::Result<()> {
    // ABIv11's pthread library waits for every thread when a program ends and
    // cancels none, so a blocked thread, whatever it waits for, holds it.
    if cfg!(not(target_abi = "abiv1")) {
        say!("LIMIT SYSTEM exit: the program would wait for its blocked threads");
        return Ok(());
    }
    let (ready, started) = mpsc::channel();
    let r = ready.clone();
    thread::spawn(move || {
        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        let _ = r.send(());
        let _ = l.accept();
        say!("FAIL exit: accept returned");
    });
    let r = ready.clone();
    thread::spawn(move || {
        let u = UdpSocket::bind("127.0.0.1:0").unwrap();
        let _ = r.send(());
        let _ = u.recv(&mut [0; 4]);
        say!("FAIL exit: recv returned");
    });
    let mut threads = 2;
    if mode == Mode::Shared {
        let l = TcpListener::bind("127.0.0.1:0")?;
        let mut s = TcpStream::connect(l.local_addr()?)?;
        let (peer, _) = l.accept()?;
        std::mem::forget((l, peer));
        threads += 1;
        thread::spawn(move || {
            let _ = ready.send(());
            let _ = s.read_exact(&mut [0; 4]);
            say!("FAIL exit: read_exact returned");
        });
    }
    for _ in 0..threads {
        let _ = started.recv();
    }
    thread::sleep(Duration::from_millis(500));
    Ok(())
}

#[cfg(feature = "tokio")]
mod asynchronous {
    use super::*;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::runtime::{Builder, Runtime};

    pub fn current() -> Result<Runtime, String> {
        Builder::new_current_thread().enable_all().build().map_err(text)
    }
    pub fn multi() -> Result<Runtime, String> {
        Builder::new_multi_thread().worker_threads(4).enable_all().build().map_err(text)
    }

    async fn talk(tasks: usize, rounds: usize) -> Result<String, String> {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.map_err(text)?;
        let addr = listener.local_addr().map_err(text)?;
        let server = tokio::spawn(async move {
            for _ in 0..tasks {
                let (mut s, _) = listener.accept().await.map_err(text)?;
                tokio::spawn(async move {
                    let mut buf = [0; 512];
                    while let Ok(n) = s.read(&mut buf).await {
                        if n == 0 || s.write_all(&buf[..n]).await.is_err() {
                            break;
                        }
                    }
                });
            }
            Ok::<_, String>(())
        });
        let clients: Vec<_> = (0..tasks)
            .map(|i| {
                tokio::spawn(async move {
                    let mut s = tokio::net::TcpStream::connect(addr).await.map_err(text)?;
                    let mut threads = std::collections::HashSet::new();
                    for round in 0..rounds {
                        let out = [(i * 7 + round) as u8; 512];
                        let mut back = [0; 512];
                        s.write_all(&out).await.map_err(text)?;
                        s.read_exact(&mut back).await.map_err(text)?;
                        if out != back {
                            return Err("wrong data".to_string());
                        }
                        threads.insert(std::thread::current().id());
                        tokio::task::yield_now().await;
                    }
                    Ok(threads.len())
                })
            })
            .collect();
        let mut most = 0;
        for c in clients {
            most = most.max(c.await.map_err(|e| e.to_string())??);
        }
        server.await.map_err(|e| e.to_string())??;
        Ok(format!("{tasks} connections x {rounds}, a task ran on up to {most} thread(s)"))
    }

    pub fn short() -> Result<String, String> {
        current()?.block_on(limited(talk(4, 5)))
    }

    async fn fetch(name: &str) -> Result<String, String> {
        let addr = tokio::net::lookup_host((name, 80)).await.map_err(text)?.next().ok_or("no address")?;
        let mut s = tokio::net::TcpStream::connect(addr).await.map_err(text)?;
        let request = format!("GET / HTTP/1.1\r\nHost: {name}\r\nConnection: close\r\n\r\n");
        s.write_all(request.as_bytes()).await.map_err(text)?;
        let mut answer = Vec::new();
        s.read_to_end(&mut answer).await.map_err(text)?;
        if !answer.starts_with(b"HTTP/1.") {
            return Err(format!("unexpected answer of {} bytes", answer.len()));
        }
        Ok(format!("{} bytes", answer.len()))
    }

    async fn limited<T>(f: impl std::future::Future<Output = Result<T, String>>) -> Result<T, String> {
        tokio::time::timeout(Duration::from_secs(90), f).await.map_err(|_| "timed out".to_string())?
    }

    pub fn run(r: &mut Report, mode: Mode, name: Option<&'static str>) {
        r.case("tokio.current.tcp", || current()?.block_on(limited(talk(8, 20))));
        r.case("tokio.current.other_thread", || on_thread(|| current()?.block_on(limited(talk(8, 20)))));
        if let Some(n) = name {
            r.case("tokio.current.http", || on_thread(move || current()?.block_on(limited(fetch(n)))));
        }
        r.case("tokio.multi.tcp", || {
            let result = multi()?.block_on(async { tokio::spawn(limited(talk(16, 40))).await.map_err(|e| e.to_string())? });
            match (mode, result) {
                (Mode::Shared, result) => result,
                // Tasks move between workers and take their sockets along.
                (Mode::PerThread, Err(e)) => Ok(format!("not usable here, as documented: {e}")),
                (Mode::PerThread, Ok(n)) => Ok(format!("no task moved: {n}")),
            }
        });
        if let (Some(n), Mode::Shared) = (name, mode) {
            r.case("tokio.multi.http", || {
                multi()?.block_on(async move {
                    let all: Vec<_> = (0..4).map(|_| tokio::spawn(limited(fetch(n)))).collect();
                    let mut last = String::new();
                    for f in all {
                        last = f.await.map_err(|e| e.to_string())??;
                    }
                    Ok(format!("4 x {last}"))
                })
            });
        }
        r.case("tokio.restart", || {
            for _ in 0..10 {
                on_thread(|| current()?.block_on(limited(talk(1, 1))))?;
            }
            Ok("10 runtimes, one after another".into())
        });
    }
}

fn main() {
    let mut names: Vec<String> = Vec::new();
    let (mut leave, mut count) = (false, 80);
    let mut args = std::env::args().skip(1);
    while let Some(a) = args.next() {
        match a.as_str() {
            "--log" => drop(LOG.set(args.next().unwrap_or_default())),
            "--leave" => leave = true,
            "--churn" => count = args.next().and_then(|n| n.parse().ok()).unwrap_or(count),
            _ if a.starts_with("--") => {
                say!("usage: netthreads [--log FILE] [--churn COUNT] [--leave] [HOST ...]");
                std::process::exit(10);
            }
            _ => names.push(a),
        }
    }
    let names: &'static [String] = Vec::leak(names);
    // A panic would raise a requester on AROS and wait for a click.
    std::panic::set_hook(Box::new(|info| {
        say!("FAIL panic {info}");
        std::process::exit(20)
    }));
    let mode = match mode() {
        Ok(m) => m,
        Err(e) => {
            say!("NETTHREADS FAIL setup: {e}");
            std::process::exit(20)
        }
    };
    say!("MODE {mode:?}");
    say!("NOTE sockets {}", free_sockets());
    if leave {
        if let Err(e) = leave_blocked(mode) {
            say!("NETTHREADS FAIL leave: {e}");
            std::process::exit(20)
        }
        say!("NETTHREADS LEAVING");
        return;
    }
    let mut r = Report { passes: 0, failed: Vec::new() };
    r.case("main.tcp", || exchange(20));
    r.case("thread.tcp", || on_thread(|| exchange(20)));
    if let Some(n) = names.first() {
        r.case("main.dns", || dns(n));
        r.case("main.http", || http(n));
        r.case("thread.dns", || on_thread(move || dns(n)));
        r.case("thread.http", || on_thread(move || http(n)));
        r.case("parallel.dns", || parallel_dns(names));
    }
    r.case("parallel.tcp", parallel_tcp);
    r.case("handover", || handover(mode));
    r.case("errors.main", errors);
    r.case("errors.thread", || on_thread(errors));
    r.case("errors.isolation", error_isolation);
    #[cfg(feature = "tokio")]
    asynchronous::run(&mut r, mode, names.first().map(String::as_str));
    r.case("limit.main", limit);
    r.case("limit.thread", || on_thread(limit));
    r.case("limit.beside_files", beside_files);
    if mode == Mode::Shared {
        r.case("race.socket", last_places);
        r.case("race.accept", last_accepts);
    } else {
        r.case("race.own", own_places);
    }
    r.case("race.crowded", || crowded(mode));
    r.case("threads.churn", || churn(count, mode));
    if r.failed.is_empty() {
        say!("NETTHREADS PASS {} checks", r.passes);
    } else {
        say!("NETTHREADS FAIL {}: {}", r.failed.len(), r.failed.join(" "));
        std::process::exit(20);
    }
}
