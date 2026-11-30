//! Runtime check of `std::process::Command` on AROS.
//!
//! Run without arguments on the target. The program starts itself as the
//! child for most checks, so it has to be started by its full path.
use std::env;
use std::fs::{self, File};
use std::io::{self, Read, Write};
use std::process::{exit, Command, Stdio};
use std::time::{Duration, Instant};

fn child(mode: &str, rest: &[String]) -> ! {
    match mode {
        "exit" => exit(rest[0].parse().unwrap()),
        "args" => {
            for arg in rest {
                println!("[{arg}]");
            }
        }
        "echo" => {
            let mut input = Vec::new();
            io::stdin().read_to_end(&mut input).unwrap();
            io::stdout().write_all(&input).unwrap();
        }
        "upper" => {
            // A stand-in for a formatter: the whole input, in capitals.
            let mut input = Vec::new();
            io::stdin().read_to_end(&mut input).unwrap();
            io::stdout().write_all(&input.to_ascii_uppercase()).unwrap();
        }
        "lines" => {
            // Answers every line at once, as a language server answers a request.
            let mut line = String::new();
            while io::stdin().read_line(&mut line).unwrap() > 0 {
                print!("got {line}");
                io::stdout().flush().unwrap();
                line.clear();
            }
        }
        "both" => {
            println!("to stdout");
            eprintln!("to stderr");
        }
        "env" => println!("{}", env::var(&rest[0]).unwrap_or_else(|_| "<unset>".into())),
        "cwd" => println!("{}", env::current_dir().unwrap().display()),
        "big" => {
            let block = [b'x'; 1024];
            let mut out = io::stdout();
            for _ in 0..rest[0].parse::<usize>().unwrap() {
                out.write_all(&block).unwrap();
            }
        }
        _ => exit(99),
    }
    exit(0)
}

struct Report {
    failed: u32,
}

impl Report {
    fn check(&mut self, name: &str, result: Result<(), String>) {
        match result {
            Ok(()) => println!("[ok]   {name}"),
            Err(why) => {
                self.failed += 1;
                println!("[FAIL] {name}: {why}");
            }
        }
    }
}

fn expect<T: PartialEq + std::fmt::Debug>(got: T, want: T) -> Result<(), String> {
    if got == want { Ok(()) } else { Err(format!("got {got:?}, want {want:?}")) }
}

fn text(e: impl std::fmt::Display) -> String {
    e.to_string()
}

