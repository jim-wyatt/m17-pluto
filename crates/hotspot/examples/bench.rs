//! Transmit a numbered test pattern, for a receiver on the bench. This switches
//! the transmitter on, with everything that guards the hotspot's own.
//!
//! cargo run --release -p hotspot --example bench -- CONFIG FRAMES --transmit

use hotspot::{
    air::Order,
    config::Config,
    pluto_sink::PlutoSink,
    transmitter::{Permit, Transmitter},
};
use m17_net::packet::LAST_FRAME;
use m17_sys::{Lsf, TYPE_VOICE_STREAM};
use std::{
    thread::sleep,
    time::{Duration, Instant},
};

fn main() -> Result<(), String> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    let [path, frames, flag @ ..] = args.as_slice() else {
        return Err("usage: bench CONFIG FRAMES --transmit".into());
    };
    let text = std::fs::read_to_string(path).map_err(|e| format!("{path}: {e}"))?;
    let config = Config::parse(&text)?;
    let frames: u16 = frames.parse().map_err(|_| "FRAMES is a number")?;
    if !(1..=4000).contains(&frames) {
        return Err("1 to 4000 frames".into());
    }
    let permit = Permit::new(&config, flag == ["--transmit"])?;
    let lsf = Lsf::new(&config.callsign, "@ALL", TYPE_VOICE_STREAM).map_err(|e| e.to_string())?;
    let mut orders = vec![
        Order::Key,
        Order::Symbols(m17_sys::preamble()),
        Order::Symbols(m17_sys::lsf_frame(&lsf)),
    ];
    for n in 0..frames {
        // The same pattern as the `generate` and `link` examples.
        let payload = std::array::from_fn(|j| (16 * usize::from(n) + j) as u8);
        let last = if n + 1 == frames { LAST_FRAME } else { 0 };
        let frame = m17_sys::stream_frame(&payload, &lsf, (n % 6) as u8, n | last);
        orders.push(Order::Symbols(frame.map_err(|e| e.to_string())?));
    }
    orders.extend([Order::Symbols(m17_sys::eot()), Order::Unkey]);

    let sink = PlutoSink::new(&permit, &config)?;
    println!("the watchdog works");
    let transmitter = Transmitter::new(&permit, Box::new(sink));
    let mut due = Instant::now();
    for order in orders {
        sleep(due.saturating_duration_since(Instant::now()));
        if matches!(order, Order::Symbols(_)) {
            due += Duration::from_millis(40);
        }
        transmitter.send(order);
    }
    while transmitter.on_air() {
        sleep(Duration::from_millis(10));
    }
    match transmitter.note() {
        Some(note) => Err(note),
        None => {
            println!("sent {frames} frames");
            Ok(())
        }
    }
}
