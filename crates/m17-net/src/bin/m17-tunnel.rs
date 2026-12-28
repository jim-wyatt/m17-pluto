//! Lets a hotspot on a board without internet reach one reflector through this
//! computer.
//!
//! m17-tunnel REFLECTOR[:PORT] -- COMMAND...
//! m17-tunnel --board [PORT]
//!
//! REFLECTOR is a name or an address. An IPv6 address with a port goes in
//! brackets: `[ADDRESS]:PORT`.
//!
//! COMMAND runs the second form on the board, usually over ssh, and its input
//! and output carry the traffic. On the board, the reflector is at 127.0.0.1.

use m17_net::{
    link::DEFAULT_PORT,
    tunnel::{Board, Remote, run},
};
use std::{
    env, io,
    net::Ipv6Addr,
    process::{Command, ExitCode, Stdio},
};

const USAGE: &str = "usage: m17-tunnel REFLECTOR[:PORT] -- COMMAND...
       m17-tunnel --board [PORT]";

fn main() -> ExitCode {
    let args: Vec<String> = env::args().skip(1).collect();
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    let result = match args.as_slice() {
        ["--board"] => board(DEFAULT_PORT),
        ["--board", port] => match port.parse() {
            Ok(port) => board(port),
            Err(_) => Err(USAGE.into()),
        },
        [reflector, "--", command, arguments @ ..] => computer(reflector, command, arguments),
        _ => Err(USAGE.into()),
    };
    // Neither form ends unless something is wrong.
    if let Err(e) = result {
        eprintln!("m17-tunnel: {e}");
    }
    ExitCode::FAILURE
}

fn board(port: u16) -> Result<(), String> {
    let end = Board::new(port).map_err(|e| format!("port {port}: {e}"))?;
    Err(run(io::stdin(), io::stdout(), end, || ()).to_string())
}

fn computer(reflector: &str, command: &str, arguments: &[&str]) -> Result<(), String> {
    let (host, port) = address(reflector).ok_or(USAGE)?;
    // With its brackets again, if it needs them.
    let shown = if host.contains(':') {
        format!("[{host}]:{port}")
    } else {
        format!("{host}:{port}")
    };
    let mut child = Command::new(command)
        .args(arguments)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .map_err(|e| format!("{command}: {e}"))?;
    let (Some(output), Some(input)) = (child.stdin.take(), child.stdout.take()) else {
        return Err("no pipes".into());
    };
    let reason = run(input, output, Remote::new(host, port), || {
        println!("the board can reach {shown}");
    });
    let _ = child.kill();
    let _ = child.wait();
    Err(format!("the connection to the board ended: {reason}"))
}

/// Host and port. An IPv6 address has colons of its own, so it takes brackets
/// to give it a port.
fn address(reflector: &str) -> Option<(&str, u16)> {
    if reflector.parse::<Ipv6Addr>().is_ok() {
        return Some((reflector, DEFAULT_PORT));
    }
    let (host, port) = if let Some(rest) = reflector.strip_prefix('[') {
        let (host, rest) = rest.split_once(']')?;
        host.parse::<Ipv6Addr>().ok()?;
        match rest {
            "" => (host, None),
            rest => (host, Some(rest.strip_prefix(':')?)),
        }
    } else {
        match reflector.split_once(':') {
            Some((host, port)) => (host, Some(port)),
            None => (reflector, None),
        }
    };
    let port = match port {
        Some(port) => port.parse().ok()?,
        None => DEFAULT_PORT,
    };
    (!host.is_empty()).then_some((host, port))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn takes_every_form_of_address() {
        for (given, host, port) in [
            ("example.org", "example.org", DEFAULT_PORT),
            ("example.org:17001", "example.org", 17001),
            ("192.0.2.1", "192.0.2.1", DEFAULT_PORT),
            ("192.0.2.1:17001", "192.0.2.1", 17001),
            ("2001:db8::1", "2001:db8::1", DEFAULT_PORT),
            ("::1", "::1", DEFAULT_PORT),
            ("[2001:db8::1]", "2001:db8::1", DEFAULT_PORT),
            ("[2001:db8::1]:17001", "2001:db8::1", 17001),
        ] {
            assert_eq!(address(given), Some((host, port)), "{given}");
        }
    }

    #[test]
    fn refuses_what_is_no_address() {
        for given in [
            "",
            ":17000",
            "example.org:",
            "example.org:port",
            "example.org:65536",
            "a:1:2",
            "[",
            "[]",
            "[::1",
            "[::1]17000",
            "[::1]:",
            "[::1]:65536",
            "[example.org]:17000",
            "[192.0.2.1]:17000",
            "2001:db8::1]:17000",
        ] {
            assert_eq!(address(given), None, "{given:?}");
        }
    }
}
