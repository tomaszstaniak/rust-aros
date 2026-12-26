//! HTTPS through reqwest, rustls and aws-lc on AROS, set up like Zed's client.
//!
//! httpsreg HOST CA [PUBLIC-URL...]
//!   HOST  address of the machine running server.py
//!   CA    PEM file: the system's certificates and server.py's test CA
//! The first client uses the system's certificates alone, the second CA. The
//! public addresses need a way to the Internet.
use std::{
    error::Error,
    net::{IpAddr, SocketAddr},
    time::{Duration, Instant},
};

type Result<T> = std::result::Result<T, Box<dyn Error + Send + Sync>>;

struct Report(usize, usize);
impl Report {
    fn check(&mut self, id: &str, ok: bool, what: impl std::fmt::Display) {
        println!("{} {id}: {what}", if ok { "PASS" } else { "FAIL" });
        if ok { self.0 += 1 } else { self.1 += 1 }
    }
}

/// An error with everything beneath it: the reason is at the bottom.
fn chain(e: &dyn Error) -> String {
    let mut s = e.to_string();
    let mut e = e.source();
    while let Some(x) = e {
        s += &format!(" <- {x}");
        e = x.source();
    }
    s
}

fn client(host: IpAddr) -> reqwest::Result<reqwest::Client> {
    let mut b = reqwest::Client::builder()
        .use_rustls_tls()
        .connect_timeout(Duration::from_secs(5))
        .read_timeout(Duration::from_secs(10))
        .tcp_keepalive(Duration::from_secs(30))
        .pool_idle_timeout(Duration::from_secs(30))
        .http2_keep_alive_interval(Duration::from_secs(15))
        .http2_keep_alive_timeout(Duration::from_secs(10))
        .http2_keep_alive_while_idle(true)
        .user_agent("httpsreg");
    b = b.resolve("good.test", SocketAddr::new(host, 0));
    b.build()
}

async fn get(c: &reqwest::Client, url: &str) -> Result<(String, String, Vec<u8>)> {
    let r = c.get(url).send().await?.error_for_status()?;
    let version = format!("{:?}", r.version());
    let connection = r.headers().get("x-connection").and_then(|v| v.to_str().ok()).unwrap_or("").to_owned();
    Ok((version, connection, r.bytes().await?.to_vec()))
}

async fn refused(r: &mut Report, c: &reqwest::Client, id: &str, url: &str, reasons: &[&str]) {
    let start = Instant::now();
    match get(c, url).await {
        Ok((_, _, body)) => r.check(id, false, format!("accepted, {} bytes", body.len())),
        Err(e) => {
            let text = chain(&*e);
            r.check(id, reasons.iter().any(|x| text.contains(x)), format!("{text} ({:.1?})", start.elapsed()));
        }
    }
}

/// The body /size/N: byte i is i mod 251.
fn right(body: &[u8], size: usize) -> bool {
    body.len() == size && body.iter().enumerate().all(|(i, b)| *b == (i % 251) as u8)
}

async fn run(host: IpAddr, ca: &str, public: &[String]) -> Result<Report> {
    let mut r = Report(0, 0);
    let good = "https://good.test:9440";
    let system = client(host)?;
    refused(&mut r, &system, "unknown_ca", &format!("{good}/size/1"), &["UnknownIssuer"]).await;
    for url in public {
        let start = Instant::now();
        match get(&system, url).await {
            Ok((v, _, body)) => r.check("public", !body.is_empty(), format!("{url} {v} {} bytes {:.1?}", body.len(), start.elapsed())),
            Err(e) => r.check("public", false, format!("{url} {}", chain(&*e))),
        }
    }
    // Read once, when a client is built.
    unsafe { std::env::set_var("SSL_CERT_FILE", ca) };
    let c = client(host)?;
    let (v, first, body) = get(&c, &format!("{good}/size/1000")).await.map_err(|e| chain(&*e))?;
    r.check("own_ca", right(&body, 1000), v);
    let (_, second, _) = get(&c, &format!("{good}/size/10")).await.map_err(|e| chain(&*e))?;
    r.check("connection_reused", first == second, format!("{first} {second}"));
    let start = Instant::now();
    let (_, _, body) = get(&c, &format!("{good}/size/8000000")).await.map_err(|e| chain(&*e))?;
    r.check("large_body", right(&body, 8_000_000), format!("{:.1?}", start.elapsed()));

    refused(&mut r, &c, "expired", "https://good.test:9441/size/1", &["certificate expired"]).await;
    refused(&mut r, &c, "wrong_name", "https://good.test:9442/size/1", &["NotValidForName", "not valid for name"]).await;
    refused(&mut r, &c, "self_signed", "https://good.test:9443/size/1", &["UnknownIssuer", "CaUsedAsEndEntity"]).await;
    refused(&mut r, &c, "other_ca", "https://good.test:9444/size/1", &["UnknownIssuer", "BadSignature"]).await;
    refused(&mut r, &c, "old_tls", "https://good.test:9445/size/1", &["ProtocolVersion", "peer is incompatible", "HandshakeFailure"]).await;
    refused(&mut r, &c, "not_tls", "https://good.test:9446/size/1", &["InvalidContentType", "corrupt message"]).await;
    refused(&mut r, &c, "closed_in_handshake", "https://good.test:9447/size/1", &["eof", "reset", "Reset", "closed"]).await;
    refused(&mut r, &c, "silent_handshake", "https://good.test:9448/size/1", &["timed out"]).await;
    refused(&mut r, &c, "stalled_body", &format!("{good}/stall"), &["timed out"]).await;
    refused(&mut r, &c, "cut_body", &format!("{good}/cut"), &["eof", "end of file", "unexpected", "closed", "IncompleteMessage"]).await;
    refused(&mut r, &c, "nobody_listens", "https://good.test:9449/size/1", &["refused"]).await;

    let start = Instant::now();
    let tasks: Vec<_> = (0..12)
        .map(|i| {
            let (c, url) = (c.clone(), format!("{good}/size/{}", 300_000 + i));
            tokio::spawn(async move { get(&c, &url).await.map(|(_, _, b)| right(&b, 300_000 + i)).map_err(|e| chain(&*e)) })
        })
        .collect();
    let mut bad = Vec::new();
    for t in tasks {
        match t.await {
            Ok(Ok(true)) => {}
            other => bad.push(format!("{other:?}")),
        }
    }
    r.check("twelve_at_once", bad.is_empty(), format!("{bad:?} {:.1?}", start.elapsed()));
    let after = get(&c, &format!("{good}/size/5")).await;
    r.check("after_errors", after.is_ok_and(|a| right(&a.2, 5)), "a plain request");
    Ok(r)
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let (Some(Ok(host)), Some(ca)) = (args.first().map(|h| h.parse()), args.get(1)) else {
        println!("usage: httpsreg HOST CA [PUBLIC-URL...]");
        std::process::exit(10)
    };
    let _ = rustls::crypto::aws_lc_rs::default_provider().install_default();
    let runtime = tokio::runtime::Builder::new_multi_thread().worker_threads(2).enable_all().build().expect("runtime");
    let code = match runtime.block_on(run(host, ca, &args[2..])) {
        Ok(Report(pass, 0)) => {
            println!("HTTPSREG PASS {pass} checks");
            0
        }
        Ok(Report(_, bad)) => {
            println!("HTTPSREG FAIL {bad}");
            20
        }
        Err(e) => {
            println!("HTTPSREG FAIL {}", chain(&*e));
            20
        }
    };
    std::process::exit(code)
}
