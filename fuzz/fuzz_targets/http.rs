//! Fuzzes the web server: request parser, authentication and routing. And what comes on the
//! serial port of a board's transmit guard, which has nothing else to do with it.
#![no_main]

use arbitrary::Arbitrary;
use hotspot::{
    config::Config,
    status::{Fixed, Load, Status, TxMode},
    txguard::{Lines, Supply, TxGuard, Why},
    web::{answer, auth::Guard, http},
};
use libfuzzer_sys::fuzz_target;
use std::{
    net::SocketAddr,
    time::{Duration, Instant},
};

/// "m17:correct horse"
const RIGHT: &str = "bTE3OmNvcnJlY3QgaG9yc2U=";

#[derive(Arbitrary, Debug)]
enum Op {
    Raw(Vec<u8>),
    /// Mostly right, to get past the parser.
    Request {
        method: u8,
        target: u8,
        since: u64,
        host: u8,
        headers: Vec<(u8, u8)>,
        /// Bytes to change, and where to end.
        damage: Vec<(u16, u8)>,
        keep: Option<u16>,
    },
    Wait(u16),
    /// Wrong passwords.
    Guess(u8),
    /// From the serial port. Mostly with the right beginning and sum, to get past those, and
    /// sometimes with all that has to be there.
    Port(Vec<u8>, u8),
}

#[derive(Arbitrary, Debug)]
struct Input {
    listen: u8,
    password: bool,
    ops: Vec<Op>,
}

fn pick<'a>(from: &[&'a str], n: u8) -> &'a str {
    from[usize::from(n) % from.len()]
}

fn request(method: u8, target: u8, since: u64, host: u8, headers: &[(u8, u8)]) -> String {
    let method = pick(&["GET", "HEAD", "POST", "OPTIONS", "get"], method);
    let target = match target % 8 {
        0 => format!("/api/status?since={since}"),
        n => pick(
            &[
                "/",
                "/app.js",
                "/style.css",
                "/favicon.ico",
                "/api/status",
                "/api/status?since=-1",
                "/api/",
            ],
            n - 1,
        )
        .into(),
    };
    let host = pick(
        &[
            "127.0.0.1:8017",
            "192.168.2.1:8017",
            "LOCALHOST:8017",
            "[::1]:8017",
            "pluto.lan:8017",
            "evil.example:8017",
            "127.0.0.1",
        ],
        host,
    );
    let mut text = format!("{method} {target} HTTP/1.1\r\nHost: {host}\r\n");
    for &(name, value) in headers {
        let (name, values): (_, &[&str]) = match name % 7 {
            0 => (
                "Authorization",
                &[
                    "Basic bTE3OmNvcnJlY3QgaG9yc2U=",
                    "basic  bTE3OmNvcnJlY3QgaG9yc2U=",
                    "Basic bTE3Og==",
                    "Bearer x",
                    "",
                ],
            ),
            1 => (
                "Sec-Fetch-Site",
                &["same-origin", "none", "cross-site", "same-site"],
            ),
            2 => (
                "Origin",
                &["http://127.0.0.1:8017", "http://evil.example", "null"],
            ),
            3 => ("Content-Length", &["0", "5", "00"]),
            4 => ("Transfer-Encoding", &["chunked"]),
            5 => ("Host", &["127.0.0.1:8017", "evil.example"]),
            _ => ("Accept", &["*/*", "\t", "a\nb", "\u{e9}"]),
        };
        text += &format!("{name}: {}\r\n", pick(values, value));
    }
    text + "\r\n"
}

