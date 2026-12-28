//! Link to a reflector and print what it sends.
//!
//! cargo run -p m17-net --example link -- HOST[:PORT] MODULE CALLSIGN
//!     [--listen-only] [--send DESTINATION FRAMES] [--seconds N]
//!
//! --send transmits a test pattern over the network, not over the air. On a
//! public reflector other stations hear it, unless DESTINATION is PARROT.

use m17_net::{
    client::{Config, Event},
    link::{DEFAULT_PORT, Link},
    packet::LAST_FRAME,
};
use m17_sys::{Lsf, TYPE_VOICE_STREAM};
use std::{
    error::Error,
    time::{Duration, Instant},
};

fn main() -> Result<(), Box<dyn Error>> {
    const USAGE: &str = "usage: link HOST[:PORT] MODULE CALLSIGN \
        [--listen-only] [--send DESTINATION FRAMES] [--seconds N]";
    let mut positional = Vec::new();
    let (mut listen_only, mut send, mut seconds) = (false, None, u64::MAX);
    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        let mut value = || args.next().ok_or(USAGE);
        match arg.as_str() {
            "--listen-only" => listen_only = true,
            "--send" => send = Some((value()?, value()?.parse::<u16>()?)),
            "--seconds" => seconds = value()?.parse()?,
            _ if arg.starts_with('-') => return Err(USAGE.into()),
            _ => positional.push(arg),
        }
    }
    let [host, module, callsign] = positional.as_slice() else {
        return Err(USAGE.into());
    };
    let (host, port) = match host.rsplit_once(':') {
        Some((h, p)) if !h.contains(':') => (h, p.parse()?),
        _ => (host.as_str(), DEFAULT_PORT),
    };
    let config = Config {
        callsign: callsign.clone(),
        module: module.parse()?,
        listen_only,
    };
    let mut link = Link::new(host, port, &config)?;
    let start = Instant::now();
    let mut sending = None;
    while start.elapsed().as_secs() < seconds {
        let event = link.next(Duration::from_millis(5));
        if event == Some(Event::Linked)
            && let Some((to, frames)) = send.take()
        {
            let id = std::process::id() as u16;
            let lsf = Lsf::new(callsign, &to, TYPE_VOICE_STREAM)?;
            sending = Some((lsf, id, 0, frames, Instant::now()));
        }
        if let Some((lsf, id, n, frames, at)) = &mut sending
            && *n < *frames
            && Instant::now() >= *at
        {
            let last = if *n + 1 == *frames { LAST_FRAME } else { 0 };
            let payload = std::array::from_fn(|j| (16 * usize::from(*n) + j) as u8);
            if let Err(e) = link.send_frame(*id, lsf, *n | last, &payload) {
                println!("not sent: {e:?}");
            }
            *n += 1;
            *at += Duration::from_millis(40);
        }
        match event {
            Some(Event::Frame(f)) => println!(
                "{:04x} {:04x} {} -> {} {:032x}",
                f.stream_id,
                f.frame_number,
                f.lsf.src(),
                f.lsf.dst(),
                u128::from_be_bytes(f.payload)
            ),
            Some(Event::Rejected { .. }) => return Err("the reflector refused the link".into()),
            Some(other) => println!("{other:?}"),
            None => {}
        }
    }
    println!("{:?}", link.client().dropped());
    Ok(())
}
