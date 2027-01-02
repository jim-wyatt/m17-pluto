//! The web server, over real sockets, and its parts without them.

use hotspot::{
    config::Config,
    status::{Fixed, Report, Reporter, TxMode},
    web::{
        self, Web, answer,
        auth::{Bucket, Guard, base64},
        http::{self, Bad},
        load,
    },
};
use std::{
    io::{Read, Write},
    net::{SocketAddr, TcpListener, TcpStream},
    sync::{
        Mutex,
        atomic::{AtomicBool, Ordering::Relaxed},
        mpsc::Receiver,
    },
    thread::{scope, sleep},
    time::{Duration, Instant},
};

const PASSWORD: &str = "correct horse";
const SECOND: Duration = Duration::from_secs(1);

fn settings(listen: &str, more: &str) -> hotspot::config::Web {
    let text = format!("callsign = \"W1AW\"\n[web]\nlisten = \"{listen}\"\n{more}");
    Config::parse(&text).unwrap().web.unwrap()
}

struct Server {
    web: Option<Web>,
    address: SocketAddr,
    reporter: Reporter,
    /// Locked only to be shared between threads.
    said: Mutex<Receiver<Report>>,
}

/// The server says where it listens to a channel of its own, for the test.
fn start(settings: &hotspot::config::Web) -> (Web, Reporter, Receiver<Report>) {
    let (reporter, reports) = Reporter::channel();
    let (sayer, said) = Reporter::channel();
    (spawn(settings, reports, sayer), reporter, said)
}

fn spawn(settings: &hotspot::config::Web, reports: Receiver<Report>, reporter: Reporter) -> Web {
    let fixed = Fixed {
        version: "0",
        callsign: "W1AW".into(),
        frequency_hz: 441_150_000,
        reflector: None,
        tx: TxMode::Off,
    };
    web::spawn(settings, fixed, reports, reporter)
}

fn next_line(said: &Receiver<Report>, patience: Duration) -> Option<String> {
    match said.recv_timeout(patience) {
        Ok(Report::Log(text)) => Some(text),
        _ => None,
    }
}

impl Server {
    fn new(more: &str) -> Self {
        let (web, reporter, said) = start(&settings("127.0.0.1:0", more));
        let line = next_line(&said, 10 * SECOND).unwrap();
        let address = line.strip_prefix("web: page on http://").unwrap();
        Server {
            web: Some(web),
            address: address.trim_end_matches('/').parse().unwrap(),
            reporter,
            said: said.into(),
        }
    }

    fn connect(&self) -> TcpStream {
        let stream = TcpStream::connect(self.address).unwrap();
        stream.set_read_timeout(Some(20 * SECOND)).unwrap();
        stream
    }

    fn raw(&self, request: &[u8]) -> Response {
        let mut stream = self.connect();
        stream.write_all(request).unwrap();
        Response::read(stream)
    }

    /// `more` holds whole header lines.
    fn get(&self, target: &str, more: &str) -> Response {
        self.raw(&get(target, &self.address.to_string(), more))
    }
}

fn get(target: &str, host: &str, more: &str) -> Vec<u8> {
    format!("GET {target} HTTP/1.1\r\nHost: {host}\r\n{more}\r\n").into_bytes()
}

fn login(password: &str) -> String {
    let given = base64(format!("m17:{password}").as_bytes());
    format!("Authorization: Basic {given}\r\n")
}

#[derive(Debug)]
struct Response {
    code: u16,
    head: String,
    body: Vec<u8>,
}

impl Response {
    fn read(mut stream: TcpStream) -> Self {
        let mut bytes = Vec::new();
        stream.read_to_end(&mut bytes).unwrap();
        Self::new(&bytes)
    }

    fn new(bytes: &[u8]) -> Self {
        let end = bytes.windows(4).position(|w| w == b"\r\n\r\n").unwrap();
        let head = String::from_utf8(bytes[..end].to_vec()).unwrap();
        Response {
            code: head.split(' ').nth(1).unwrap().parse().unwrap(),
            head,
            body: bytes[end + 4..].to_vec(),
        }
    }

    fn header(&self, name: &str) -> Option<&str> {
        let mut lines = self.head.split("\r\n").filter_map(|l| l.split_once(": "));
        lines.find(|(n, _)| *n == name).map(|(_, value)| value)
    }
}