fn main() {
    let args: Vec<String> = env::args().collect();
    if args.len() > 2 && args[1] == "--child" {
        child(&args[2], &args[3..]);
    }
    let me = env::current_exe().unwrap();
    let own = |mode: &str| {
        let mut command = Command::new(&me);
        command.arg("--child").arg(mode);
        command
    };
    // Manual check of the end of the program while a child still runs:
    // `--leave lines` (a child waiting for input) or `--leave wait`.
    if args.len() > 2 && args[1] == "--leave" {
        // Threads that are waiting when the program ends: with a time
        // limit on a condition variable, asleep, or without any limit.
        if let Some(kind) = args[2].strip_prefix("thread-") {
            // "shared": three threads on one mutex and condition variable,
            // as the idle workers of a thread pool are.
            let pair = std::sync::Arc::new((std::sync::Mutex::new(()), std::sync::Condvar::new()));
            for _ in 0..if kind == "shared" { 3 } else { 1 } {
                let (kind, pair) = (kind.to_owned(), pair.clone());
                std::thread::spawn(move || {
                    let guard = pair.0.lock().unwrap();
                    match kind.as_str() {
                        "timed" | "shared" => drop(pair.1.wait_timeout(guard, Duration::from_millis(1500)).unwrap()),
                        "sleep" => std::thread::sleep(Duration::from_millis(1500)),
                        _ => drop(pair.1.wait(guard).unwrap()),
                    }
                });
            }
            std::thread::sleep(Duration::from_millis(200));
            println!("thread waiting; leaving");
            exit(0);
        }
        let child = match args[2].as_str() {
            "wait" => Command::new("C:Wait").arg("20").stdout(Stdio::null()).spawn(),
            mode => own(mode).args(&args[3..]).stdin(Stdio::piped()).stdout(Stdio::piped()).spawn(),
        };
        println!("child started: {}; leaving", child.is_ok());
        exit(0);
    }
    let mut report = Report { failed: 0 };

    report.check("output of a system command", (|| {
        let out = Command::new("C:Echo").arg("hello").output().map_err(text)?;
        expect(out.status.code(), Some(0))?;
        expect(String::from_utf8_lossy(&out.stdout).into_owned(), "hello\n".to_owned())
    })());

    report.check("exit code", (|| {
        let status = own("exit").arg("7").status().map_err(text)?;
        expect(status.code(), Some(7))?;
        expect(status.success(), false)
    })());

    report.check("arguments keep spaces, quotes and stars", (|| {
        let out = own("args").args(["plain", "two words", "a\"b", "s*r", ""]).output().map_err(text)?;
        expect(String::from_utf8_lossy(&out.stdout).into_owned(),
               "[plain]\n[two words]\n[a\"b]\n[s*r]\n[]\n".to_owned())
    })());

    report.check("stdout and stderr are separate", (|| {
        let out = own("both").output().map_err(text)?;
        expect(String::from_utf8_lossy(&out.stdout).into_owned(), "to stdout\n".to_owned())?;
        expect(String::from_utf8_lossy(&out.stderr).into_owned(), "to stderr\n".to_owned())
    })());

    report.check("piped stdin reaches the child and ends", (|| {
        let mut child = own("echo").stdin(Stdio::piped()).stdout(Stdio::piped()).spawn().map_err(text)?;
        child.stdin.take().unwrap().write_all(b"first\nsecond\n").map_err(text)?;
        let mut got = String::new();
        child.stdout.take().unwrap().read_to_string(&mut got).map_err(text)?;
        expect(child.wait().map_err(text)?.code(), Some(0))?;
        expect(got, "first\nsecond\n".to_owned())
    })());

    report.check("request and answer over live pipes", (|| {
        let mut child = own("lines").stdin(Stdio::piped()).stdout(Stdio::piped()).spawn().map_err(text)?;
        let mut stdin = child.stdin.take().unwrap();
        let mut stdout = io::BufReader::new(child.stdout.take().unwrap());
        for n in 0..3 {
            writeln!(stdin, "request {n}").map_err(text)?;
            stdin.flush().map_err(text)?;
            let mut line = String::new();
            io::BufRead::read_line(&mut stdout, &mut line).map_err(text)?;
            expect(line, format!("got request {n}\n"))?;
        }
        expect(child.try_wait().map_err(text)?.is_none(), true)?;
        drop(stdin);
        expect(child.wait().map_err(text)?.code(), Some(0))
    })());

    report.check("a child that ends while its stdin is still open", (|| {
        let mut child = own("exit").arg("3").stdin(Stdio::piped()).spawn().map_err(text)?;
        let started = Instant::now();
        loop {
            if let Some(status) = child.try_wait().map_err(text)? {
                return expect(status.code(), Some(3));
            }
            if started.elapsed() > Duration::from_secs(10) {
                return Err("still running after 10 s".into());
            }
            std::thread::sleep(Duration::from_millis(50));
        }
    })());

    report.check("output larger than a pipe buffer", (|| {
        let out = own("big").arg("300").output().map_err(text)?;
        expect(out.stdout.len(), 300 * 1024)
    })());

    report.check("environment change reaches the child", (|| {
        let out = own("env").arg("RS_PROC_CHECK").env("RS_PROC_CHECK", "set here").output().map_err(text)?;
        expect(String::from_utf8_lossy(&out.stdout).into_owned(), "set here\n".to_owned())
    })());

    report.check("working directory", (|| {
        let out = own("cwd").current_dir("RAM:T").output().map_err(text)?;
        let got = String::from_utf8_lossy(&out.stdout).trim_end().to_owned();
        if got.eq_ignore_ascii_case("RAM:T") || got.eq_ignore_ascii_case("Ram Disk:T") {
            Ok(())
        } else {
            Err(format!("got {got:?}"))
        }
    })());

    report.check("stdout into a file", (|| {
        let path = "RAM:T/process-command.out";
        let file = File::create(path).map_err(text)?;
        let status = own("args").arg("to file").stdout(Stdio::from(file)).status().map_err(text)?;
        expect(status.code(), Some(0))?;
        let got = fs::read_to_string(path).map_err(text)?;
        fs::remove_file(path).map_err(text)?;
        expect(got, "[to file]\n".to_owned())
    })());

    report.check("missing program is an error from spawn", (|| {
        match Command::new("RAM:no-such-program").spawn() {
            Err(e) => expect(e.kind(), io::ErrorKind::NotFound),
            Ok(_) => Err("spawn succeeded".into()),
        }
    })());

    report.check("two children at once", (|| {
        let mut a = own("echo").stdin(Stdio::piped()).stdout(Stdio::piped()).spawn().map_err(text)?;
        let mut b = own("echo").stdin(Stdio::piped()).stdout(Stdio::piped()).spawn().map_err(text)?;
        b.stdin.take().unwrap().write_all(b"B").map_err(text)?;
        a.stdin.take().unwrap().write_all(b"A").map_err(text)?;
        let (mut ga, mut gb) = (String::new(), String::new());
        a.stdout.take().unwrap().read_to_string(&mut ga).map_err(text)?;
        b.stdout.take().unwrap().read_to_string(&mut gb).map_err(text)?;
        a.wait().map_err(text)?;
        b.wait().map_err(text)?;
        expect((ga, gb), ("A".to_owned(), "B".to_owned()))
    })());

    report.check("kill ends a waiting command", (|| {
        let started = Instant::now();
        let mut child = Command::new("C:Wait").arg("20").stdout(Stdio::null()).spawn().map_err(text)?;
        std::thread::sleep(Duration::from_secs(1));
        expect(child.try_wait().map_err(text)?.is_none(), true)?;
        child.kill().map_err(text)?;
        let status = child.wait().map_err(text)?;
        let took = started.elapsed();
        if took > Duration::from_secs(10) {
            return Err(format!("took {took:?}, status {status}"));
        }
        Ok(())
    })());

    println!("{} check(s) failed", report.failed);
    exit(report.failed as i32);
}
