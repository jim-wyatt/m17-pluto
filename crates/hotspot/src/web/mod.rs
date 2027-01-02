//! The status page: one thread that only reads what `run` reports. Nothing
//! here may touch the transmit side.
//!
//! `answer` turns the bytes of a request into those of the response without any
//! I/O. The rest moves bytes, one connection at a time.

// A panic would take the page down.
#![deny(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::indexing_slicing,
    clippy::panic
)]

pub mod auth;
pub mod http;
pub mod load;

use crate::{
    config, print_line,
    status::{Fixed, Report, Reporter, Status},
};
use auth::{Denied, Guard, Host};
use load::Meter;
use std::{
    fmt::Write as _,
    io::{self, ErrorKind, Read, Write},
    net::{IpAddr, Shutdown, SocketAddr, TcpListener, TcpStream},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering::Relaxed},
        mpsc::Receiver,
    },
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};

/// Between looks at the listener, and the longest wait for a client in one go.
/// The reports are taken in as often.
const POLL: Duration = Duration::from_millis(100);
/// After each connection. Bounds how much of the processor clients can use.
const PAUSE: Duration = Duration::from_millis(50);
/// To receive the head. Everybody else waits meanwhile. Browsers send it in one
/// go, and open connections they may not need.
const HEAD: Duration = Duration::from_millis(500);
/// To send the response.
const PATIENCE: Duration = Duration::from_secs(2);
/// For the client to take in a refusal, see `linger`.
const LINGER: Duration = Duration::from_millis(200);
const BIND_AGAIN: Duration = Duration::from_secs(5);
/// Most reports taken in at once, so that this always ends.
const BATCH: usize = 1024;