#[test]
fn serves_the_page() {
    let server = Server::new("");
    for (target, kind, body) in [
        (
            "/",
            "text/html; charset=utf-8",
            &include_bytes!("../web/index.html")[..],
        ),
        (
            "/app.js",
            "text/javascript; charset=utf-8",
            include_bytes!("../web/app.js"),
        ),
        (
            "/style.css",
            "text/css; charset=utf-8",
            include_bytes!("../web/style.css"),
        ),
    ] {
        let response = server.get(target, "");
        assert_eq!(response.code, 200, "{target}");
        assert_eq!(response.header("Content-Type"), Some(kind));
        assert_eq!(response.body, body);
        let head = server
            .raw(format!("HEAD {target} HTTP/1.1\r\nHost: {}\r\n\r\n", server.address).as_bytes());
        assert_eq!(head.head, response.head);
        assert!(head.body.is_empty());
    }
    let status = server.get("/api/status?since=7", "Sec-Fetch-Site: same-origin\r\n");
    assert_eq!(status.code, 200);
    assert_eq!(status.header("Content-Type"), Some("application/json"));
    assert!(status.body.starts_with(b"{") && status.body.ends_with(b"}"));
    let icon = server.get("/favicon.ico", "");
    assert_eq!((icon.code, icon.header("Content-Length")), (204, None));
    assert!(icon.body.is_empty());
}

#[test]
fn refuses_over_sockets() {
    let server = Server::new("");
    let host = server.address;
    let all = [
        server.get("/", ""),
        server.get("/nothing", ""),
        server.raw(format!("POST / HTTP/1.1\r\nHost: {host}\r\n\r\n").as_bytes()),
        server.raw(
            format!("POST / HTTP/1.1\r\nHost: {host}\r\nContent-Length: 5\r\n\r\nhello").as_bytes(),
        ),
        server.get("/", "Content-Length: 5\r\n"),
        server.get("/", &format!("X: {}\r\n", "x".repeat(4096))),
        server.raw(&get("/", "evil.example:80", "")),
        server.get("/api/status", "Sec-Fetch-Site: cross-site\r\n"),
        // The start of TLS is answered at once.
        server.raw(b"\x16\x03\x01\x02\x00\x01"),
    ];
    let codes: Vec<u16> = all.iter().map(|r| r.code).collect();
    assert_eq!(codes, [200, 404, 405, 405, 400, 431, 421, 403, 400]);
    assert_eq!(all[2].header("Allow"), Some("GET, HEAD"));
    for response in &all {
        assert_eq!(
            response.header("Content-Security-Policy"),
            Some(
                "default-src 'none'; script-src 'self'; style-src 'self'; connect-src 'self'; \
                 frame-ancestors 'none'; base-uri 'none'; form-action 'none'"
            )
        );
        for (name, value) in [
            ("Connection", "close"),
            ("Cache-Control", "no-store"),
            ("Cross-Origin-Resource-Policy", "same-origin"),
            ("Referrer-Policy", "no-referrer"),
            ("X-Content-Type-Options", "nosniff"),
        ] {
            assert_eq!(response.header(name), Some(value));
        }
        assert!(!response.head.contains("Access-Control"));
        let length = response.body.len().to_string();
        assert_eq!(response.header("Content-Length"), Some(&*length));
    }
}

#[test]
fn asks_for_the_password() {
    let server = Server::new(&format!("password = \"{PASSWORD}\""));
    for target in ["/", "/app.js", "/favicon.ico", "/api/status", "/nothing"] {
        let response = server.get(target, "");
        assert_eq!(response.code, 401, "{target}");
        let challenge = response.header("WWW-Authenticate");
        assert_eq!(challenge, Some("Basic realm=\"m17\", charset=\"UTF-8\""));
    }
    assert_eq!(server.get("/", &login(PASSWORD)).code, 200);
    // Says what to do, and the same to somebody who guesses.
    let wrong = login("correct horsf");
    let (nothing, guess) = (server.get("/", ""), server.get("/", &wrong));
    assert_eq!((nothing.code, guess.code), (401, 401));
    assert_eq!(nothing.body, guess.body);
    let text = String::from_utf8(nothing.body).unwrap();
    for words in ["User name: m17", "hotspot.toml", "Reload"] {
        assert!(text.contains(words), "{text}");
    }
    // That was the first guess. One may come back meanwhile, or several on a busy
    // machine.
    let refused = (1..40).find(|_| server.get("/", &wrong).code == 429);
    assert!(refused.is_some_and(|n| n >= 5), "{refused:?}");
    sleep(SECOND + SECOND / 5);
    assert_eq!(server.get("/", &login(PASSWORD)).code, 200);
}

