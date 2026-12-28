//! Passwords, the failure buckets and the host check. No I/O; time is an argument.

use super::http::Request;
use crate::config;
use std::{
    hash::{BuildHasher, RandomState},
    net::{IpAddr, SocketAddr},
    time::{Duration, Instant},
};

pub const USER: &str = "m17";

/// How many wrong passwords in a row, and how long until one more is allowed.
const FAILURES: u32 = 5;
const REFILL: Duration = Duration::from_secs(1);
/// How many addresses have a bucket of their own for that.
const PEERS: usize = 16;

/// Why a request that can be read is refused.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Denied {
    /// Not a name of this server: another site's name may point here.
    Host,
    /// Another site is asking.
    Foreign,
    Password,
    TooManyFailures,
}

impl Denied {
    pub fn code(self) -> u16 {
        match self {
            Denied::Host => 421,
            Denied::Foreign => 403,
            Denied::Password => 401,
            Denied::TooManyFailures => 429,
        }
    }
}

enum Access {
    Open,
    /// The hash of the right credentials.
    Password(u64),
    /// No password on an address that needs one. The configuration check
    /// refuses that already.
    Closed,
}

pub struct Guard {
    access: Access,
    hasher: RandomState,
    failures: Failures,
    loopback: bool,
    hosts: Vec<Host>,
}

impl Guard {
    pub fn new(settings: &config::Web, now: Instant) -> Self {
        let hasher = RandomState::new();
        let loopback = settings.listen.ip().is_loopback();
        let access = match settings.password.expose() {
            "" if loopback => Access::Open,
            "" => Access::Closed,
            password => {
                let right = base64(format!("{USER}:{password}").as_bytes());
                Access::Password(hasher.hash_one(right.as_str()))
            }
        };
        Guard {
            access,
            hasher,
            failures: Failures::new(now),
            loopback,
            hosts: settings
                .hosts
                .iter()
                .filter_map(|h| Host::setting(h))
                .collect(),
        }
    }

    /// `local` is the address the connection came in on, and `peer` the client's.
    pub fn admit(
        &mut self,
        now: Instant,
        local: SocketAddr,
        peer: IpAddr,
        request: &Request,
    ) -> Result<(), Denied> {
        if !self.knows(local, request.host) {
            return Err(Denied::Host);
        }
        if request.path.starts_with("/api/") && foreign(request) {
            return Err(Denied::Foreign);
        }
        self.password(now, peer, request.authorization)
    }

    /// A page of another site can reach this server through a name of its own
    /// that points here, and its Host is then that name. So names count only if
    /// they are configured. An address cannot be pointed elsewhere.
    fn knows(&self, local: SocketAddr, host: &str) -> bool {
        let Some(host) = Host::parse(host) else {
            return false;
        };
        // Browsers leave out port 80.
        let port = host.port.unwrap_or(80);
        let here = match &host.name {
            Name::Ip(ip) => {
                *ip == local.ip().to_canonical()
                    || self.loopback && ["127.0.0.1", "::1"].iter().any(|l| l.parse() == Ok(*ip))
            }
            Name::Dns(name) => self.loopback && name == "localhost",
        };
        here && port == local.port()
            || self
                .hosts
                .iter()
                .any(|h| h.name == host.name && h.port.unwrap_or(local.port()) == port)
    }

    fn password(
        &mut self,
        now: Instant,
        peer: IpAddr,
        authorization: Option<&str>,
    ) -> Result<(), Denied> {
        let right = match self.access {
            Access::Open => return Ok(()),
            Access::Password(right) => Some(right),
            Access::Closed => None,
        };
        // Not a guess. Counting it would let any web page use up the bucket.
        let Some(authorization) = authorization else {
            return Err(Denied::Password);
        };
        let failures = self.failures.of(now, peer);
        // Even for the right password, or the answer would tell which it is.
        if failures.is_empty(now) {
            return Err(Denied::TooManyFailures);
        }
        let given = authorization
            .split_once(' ')
            .filter(|(scheme, _)| scheme.eq_ignore_ascii_case("basic"))
            // Hashed with a key nobody knows, so how long the comparison takes
            // says nothing about the password.
            .map(|(_, given)| self.hasher.hash_one(given.trim_start_matches(' ')));
        if given.is_some() && given == right {
            return Ok(());
        }
        failures.take(now);
        Err(Denied::Password)
    }
}

