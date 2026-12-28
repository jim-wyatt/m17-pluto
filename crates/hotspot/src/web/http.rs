//! Reads the head of a request. No I/O.
//!
//! Strict: whatever a browser would not send is refused, not repaired.

use std::str::from_utf8;

/// The longest head, including the empty line that ends it.
pub const MAX_HEAD: usize = 4096;

/// A GET, or a HEAD.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Request<'a> {
    pub head_only: bool,
    /// As sent. The paths served here need no decoding.
    pub path: &'a str,
    pub query: Option<&'a str>,
    pub host: &'a str,
    pub authorization: Option<&'a str>,
    pub origin: Option<&'a str>,
    pub fetch_site: Option<&'a str>,
}

/// Why a request is refused.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Bad {
    Syntax,
    Method,
    TooLong,
    /// Nothing served here takes one.
    Body,
}

impl Bad {
    pub fn code(self) -> u16 {
        match self {
            Bad::Syntax | Bad::Body => 400,
            Bad::Method => 405,
            Bad::TooLong => 431,
        }
    }
}

/// Whether to read on. `old` bytes were there the last time.
pub fn incomplete(received: &[u8], old: usize) -> bool {
    // Not a method: a browser that tries TLS first need not wait.
    if received.first().is_some_and(|b| !b.is_ascii_uppercase()) {
        return false;
    }
    let new = received.get(old.saturating_sub(3)..).unwrap_or_default();
    received.len() < MAX_HEAD && end(new).is_none()
}

fn end(received: &[u8]) -> Option<usize> {
    let at = received.windows(4).position(|w| w == b"\r\n\r\n")?;
    Some(at + 4)
}

/// Takes everything received, which must be one head and nothing more.
pub fn parse(received: &[u8]) -> Result<Request<'_>, Bad> {
    let (head, body) = match end(received) {
        Some(end) if end <= MAX_HEAD => received.split_at_checked(end).ok_or(Bad::Syntax)?,
        None if received.len() < MAX_HEAD => return Err(Bad::Syntax),
        _ => return Err(Bad::TooLong),
    };
    let head = head.strip_suffix(b"\r\n\r\n").ok_or(Bad::Syntax)?;
    // A stray CR or LF stays in its line, where it is refused.
    let mut lines = head
        .split_inclusive(|&b| b == b'\n')
        .map(|line| line.strip_suffix(b"\r\n").unwrap_or(line));

    let line = text(lines.next().unwrap_or_default())?;
    let mut words = line.split(' ');
    let (Some(method), Some(target), Some("HTTP/1.1" | "HTTP/1.0"), None) =
        (words.next(), words.next(), words.next(), words.next())
    else {
        return Err(Bad::Syntax);
    };
    if method.is_empty() || !method.bytes().all(token) {
        return Err(Bad::Syntax);
    }
    let head_only = match method {
        "GET" => false,
        "HEAD" => true,
        _ => return Err(Bad::Method),
    };
    // Also refuses http://host/path, which would overrule the Host header.
    if !target.starts_with('/') {
        return Err(Bad::Syntax);
    }
    let (path, query) = match target.split_once('?') {
        Some((path, query)) => (path, Some(query)),
        None => (target, None),
    };

    let (mut host, mut authorization, mut origin, mut fetch_site) = (None, None, None, None);
    let mut length = None;
    for line in lines {
        let colon = line.iter().position(|&b| b == b':').ok_or(Bad::Syntax)?;
        let (name, value) = line.split_at_checked(colon).ok_or(Bad::Syntax)?;
        // This refuses folded lines and "Host :" too.
        if name.is_empty() || !name.iter().copied().all(token) {
            return Err(Bad::Syntax);
        }
        // Before trimming, which would remove a stray CR or LF.
        if value.iter().any(|&b| b.is_ascii_control() && b != b'\t') {
            return Err(Bad::Syntax);
        }
        let value = value.strip_prefix(b":").unwrap_or(value).trim_ascii();
        let is = |other: &str| name.eq_ignore_ascii_case(other.as_bytes());
        let slot = if is("host") {
            &mut host
        } else if is("authorization") {
            &mut authorization
        } else if is("origin") {
            &mut origin
        } else if is("sec-fetch-site") {
            &mut fetch_site
        } else if is("content-length") {
            &mut length
        } else if is("transfer-encoding") {
            return Err(Bad::Body);
        } else {
            continue;
        };
        // Which of two would count is a matter of taste, so neither does.
        if slot.replace(text(value)?).is_some() {
            return Err(Bad::Syntax);
        }
    }
    if !body.is_empty() || length.is_some_and(|l| l != "0") {
        return Err(Bad::Body);
    }
    Ok(Request {
        head_only,
        path,
        query,
        host: host.ok_or(Bad::Syntax)?,
        authorization,
        origin,
        fetch_site,
    })
}

/// Printable ASCII only.
fn text(bytes: &[u8]) -> Result<&str, Bad> {
    if !bytes.iter().all(|b| (b' '..=b'~').contains(b)) {
        return Err(Bad::Syntax);
    }
    from_utf8(bytes).map_err(|_| Bad::Syntax)
}

/// What the name of a method or header may consist of.
fn token(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b"!#$%&'*+-.^_`|~".contains(&b)
}