#[test]
fn drops_a_stalled_client() {
    let server = Server::new("");
    for (sent, limit) in [(&b""[..], 1100), (b"G", 1100)] {
        let mut stalled = server.connect();
        stalled.write_all(sent).unwrap();
        // Let it be accepted first.
        sleep(SECOND / 5);
        let next = server.connect();
        (&next)
            .write_all(&get("/", &server.address.to_string(), ""))
            .unwrap();
        let start = Instant::now();
        let mut nothing = Vec::new();
        stalled.read_to_end(&mut nothing).unwrap();
        assert!(nothing.is_empty());
        let slack = 1000;
        let took = start.elapsed();
        assert!(took < Duration::from_millis(limit + slack), "{took:?}");
        assert_eq!(Response::read(next).code, 200);
    }
}

#[test]
fn time_is_up_for_a_dribbling_client() {
    let server = Server::new("");
    let mut stream = server.connect();
    let start = Instant::now();
    while stream.write_all(b"G").is_ok() {
        sleep(Duration::from_millis(20));
        assert!(start.elapsed() < 5 * SECOND, "still there");
    }
    assert!(start.elapsed() > SECOND / 3);
}

/// Reports are taken in whether there are clients or not, and never wait.
#[test]
fn clients_do_not_delay_the_reports() {
    let server = Server::new("");
    let done = AtomicBool::new(false);
    let send = |seconds: u32| {
        let mut longest = Duration::ZERO;
        // 500 a second: 10 times the usual, and more than the queue holds.
        for _ in 0..seconds * 50 {
            let start = Instant::now();
            for _ in 0..10 {
                server.reporter.report(Report::Overrun);
            }
            longest = longest.max(start.elapsed());
            sleep(Duration::from_millis(20));
        }
        assert!(longest < Duration::from_millis(100), "{longest:?}");
        assert_eq!(server.reporter.dropped(), 0);
    };
    // Nobody there.
    send(3);
    scope(|s| {
        // Slow ones only, so that one is always being waited for.
        for _ in 0..3 {
            s.spawn(|| {
                while !done.load(Relaxed) {
                    let mut stream = server.connect();
                    let _ = stream.write_all(b"GET");
                    let _ = stream.read(&mut [0]);
                }
            });
        }
        send(4);
        done.store(true, Relaxed);
    });
    done.store(false, Relaxed);
    scope(|s| {
        for _ in 0..4 {
            s.spawn(|| {
                while !done.load(Relaxed) {
                    assert_eq!(server.get("/api/status", "").code, 200);
                }
            });
        }
        send(4);
        done.store(true, Relaxed);
    });
}