/// Browsers say so themselves: `Sec-Fetch-Site` on https and localhost, and
/// `Origin` whenever a script of another site could read the answer.
fn foreign(request: &Request) -> bool {
    let site = request
        .fetch_site
        .is_some_and(|s| !matches!(s, "same-origin" | "none"));
    let origin = request.origin.is_some_and(|o| {
        !o.strip_prefix("http://")
            .is_some_and(|o| o.eq_ignore_ascii_case(request.host))
    });
    site || origin
}

/// A bucket for each client that got a password wrong lately, so that guessing
/// does not lock out others.
struct Failures {
    peers: Vec<(IpAddr, Bucket)>,
    /// For the rest, if there are too many.
    others: Bucket,
}

impl Failures {
    fn new(now: Instant) -> Self {
        Failures {
            peers: Vec::new(),
            others: Bucket::new(now),
        }
    }

    fn of(&mut self, now: Instant, peer: IpAddr) -> &mut Bucket {
        let peer = match peer.to_canonical() {
            // One client can have a whole network of these.
            IpAddr::V6(ip) => IpAddr::V6((ip.to_bits() >> 64 << 64).into()),
            ip => ip,
        };
        self.peers.retain(|(_, bucket)| !bucket.is_full(now));
        if self.peers.len() < PEERS && self.peers.iter().all(|(ip, _)| *ip != peer) {
            self.peers.push((peer, Bucket::new(now)));
        }
        let own = self.peers.iter_mut().find(|(ip, _)| *ip == peer);
        own.map_or(&mut self.others, |(_, bucket)| bucket)
    }
}

/// Holds `FAILURES`, and gets one back every `REFILL`.
#[derive(Debug, Clone)]
pub struct Bucket {
    full_at: Instant,
}

impl Bucket {
    pub fn new(now: Instant) -> Self {
        Bucket { full_at: now }
    }

    pub fn is_empty(&self, now: Instant) -> bool {
        self.full_at.saturating_duration_since(now) > REFILL * (FAILURES - 1)
    }

    pub fn is_full(&self, now: Instant) -> bool {
        self.full_at <= now
    }

    pub fn take(&mut self, now: Instant) {
        self.full_at = self.full_at.max(now) + REFILL;
    }
}

#[derive(Debug, Clone, PartialEq)]
enum Name {
    Ip(IpAddr),
    /// In lower case.
    Dns(String),
}

/// A `Host` header, or an entry in `web.hosts`.
#[derive(Debug, Clone, PartialEq)]
pub struct Host {
    name: Name,
    port: Option<u16>,
}

impl Host {
    pub fn parse(text: &str) -> Option<Self> {
        let (name, port) = match text.rsplit_once(':') {
            // The colons in "[::1]" are not followed by a port.
            Some((name, port)) if !port.ends_with(']') => {
                if !port.bytes().all(|b| b.is_ascii_digit()) {
                    return None;
                }
                (name, Some(port.parse().ok()?))
            }
            _ => (text, None),
        };
        let name = if let Some(ip) = name.strip_prefix('[') {
            Name::Ip(IpAddr::V6(ip.strip_suffix(']')?.parse().ok()?).to_canonical())
        } else if let Ok(ip) = name.parse() {
            Name::Ip(IpAddr::V4(ip))
        } else {
            let plain = |b: u8| b.is_ascii_alphanumeric() || b"-._".contains(&b);
            if name.is_empty() || !name.bytes().all(plain) {
                return None;
            }
            Name::Dns(name.to_ascii_lowercase())
        };
        Some(Host { name, port })
    }

    /// Without a port it stands for the one the server listens on. An IPv6
    /// address needs no brackets.
    pub fn setting(text: &str) -> Option<Self> {
        match text.parse::<IpAddr>() {
            Ok(ip) => Some(Host {
                name: Name::Ip(ip.to_canonical()),
                port: None,
            }),
            Err(_) => Host::parse(text),
        }
    }
}

/// Encodes the right credentials, so that nothing a client sends needs decoding.
pub fn base64(bytes: &[u8]) -> String {
    const DIGITS: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for group in bytes.chunks(3) {
        let bits = (0..3).fold(0, |bits, i| {
            bits << 8 | usize::from(group.get(i).copied().unwrap_or(0))
        });
        for i in 0..4 {
            let digit = DIGITS.get(bits >> (18 - 6 * i) & 63).copied();
            out.push(match digit {
                Some(digit) if i <= group.len() => digit.into(),
                _ => '=',
            });
        }
    }
    out
}