/// Checks the response without the server's own code, and returns its code.
fn check(response: &[u8], head_only: Option<bool>) -> u16 {
    let end = response
        .windows(4)
        .position(|w| w == b"\r\n\r\n")
        .expect("no end");
    let head = std::str::from_utf8(&response[..end]).unwrap();
    let body = &response[end + 4..];
    let mut lines = head.split("\r\n");
    let (version, status) = lines.next().unwrap().split_once(' ').unwrap();
    assert_eq!(version, "HTTP/1.1");
    let (code, reason) = status.split_once(' ').unwrap();
    assert!(code.len() == 3 && !reason.is_empty());
    let code: u16 = code.parse().unwrap();
    let mut names = Vec::new();
    let mut length = None;
    for line in lines {
        let (name, value) = line.split_once(": ").expect("no header");
        assert!(name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-'));
        assert!(!value.is_empty() && value.bytes().all(|b| (b' '..=b'~').contains(&b)));
        let name = name.to_ascii_lowercase();
        assert!(!name.starts_with("access-control-"));
        if name == "content-length" {
            length = Some(value.parse::<usize>().unwrap());
        }
        assert!(!names.contains(&name), "{name} twice");
        names.push(name);
    }
    for name in [
        "connection",
        "cache-control",
        "content-security-policy",
        "cross-origin-resource-policy",
        "referrer-policy",
        "x-content-type-options",
    ] {
        assert!(names.iter().any(|n| n == name), "no {name}");
    }
    assert_eq!(names.iter().any(|n| n == "www-authenticate"), code == 401);
    assert_eq!(names.iter().any(|n| n == "allow"), code == 405);
    if code == 204 {
        assert!(length.is_none() && body.is_empty());
    } else if head_only == Some(true) {
        assert!(length.is_some() && body.is_empty());
    } else {
        assert_eq!(length, Some(body.len()));
    }
    code
}

fn has(bytes: &[u8], text: &str) -> bool {
    bytes
        .to_ascii_lowercase()
        .windows(text.len())
        .any(|w| w == text.as_bytes())
}

fuzz_target!(|input: Input| {
    let start = Instant::now();
    let mut now = start;
    // The last only counts as an open address if the password goes missing.
    let (listen, local) = match input.listen % 3 {
        0 => ("127.0.0.1:8017", "127.0.0.1:8017"),
        1 => ("192.168.2.1:8017", "192.168.2.1:8017"),
        _ => ("[::]:8017", "[::ffff:192.168.2.1]:8017"),
    };
    let text = format!(
        "callsign = \"W1AW\"\n[web]\nlisten = \"{listen}\"\nhosts = [\"pluto.lan\"]\npassword = \"correct horse\""
    );
    let mut settings = Config::parse(&text).unwrap().web.unwrap();
    if !input.password {
        settings.password = Default::default();
    }
    let loopback = settings.listen.ip().is_loopback();
    let open = loopback && !input.password;
    let local: SocketAddr = local.parse().unwrap();
    let mut guard = Guard::new(&settings, now);
    let status = Status::new(
        Fixed {
            version: "0",
            callsign: "W1AW".into(),
            frequency_hz: 441_150_000,
            reflector: None,
            tx: TxMode::Off,
        },
        now,
    );
    let (mut wrong, mut lines) = (0, Lines::default());
    for op in input.ops.iter().take(64) {
        let bytes = match op {
            Op::Raw(bytes) => bytes.clone(),
            Op::Request {
                method,
                target,
                since,
                host,
                headers,
                damage,
                keep,
            } => {
                let headers = &headers[..headers.len().min(8)];
                let mut bytes = request(*method, *target, *since, *host, headers).into_bytes();
                for &(at, byte) in damage {
                    let len = bytes.len();
                    bytes[usize::from(at) % len] = byte;
                }
                if let Some(keep) = keep {
                    bytes.truncate(usize::from(*keep));
                }
                bytes
            }
            Op::Guess(times) => {
                let bytes = request(0, 0, 0, 4, &[(0, 2)]);
                for _ in 0..*times % 16 {
                    let response = answer(
                        &mut guard,
                        now,
                        local,
                        local.ip(),
                        bytes.as_bytes(),
                        |_, _| {},
                    );
                    wrong += u64::from(check(&response, Some(false)) == 401);
                }
                assert!(wrong <= 5 + (now - start).as_secs(), "too many guesses");
                continue;
            }
            Op::Port(bytes, kind) => {
                let mut bytes = bytes.clone();
                let start: Option<&[u8]> = match kind % 6 {
                    0 => None,
                    1 => Some(b"G1 "),
                    2 => Some(b"G1 state=ready why=helper used=0 clock=32000000 helper="),
                    3 => Some(b"G1 state=ready used=0 clock=32000000 helper=miss why="),
                    4 => Some(b"G1 state=reset why=supply used=0 clock=32000000 supply="),
                    _ => Some(b"G1 used=0 clock=32000000 supply=cut why=none state="),
                };
                if let Some(start) = start {
                    bytes.splice(..0, start.iter().copied());
                    let sum = bytes.iter().fold(0, |x, b| x ^ b);
                    bytes.extend(format!("*{sum:02x}\n").bytes());
                }
                lines.push(&bytes, |line| {
                    assert!(line.used.as_secs() <= u32::MAX.into());
                    let guard = TxGuard::new("", now);
                    guard.hear(now, line);
                    let well = [Why::Nothing, Why::Heartbeat, Why::Frequency].contains(&line.why);
                    let cut = line.supply == Some(Supply::Cut) && line.why != Why::Stuck;
                    assert!((well && !cut) || guard.refusal(now).is_some());
                    // One line alone never ends the hotspot, and what ends a transmission that
                    // has just begun would also keep it from beginning.
                    assert!(!guard.has_cut(now));
                    let ends = guard.ends(now, now).is_some();
                    assert!(!ends || guard.refusal(now).is_some());
                    assert!(ends || !(line.tripped || cut));
                    let later = now + Duration::from_secs(1);
                    guard.hear(later, line);
                    assert_eq!(guard.has_cut(later), cut);
                });
                continue;
            }
            Op::Wait(ms) => {
                now += Duration::from_millis((*ms).into());
                continue;
            }
        };

        // However the bytes arrive, reading stops at the same place, except
        // that bytes behind the end may have come along.
        let stop = (0..=bytes.len()).find(|&n| !http::incomplete(&bytes[..n], n.saturating_sub(1)));
        assert_eq!(stop.is_none(), http::incomplete(&bytes, 0));
        assert!(stop.is_none_or(|n| n <= http::MAX_HEAD));

        let request = http::parse(&bytes);
        assert!(
            request.is_err() || stop == Some(bytes.len()),
            "read on past the end"
        );
        let response = answer(&mut guard, now, local, local.ip(), &bytes, |since, out| {
            status.write_json(now, since, &Load::default(), 0, out);
        });
        let code = check(&response, request.ok().map(|r| r.head_only));
        assert!(request.is_ok() || matches!(code, 400 | 405 | 431));
        if matches!(code, 200 | 204 | 404) {
            assert!(
                open || input.password && has(&bytes, &RIGHT.to_ascii_lowercase()),
                "let in"
            );
            let address = local.ip().to_canonical();
            let names = [format!("{address}:8017"), "pluto.lan:8017".into()];
            let near = ["127.0.0.1:8017", "localhost:8017", "[::1]:8017"];
            assert!(
                names.iter().any(|n| has(&bytes, n))
                    || loopback && near.iter().any(|n| has(&bytes, n)),
                "wrong host"
            );
            assert!(has(&bytes, "get /") || has(&bytes, "head /"));
        }
        if code == 200 && request.is_ok_and(|r| r.path.starts_with("/api/")) {
            assert!(!has(&bytes, "sec-fetch-site: cross-site"), "another site");
        }
        if code == 401 && request.is_ok_and(|r| r.authorization.is_some()) {
            wrong += 1;
            assert!(wrong <= 5 + (now - start).as_secs(), "too many guesses");
        }
    }
});