#[test]
fn shows_the_transmitter_even_if_its_report_was_lost() {
    // Not 127.0.0.1, where another test's server could take the port once it is free again.
    let free = TcpListener::bind("127.0.0.2:0").unwrap();
    let address = free.local_addr().unwrap();
    drop(free);
    // One reporter for everything, as in the program.
    let (reporter, reports) = Reporter::channel();
    let settings = settings(&address.to_string(), "");
    let _web = spawn(&settings, reports, reporter.clone());
    let status = || {
        let mut stream = loop {
            match TcpStream::connect(address) {
                Ok(stream) => break stream,
                Err(_) => sleep(Duration::from_millis(10)),
            }
        };
        let request = get("/api/status", &address.to_string(), "");
        stream.write_all(&request).unwrap();
        String::from_utf8(Response::read(stream).body).unwrap()
    };
    let tx = |on| Report::Tx {
        on,
        who: "W1AW".into(),
    };
    for on in [true, false] {
        // Until it is this report that finds the queue full.
        loop {
            for _ in 0..2000 {
                reporter.report(Report::Overrun);
            }
            let before = reporter.dropped();
            reporter.report(tx(on));
            if reporter.dropped() > before {
                break;
            }
            reporter.report(tx(!on));
        }
        let status = status();
        assert!(status.contains(&format!(r#""on_air":{on}"#)), "{status}");
    }
}

#[test]
fn at_most_twenty_requests_a_second() {
    let server = Server::new("");
    let start = Instant::now();
    for _ in 0..20 {
        assert_eq!(server.get("/", "").code, 200);
    }
    // A pause follows each but the last.
    assert!(start.elapsed() >= Duration::from_millis(19 * 50));
}

#[test]
fn waits_for_its_address() {
    let taken = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = taken.local_addr().unwrap();
    let (web, _reporter, said) = start(&settings(&address.to_string(), ""));
    let line = next_line(&said, 10 * SECOND).unwrap();
    assert!(line.starts_with(&format!("web: {address}: ")), "{line}");
    // The second attempt fails as well, and says nothing.
    assert_eq!(next_line(&said, 6 * SECOND), None);
    drop(taken);
    let line = next_line(&said, 10 * SECOND);
    assert_eq!(line, Some(format!("web: page on http://{address}/")));
    drop(web);
}

#[test]
fn stops_quickly() {
    let mut server = Server::new("");
    let mut stalled = server.connect();
    stalled.write_all(b"GET / ").unwrap();
    sleep(SECOND / 5);
    let start = Instant::now();
    drop(server.web.take());
    assert!(start.elapsed() < 2 * SECOND);
    assert!(TcpStream::connect(server.address).is_err());
    // It had nothing else to say, such as what the client sent.
    assert!(server.said.lock().unwrap().try_recv().is_err());
}

#[test]
fn reads_requests() {
    let request = http::parse(
        b"HEAD /a?since=1?2 HTTP/1.0\r\nHOST:h:1\r\nAccept: \xE9\r\n\
          sec-fetch-site: \t none \r\nContent-Length: 0\r\n\r\n",
    )
    .unwrap();
    assert!(request.head_only);
    assert_eq!((request.path, request.query), ("/a", Some("since=1?2")));
    assert_eq!((request.host, request.fetch_site), ("h:1", Some("none")));

    let long = |n: usize| {
        let mut head = b"GET / HTTP/1.1\r\nHost: h\r\nX: ".to_vec();
        head.resize(n - 4, b'x');
        head.extend(b"\r\n\r\n");
        head
    };
    assert!(http::parse(&long(4096)).is_ok());
    assert_eq!(http::parse(&long(4097)), Err(Bad::TooLong));
    assert_eq!(http::parse(&[b'G'; 4096]), Err(Bad::TooLong));

    for (bad, why) in [
        ("", Bad::Syntax),
        ("\r\n\r\n", Bad::Syntax),
        ("GET / HTTP/1.1\r\nHost: h\r\n", Bad::Syntax),
        ("GET / HTTP/1.1\r\n\r\n", Bad::Syntax),
        ("GET / HTTP/2.0\r\nHost: h\r\n\r\n", Bad::Syntax),
        ("GET  / HTTP/1.1\r\nHost: h\r\n\r\n", Bad::Syntax),
        ("GET http://h/ HTTP/1.1\r\nHost: h\r\n\r\n", Bad::Syntax),
        ("GET /\0 HTTP/1.1\r\nHost: h\r\n\r\n", Bad::Syntax),
        ("GET / HTTP/1.1\r\nHost: h\r\nHost: h\r\n\r\n", Bad::Syntax),
        ("GET / HTTP/1.1\r\nHost : h\r\n\r\n", Bad::Syntax),
        ("GET / HTTP/1.1\r\nHost: h\r\n folded\r\n\r\n", Bad::Syntax),
        ("GET / HTTP/1.1\nHost: h\r\n\r\n", Bad::Syntax),
        ("GET / HTTP/1.1\r\nHost: h\nX: y\r\n\r\n", Bad::Syntax),
        ("GET / HTTP/1.1\r\nHost: h\rX: y\r\n\r\n", Bad::Syntax),
        ("GET / HTTP/1.1\r\nHost: h\r\r\n\r\n", Bad::Syntax),
        ("DELETE / HTTP/1.1\r\nHost: h\r\n\r\n", Bad::Method),
        ("GET / HTTP/1.1\r\nHost: h\r\n\r\nx", Bad::Body),
        (
            "GET / HTTP/1.1\r\nHost: h\r\nTransfer-Encoding: chunked\r\n\r\n",
            Bad::Body,
        ),
        (
            "GET / HTTP/1.1\r\nHost: h\r\nContent-Length: +0\r\n\r\n",
            Bad::Body,
        ),
    ] {
        assert_eq!(http::parse(bad.as_bytes()), Err(why), "{bad:?}");
    }
}

/// The answer to a request that came in on `local`.
fn ask(guard: &mut Guard, now: Instant, local: &str, request: &[u8]) -> Response {
    ask_from(guard, now, local, "192.168.2.10", request)
}

fn ask_from(guard: &mut Guard, now: Instant, local: &str, peer: &str, request: &[u8]) -> Response {
    let status = |since: u64, out: &mut String| *out += &since.to_string();
    let local = local.parse().unwrap();
    let peer = peer.parse().unwrap();
    Response::new(&answer(guard, now, local, peer, request, status))
}

#[test]
fn only_known_names() {
    let now = Instant::now();
    let word =
        format!("password = \"{PASSWORD}\"\nhosts = [\"Pluto.lan\", \"fd00::5\", \"a.b:9000\"]");
    let check = |listen: &str, more: &str, local: &str, good: &[&str], bad: &[&str]| {
        let mut guard = Guard::new(&settings(listen, more), now);
        for (hosts, code) in [(good, 200), (bad, 421)] {
            for host in hosts {
                let request = get("/", host, &login(PASSWORD));
                let got = ask(&mut guard, now, local, &request).code;
                assert_eq!(got, code, "{host} on {listen}");
            }
        }
    };
    check(
        "127.0.0.1:8017",
        "",
        "127.0.0.1:8017",
        &["127.0.0.1:8017", "LocalHost:8017", "[::1]:8017"],
        &[
            "127.0.0.1",
            "127.0.0.1:80",
            "127.0.0.2:8017",
            "0.0.0.0:8017",
            "localhost.:8017",
            "localhost.evil.example:8017",
            "evil.example:8017",
            "127.0.0.1:8017:8017",
            "127.0.0.1:",
            "::1:8017",
            "a@127.0.0.1:8017",
            "",
        ],
    );
    check(
        "192.168.2.1:8017",
        &word,
        "192.168.2.1:8017",
        &[
            "192.168.2.1:8017",
            "pluto.LAN:8017",
            "[fd00::5]:8017",
            "a.b:9000",
        ],
        &["localhost:8017", "127.0.0.1:8017", "a.b:8017", "pluto.lan"],
    );
    // Any address: only the one that the client used.
    check(
        "[::]:80",
        &word,
        "[::ffff:192.168.2.1]:80",
        &["192.168.2.1", "192.168.2.1:80", "pluto.lan"],
        &["10.0.0.1", "[::]", "0.0.0.0", "localhost", "evil.example"],
    );
}

#[test]
fn other_sites_get_no_status() {
    let now = Instant::now();
    let local = "127.0.0.1:8017";
    let mut guard = Guard::new(&settings(local, ""), now);
    for (header, code) in [
        ("Sec-Fetch-Site: none", 200),
        ("Sec-Fetch-Site: same-site", 403),
        ("Sec-Fetch-Site: cross-site", 403),
        ("Origin: http://127.0.0.1:8017", 200),
        ("Origin: http://127.0.0.1:8018", 403),
        ("Origin: https://127.0.0.1:8017", 403),
        ("Origin: null", 403),
    ] {
        let request = get("/api/status", local, &format!("{header}\r\n"));
        assert_eq!(ask(&mut guard, now, local, &request).code, code, "{header}");
    }
}

#[test]
fn log_lines_from_a_number_on() {
    let now = Instant::now();
    let local = "127.0.0.1:8017";
    let mut guard = Guard::new(&settings(local, ""), now);
    let mut ask = |target: &str| ask(&mut guard, now, local, &get(target, local, ""));
    assert_eq!(ask("/api/status").body, b"0");
    assert_eq!(ask("/api/status?since=57").body, b"57");
    for bad in ["", "since=", "since=+1", "since=-1", "since=1&x", "a=1"] {
        assert_eq!(ask(&format!("/api/status?{bad}")).code, 400, "{bad}");
    }
    let over = "/api/status?since=18446744073709551616";
    assert_eq!(ask(over).code, 400);
}

#[test]
fn passwords() {
    for (text, encoded) in [
        ("", ""),
        ("f", "Zg=="),
        ("fo", "Zm8="),
        ("foo", "Zm9v"),
        ("foobar", "Zm9vYmFy"),
        ("\u{fb}\u{ff}", "w7vDvw=="),
    ] {
        assert_eq!(base64(text.as_bytes()), encoded);
    }

    let now = Instant::now();
    let local = "192.168.2.1:8017";
    let mut settings = settings(local, &format!("password = \"{PASSWORD}\""));
    let mut guard = Guard::new(&settings, now);
    let mut code = |now, header: &str| ask(&mut guard, now, local, &get("/", local, header)).code;
    // Asking without a password is not a guess.
    for _ in 0..20 {
        assert_eq!(code(now, ""), 401);
    }
    let right = login(PASSWORD);
    let given = right.split(' ').next_back().unwrap();
    assert_eq!(code(now, &right), 200);
    assert_eq!(code(now, &format!("Authorization: bAsIc  {given}")), 200);
    for wrong in [
        "Authorization:\r\n",
        &format!("Authorization: Bearer {given}"),
        &format!("Authorization: {given}"),
        &login(""),
        &login(&PASSWORD[1..]),
    ] {
        assert_eq!(code(now, wrong), 401, "{wrong}");
    }
    // Not even the right one now, or it would show.
    assert_eq!(code(now, &right), 429);
    assert_eq!(code(now + SECOND, &login("x")), 401);
    assert_eq!(code(now + SECOND, &right), 429);
    assert_eq!(code(now + 2 * SECOND, &right), 200);

    // The configuration check refuses this one. Should it slip through, nobody
    // gets in.
    settings.password = Default::default();
    let mut guard = Guard::new(&settings, now);
    for header in [String::new(), login("")] {
        let request = get("/", local, &header);
        assert_eq!(ask(&mut guard, now, local, &request).code, 401);
    }
}

#[test]
fn too_many_guesses_say_what_to_do() {
    let now = Instant::now();
    let local = "192.168.2.1:8017";
    let mut guard = Guard::new(&settings(local, &format!("password = \"{PASSWORD}\"")), now);
    let request = get("/", local, &login(&PASSWORD[1..]));
    let mut answers: Vec<Response> = (0..6)
        .map(|_| ask(&mut guard, now, local, &request))
        .collect();
    let last = answers.pop().unwrap();
    assert!(answers.iter().all(|r| r.code == 401));
    assert_eq!(last.code, 429);
    let text = String::from_utf8(last.body).unwrap();
    for words in [
        "User name: m17",
        "hotspot.toml",
        "Wait a few seconds",
        "ssh",
    ] {
        assert!(text.contains(words), "{text}");
    }
}

/// Whoever guesses keeps out themself, and not somebody with the password.
#[test]
fn guessing_locks_out_only_the_one_who_guesses() {
    let local = "192.168.2.1:8017";
    let settings = settings(local, &format!("password = \"{PASSWORD}\""));
    let start = Instant::now();
    let mut guard = Guard::new(&settings, start);
    let request = |password| get("/", local, &login(password));
    let mut code =
        |now, peer: &str, password| ask_from(&mut guard, now, local, peer, &request(password)).code;
    for n in 0..100 {
        let now = start + n * SECOND;
        for i in 0..10 {
            // One with a whole IPv6 network has one bucket, too.
            code(now, "192.168.2.99", "wrong");
            code(now, &format!("2001:db8::{i}"), "wrong");
        }
        assert_eq!(code(now, "192.168.2.99", PASSWORD), 429);
        assert_eq!(code(now, "2001:db8::ffff", PASSWORD), 429);
        assert_eq!(code(now, "192.168.2.10", PASSWORD), 200);
    }
    // Any number of addresses: 16 have their own bucket and the rest share one.
    let now = start + 1000 * SECOND;
    let guesses = |n: u32| format!("10.0.{}.{}", n / 256, n % 256);
    let tried = (0..5000)
        .filter(|n| code(now, &guesses(*n), "wrong") == 401)
        .count();
    assert!(tried <= 16 + 5, "{tried}");
}

#[test]
fn bucket_refills_to_five() {
    let now = Instant::now();
    let mut bucket = Bucket::new(now);
    for later in [now, now + 100 * SECOND] {
        for _ in 0..5 {
            assert!(!bucket.is_empty(later));
            bucket.take(later);
        }
        assert!(bucket.is_empty(later + SECOND * 9 / 10));
        assert!(!bucket.is_empty(later + SECOND));
    }
}

#[test]
fn load_from_proc() {
    let own = |user, system| {
        format!("12 (a) b (c) R 1 2 3 4 5 6 7 8 9 10 {user} {system} 0 0 20 0 2 0 99")
    };
    let before = load::ticks("cpu  10 0 10 70 10 0 0 0 5 0\ncpu0 1", &own(8, 2)).unwrap();
    assert_eq!((before.total, before.idle, before.own), (100, 80, 10));
    let now = load::ticks("cpu  60 0 20 100 20 0 0 0 5 0\n", &own(38, 12)).unwrap();
    assert_eq!(load::percent(before, now), Some((40.0, 60.0)));
    // The kernel's figure for everything is the coarser one.
    let rough = load::Ticks {
        idle: now.idle + 30,
        ..now
    };
    assert_eq!(load::percent(before, rough), Some((40.0, 40.0)));
    assert_eq!(load::percent(now, before), None);
    assert_eq!(load::percent(now, now), None);
    for (system, own) in [
        ("", own(1, 1)),
        ("cpu 1 2 3", own(1, 1)),
        ("cpu 1 2 3 4 5 6 7 x", own(1, 1)),
        ("cpu 1 2 3 4 5 6 7 8", "1 (a) R 1".into()),
    ] {
        assert_eq!(load::ticks(system, &own), None);
    }
    assert_eq!(load::load1("0.94 0.5 0.1 1/80 300\n"), Some(0.94));
    assert_eq!(load::load1("nan"), None);
    let memory = "MemTotal: 9 kB\nMemAvailable:   400000 kB\n";
    assert_eq!(load::mem_free_kb(memory), Some(400_000));
    assert_eq!(load::mem_free_kb(""), None);

    let mut meter = load::Meter::default();
    let start = Instant::now();
    let first = meter.read(start).clone();
    assert!(first.cpu_percent.is_none() && first.mem_free_kb.is_some());
    // The kernel's ticks have to move on.
    sleep(SECOND / 5);
    assert!(meter.read(start + SECOND / 2).cpu_percent.is_none());
    let second = meter.read(start + SECOND);
    let share = 0.0..=100.0;
    assert!(second.cpu_percent.is_some_and(|p| share.contains(&p)));
    assert!(second.system_percent.is_some_and(|p| share.contains(&p)));
    // Nobody looked for a while.
    assert!(meter.read(start + 60 * SECOND).cpu_percent.is_none());
}

const APP: &str = include_str!("../web/app.js");
const PAGE: &str = include_str!("../web/index.html");

/// The anchors that GitHub makes for the headings of a Markdown file.
fn anchors(text: &str) -> Vec<String> {
    let headings = text.lines().filter(|line| line.starts_with('#'));
    let anchor = |line: &str| {
        let title = line.trim_start_matches('#').trim().to_lowercase();
        let kept = title
            .chars()
            .filter(|c| c.is_alphanumeric() || " -_".contains(*c));
        kept.collect::<String>().replace(' ', "-")
    };
    headings.map(anchor).collect()
}

#[test]
fn every_warning_says_what_to_try() {
    let guide = anchors(include_str!("../../../docs/troubleshooting.md"));
    let table = APP.split_once("const TRY = {\n").unwrap().1;
    let table = table.split_once("\n};").unwrap().0;
    let mut states = Vec::new();
    for line in table.lines() {
        let (name, rest) = line.trim().split_once(": ['").unwrap();
        let anchor = rest.split_once('\'').unwrap().0;
        assert!(guide.iter().any(|a| a == anchor), "{name}: #{anchor}");
        states.push(name);
    }
    for state in [
        "radio",
        "unanswered",
        "lost",
        "rejected",
        "refused",
        "guard",
        "resting",
        "contact",
        "stalled",
        "password",
        "answer",
        "tries",
    ] {
        assert!(states.contains(&state), "no advice for {state}");
        // The states of the link are looked up by their names in the JSON.
        let used = [format!("tip('{state}')"), format!("hint = '{state}'")]
            .iter()
            .any(|use_| APP.contains(use_))
            || APP.contains("tip(l.state)") && APP.contains(&format!("\n  {state}: '"));
        assert!(used, "advice for {state} is not shown");
    }
    assert!(APP.contains("'README.md#transmitting'"));
    assert!(anchors(include_str!("../../../README.md")).contains(&"transmitting".into()));
}

#[test]
fn explains_its_words() {
    let run = include_str!("../src/run.rs");
    // Where each word is used: by the page, or in what the hotspot reports.
    let used = [
        ("Reflector", PAGE, "<h2>Reflector</h2>"),
        ("Module", APP, "', module '"),
        ("Listen only", APP, "', listen only'"),
        ("m17-tunnel", APP, "m17-tunnel runs"),
        ("Relayed", run, "\", not relayed"),
        ("Echo", run, "\", no echo"),
        ("@ALL", include_str!("data/status.json"), "\"@ALL\""),
        ("CAN", APP, "'CAN ' + x.can"),
        ("Packet", APP, "'Packet'"),
        ("Frame", APP, "'frame'"),
        ("Carrier offset", APP, "'Carrier offset'"),
        ("Deviation", APP, "'Deviation'"),
        ("Overrun", APP, "'receive overrun'"),
        ("Dropped", APP, "`Dropped: "),
        ("Resting", APP, "'Transmitter resting'"),
        (
            "Transmit watchdog",
            include_str!("../src/transmitter.rs"),
            "the transmit watchdog",
        ),
        ("Transmit guard", APP, "transmit guard: "),
        ("Reports missed", APP, "reports missed"),
        ("Load average", APP, "load average"),
    ];
    let explained: Vec<&str> = PAGE
        .split("<dt>")
        .skip(1)
        .map(|rest| rest.split_once("</dt><dd>").unwrap().0)
        .collect();
    for term in &explained {
        assert!(
            used.iter().any(|(t, ..)| t == term),
            "where is {term} used?"
        );
    }
    for (term, text, snippet) in used {
        assert!(explained.contains(&term), "{term} is not explained");
        assert!(text.contains(snippet), "{term} is not used");
    }
    // Closed until asked for.
    assert!(!PAGE.contains("<details open"));
}

/// The page marks lines of the log by how they start, so that has to stay so.
#[test]
fn marked_log_lines_are_still_written() {
    let run = include_str!("../src/run.rs");
    let transmitter = include_str!("../src/transmitter.rs");
    let web = include_str!("../src/web/mod.rs");
    let main = include_str!("../src/main.rs");
    let air = include_str!("../src/air.rs");
    for (source, written, mark) in [
        (run, "\"radio: {error}; trying again\"", "'radio: '"),
        (run, "no answer from {target}", "'reflector: no answer'"),
        (run, "link lost (", "'reflector: link lost'"),
        (run, "refused the link: ", "' refused the link: '"),
        (web, "\"web: no page: {e}\"", "'web: '"),
        (run, "\"guard: {said}{end}\"", "'guard: '"),
        (run, "\"hotspot: {why}", "'hotspot: '"),
        (run, "\"recording: finished, no M17", "'recording: '"),
        // What follows "TX: " in a fault.
        (transmitter, "\"TX: transmitting is refused", "/^TX: ([a-z]"),
        (transmitter, "\"TX: stopped: {e}\"", "/^TX: ([a-z]"),
        (transmitter, "\"TX: crashed", "/^TX: ([a-z]"),
        (
            include_str!("../src/pluto_sink.rs"),
            "\"samples came too late",
            "/^TX: ([a-z]",
        ),
        (
            include_str!("../../m17-radio/src/pluto.rs"),
            "\"TX gain\"",
            "TX (gain|LO (is|powerdown)) ",
        ),
    ] {
        assert!(source.contains(written), "{written}");
        assert!(APP.contains(mark), "{mark}");
    }
    // Good news, which would look like a fault if its text changed.
    let good = [
        (run, "\"radio: ready, ", "radio: ready"),
        (include_str!("../src/config.rs"), "\"try `", "radio: try "),
        (
            include_str!("../src/source/board.rs"),
            "\"radio: the hotspot may not",
            "radio: the hotspot may not",
        ),
        (web, "\"web: page on ", "web: page on"),
        (run, "\"all is well again\"", "guard: all is well"),
        (main, "\"recording: playing ", "recording: playing"),
        (air, "\"TX: end, ", "TX: end, "),
        (air, "\"TX: rested", "TX: rested"),
        (air, "\"TX: on the air for", "TX: on the air for"),
        (main, "\"TX: the radio transmits", "TX: the radio transmits"),
        (main, "\"TX: writing to", "TX: writing to"),
        (
            transmitter,
            "\"TX: the transmit watchdog works",
            "TX: the transmit watchdog works",
        ),
        (run, "\"TX: the packet from", "TX: the packet from"),
    ];
    let list = APP.split_once("const NO_FAULTS = [").unwrap().1;
    let list = list.split_once("];").unwrap().0;
    // Every other part between the quotes is an entry.
    let entries: Vec<&str> = list.split('\'').skip(1).step_by(2).collect();
    assert_eq!(entries.len(), good.len());
    for (source, written, mark) in good {
        assert!(source.contains(written), "{written}");
        assert!(entries.contains(&mark), "{mark}");
    }
    for (source, written, mark) in [
        (run, "\"radio: {radio}, listening on ", "', listening on '"),
        (run, "\"recording: finished\"", "'recording: finished'"),
        // Without this the page would not know the first moments.
        (
            include_str!("../src/status.rs"),
            "\"not connected yet\"",
            "'not connected yet'",
        ),
    ] {
        assert!(source.contains(written), "{written}");
        assert!(APP.contains(mark), "{mark}");
    }
}

/// The files are in the program, and so in the flash of a Pluto, which is small.
#[test]
fn the_page_stays_small() {
    let size = APP.len() + PAGE.len() + include_str!("../web/style.css").len();
    assert!(
        size <= 34_000,
        "the page has {size} bytes, more than the 34000 that the Pluto's flash is to spare for it"
    );
}

#[test]
fn only_get_and_head() {
    let now = Instant::now();
    let local = "127.0.0.1:8017";
    let mut guard = Guard::new(&settings(local, ""), now);
    for method in [
        "POST", "PUT", "PATCH", "DELETE", "OPTIONS", "TRACE", "CONNECT", "get",
    ] {
        for target in ["/", "/app.js", "/api/status", "/nothing"] {
            let request = format!("{method} {target} HTTP/1.1\r\nHost: {local}\r\n\r\n");
            let response = ask(&mut guard, now, local, request.as_bytes());
            assert_eq!(response.code, 405, "{method} {target}");
            assert_eq!(response.header("Allow"), Some("GET, HEAD"));
        }
    }
}