/// The running server. Drop stops it.
pub struct Web {
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

impl Drop for Web {
    fn drop(&mut self) {
        self.stop.store(true, Relaxed);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

pub fn spawn(
    settings: &config::Web,
    fixed: Fixed,
    reports: Receiver<Report>,
    reporter: Reporter,
) -> Web {
    let stop = Arc::<AtomicBool>::default();
    let now = Instant::now();
    let mut server = Server {
        stop: stop.clone(),
        reports,
        reporter: reporter.clone(),
        status: Status::new(fixed, now),
        guard: Guard::new(settings, now),
        meter: Meter::default(),
        said: String::new(),
    };
    for host in &settings.hosts {
        if Host::setting(host).is_none() {
            say(&reporter, &format!("web: {host:?} in hosts is not a name"));
        }
    }
    let listen = settings.listen;
    let thread = thread::Builder::new()
        .name("web".into())
        .spawn(move || server.run(listen));
    if let Err(e) = &thread {
        say(&reporter, &format!("web: no page: {e}"));
    }
    Web {
        stop,
        thread: thread.ok(),
    }
}

fn say(reporter: &Reporter, text: &str) {
    print_line(io::stdout(), text);
    reporter.log(text);
}

struct Server {
    stop: Arc<AtomicBool>,
    reports: Receiver<Report>,
    reporter: Reporter,
    status: Status,
    guard: Guard,
    meter: Meter,
    /// The last failure logged.
    said: String,
}

impl Server {
    fn run(&mut self, listen: SocketAddr) {
        let mut listener = None;
        let mut bind_at = Instant::now();
        while !self.stop.load(Relaxed) {
            self.take_reports();
            let now = Instant::now();
            if listener.is_none() && now >= bind_at {
                match bind(listen) {
                    Ok((new, address)) => {
                        self.said.clear();
                        say(&self.reporter, &format!("web: page on http://{address}/"));
                        listener = Some(new);
                    }
                    Err(e) => {
                        self.fail(format!("web: {listen}: {e}; trying again"));
                        bind_at = now + BIND_AGAIN;
                    }
                }
            }
            let wait = match listener.as_ref().map(TcpListener::accept) {
                Some(Ok((stream, _))) => {
                    // Whatever goes wrong here is the client's problem.
                    let _ = self.serve(stream);
                    PAUSE
                }
                Some(Err(e)) if !fleeting(&e) => {
                    self.fail(format!("web: {e}"));
                    POLL
                }
                _ => POLL,
            };
            thread::sleep(wait);
        }
    }

    fn fail(&mut self, text: String) {
        if self.said != text {
            say(&self.reporter, &text);
            self.said = text;
        }
    }

    fn take_reports(&mut self) {
        let now = Instant::now();
        for report in self.reports.try_iter().take(BATCH) {
            self.status.apply(now, report);
        }
        self.status.set_passes(now, self.reporter.passes());
    }

    fn serve(&mut self, mut stream: TcpStream) -> io::Result<()> {
        stream.set_nonblocking(false)?;
        stream.set_read_timeout(Some(POLL))?;
        stream.set_write_timeout(Some(POLL))?;
        let (local, peer) = (stream.local_addr()?, stream.peer_addr()?.ip());
        let received = self.receive(&mut stream)?;
        let now = Instant::now();
        let Server {
            guard,
            status,
            meter,
            reporter,
            ..
        } = self;
        let response = answer(guard, now, local, peer, &received, |since, out| {
            status.set_on_air(now, reporter.on_air());
            status.set_refused(reporter.refused());
            status.set_resting(reporter.resting());
            status.write_json(now, since, meter.read(now), reporter.dropped(), out);
        });
        self.send(&mut stream, &response)?;
        if http::parse(&received).is_err() {
            self.linger(&mut stream)?;
        }
        Ok(())
    }

    /// Up to the end of the head, or as much as it takes to refuse it.
    fn receive(&mut self, stream: &mut TcpStream) -> io::Result<Vec<u8>> {
        let until = Instant::now() + HEAD;
        let mut received = Vec::new();
        let mut buffer = [0; 1024];
        let mut old = 0;
        while http::incomplete(&received, old) {
            let n = self.wait(until, || stream.read(&mut buffer))?;
            old = received.len();
            received.extend_from_slice(buffer.get(..n).unwrap_or_default());
        }
        Ok(received)
    }

    fn send(&mut self, stream: &mut TcpStream, mut response: &[u8]) -> io::Result<()> {
        let until = Instant::now() + PATIENCE;
        while !response.is_empty() {
            let n = self.wait(until, || stream.write(response))?;
            response = response.get(n..).unwrap_or_default();
        }
        Ok(())
    }

    /// Closing with something unread resets the connection, and the client may
    /// lose the response over it.
    fn linger(&mut self, stream: &mut TcpStream) -> io::Result<()> {
        stream.shutdown(Shutdown::Write)?;
        let until = Instant::now() + LINGER;
        let mut buffer = [0; 4096];
        // Not without end: reading a flood would cost more than it is worth.
        for _ in 0..16 {
            self.wait(until, || stream.read(&mut buffer))?;
        }
        Ok(())
    }

    /// Repeats `io`, which waits for `POLL` at most, until it has moved
    /// something. A closed connection is an error.
    fn wait(
        &mut self,
        until: Instant,
        mut io: impl FnMut() -> io::Result<usize>,
    ) -> io::Result<usize> {
        loop {
            self.take_reports();
            // Checked each time, for a client that sends byte by byte.
            if self.stop.load(Relaxed) || Instant::now() >= until {
                return Err(ErrorKind::TimedOut.into());
            }
            match io() {
                Ok(0) => return Err(ErrorKind::UnexpectedEof.into()),
                Err(e) if fleeting(&e) => {}
                other => return other,
            }
        }
    }
}

fn bind(listen: SocketAddr) -> io::Result<(TcpListener, SocketAddr)> {
    let listener = TcpListener::bind(listen)?;
    listener.set_nonblocking(true)?;
    let address = listener.local_addr()?;
    Ok((listener, address))
}

/// Nothing to do yet, or one client gone.
fn fleeting(e: &io::Error) -> bool {
    matches!(
        e.kind(),
        ErrorKind::WouldBlock
            | ErrorKind::TimedOut
            | ErrorKind::Interrupted
            | ErrorKind::ConnectionAborted
    )
}

const HTML: &str = "text/html; charset=utf-8";
const SCRIPT: &str = "text/javascript; charset=utf-8";
const STYLE: &str = "text/css; charset=utf-8";
const JSON: &str = "application/json";
const PLAIN: &str = "text/plain; charset=utf-8";

/// On every response. Nobody may frame, embed, keep or guess at any of it.
const HEADERS: &str = "\
    Connection: close\r\n\
    Cache-Control: no-store\r\n\
    Content-Security-Policy: default-src 'none'; script-src 'self'; style-src 'self'; \
    connect-src 'self'; frame-ancestors 'none'; base-uri 'none'; form-action 'none'\r\n\
    Cross-Origin-Resource-Policy: same-origin\r\n\
    Referrer-Policy: no-referrer\r\n\
    X-Content-Type-Options: nosniff\r\n";

enum Content {
    Asset(&'static str, &'static [u8]),
    /// With log lines from this number on.
    Status(u64),
    Nothing,
}

/// The whole response to everything a client sent. `status` appends the JSON for
/// log lines from a number on.
pub fn answer(
    guard: &mut Guard,
    now: Instant,
    local: SocketAddr,
    peer: IpAddr,
    received: &[u8],
    status: impl FnOnce(u64, &mut String),
) -> Vec<u8> {
    let request = match http::parse(received) {
        Ok(request) => request,
        Err(bad) => return refusal(bad.code(), false),
    };
    let content = guard
        .admit(now, local, peer, &request)
        .map_err(Denied::code)
        .and_then(|()| route(&request));
    let head_only = request.head_only;
    match content {
        Ok(Content::Asset(kind, body)) => response(200, kind, body, head_only),
        Ok(Content::Status(since)) => {
            let mut json = String::new();
            status(since, &mut json);
            response(200, JSON, json.as_bytes(), head_only)
        }
        Ok(Content::Nothing) => response(204, PLAIN, b"", true),
        Err(code) => refusal(code, head_only),
    }
}

fn route(request: &http::Request) -> Result<Content, u16> {
    Ok(match request.path {
        "/" => Content::Asset(HTML, include_bytes!("../../web/index.html")),
        "/app.js" => Content::Asset(SCRIPT, include_bytes!("../../web/app.js")),
        "/style.css" => Content::Asset(STYLE, include_bytes!("../../web/style.css")),
        "/favicon.ico" => Content::Nothing,
        "/api/status" => Content::Status(since(request.query).ok_or(400u16)?),
        _ => return Err(404),
    })
}

fn since(query: Option<&str>) -> Option<u64> {
    let Some(query) = query else {
        return Some(0);
    };
    let number = query.strip_prefix("since=")?;
    // `parse` would take "+1".
    let digits = number.bytes().all(|b| b.is_ascii_digit());
    number.parse().ok().filter(|_| digits)
}

fn refusal(code: u16, head_only: bool) -> Vec<u8> {
    let text = format!("{code} {}\n{}", reason(code), advice(code));
    response(code, PLAIN, text.as_bytes(), head_only)
}

fn response(code: u16, kind: &str, body: &[u8], head_only: bool) -> Vec<u8> {
    let mut head = format!("HTTP/1.1 {code} {}\r\n{HEADERS}", reason(code));
    head += match code {
        401 => "WWW-Authenticate: Basic realm=\"m17\", charset=\"UTF-8\"\r\n",
        405 => "Allow: GET, HEAD\r\n",
        429 => "Retry-After: 1\r\n",
        _ => "",
    };
    // A 204 has neither.
    if code != 204 {
        let _ = write!(
            head,
            "Content-Type: {kind}\r\nContent-Length: {}\r\n",
            body.len()
        );
    }
    head += "\r\n";
    let mut out = head.into_bytes();
    if !head_only {
        out.extend_from_slice(body);
    }
    out
}

/// For somebody who sees this in a browser. The same to everybody: it must not help
/// with guessing.
fn advice(code: u16) -> &'static str {
    match code {
        401 => {
            "\n\
             This page needs a user name and a password.\n\n\
             User name: m17\n\
             Password:  in hotspot.toml, below [web], after \"password =\"\n\n\
             Reload this page to type them. After 5 wrong ones, wait a few seconds first.\n\n\
             If the browser never asks, the rules of this computer may forbid it, as this\n\
             page has no encryption. device/README.md has a way through ssh, without a\n\
             password: see \"Web page on the Pluto\".\n"
        }
        421 => {
            "\n\
             The hotspot does not know the name or address you typed. Use the one after\n\
             \"listen =\" in hotspot.toml, or add yours to \"hosts\" there, below [web].\n"
        }
        429 => {
            "\n\
             Too many wrong passwords came from this computer. Wait a few seconds, then\n\
             reload this page.\n\n\
             User name: m17\n\
             Password:  in hotspot.toml, below [web], after \"password =\"\n\n\
             If the browser never asks for them, device/README.md has a way through ssh,\n\
             without a password: see \"Web page on the Pluto\".\n"
        }
        _ => "",
    }
}

fn reason(code: u16) -> &'static str {
    match code {
        200 => "OK",
        204 => "No Content",
        400 => "Bad Request",
        401 => "Unauthorized",
        403 => "Forbidden",
        404 => "Not Found",
        405 => "Method Not Allowed",
        421 => "Misdirected Request",
        429 => "Too Many Requests",
        _ => "Request Header Fields Too Large",
    }
}
