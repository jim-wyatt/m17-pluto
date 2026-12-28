//! Lets a hotspot on a board without internet reach one reflector through this
//! computer.
//!
//! m17-tunnel REFLECTOR[:PORT] -- COMMAND...
//! m17-tunnel --board [PORT]
//!
//! COMMAND runs the second form on the board, usually over ssh, and its input
//! and output carry the traffic. On the board, the reflector is at 127.0.0.1.

use m17_net::{
    link::DEFAULT_PORT,
    tunnel::{Board, Remote, run},
};
use std::{
    env, io,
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
    let (host, port) = match reflector.rsplit_once(':') {
        Some((host, port)) => (host, port.parse().map_err(|_| USAGE)?),
        None => (reflector, DEFAULT_PORT),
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
        println!("the board can reach {host}:{port}");
    });
    let _ = child.kill();
    let _ = child.wait();
    Err(format!("the connection to the board ended: {reason}"))
}
