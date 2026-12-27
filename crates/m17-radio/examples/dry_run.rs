//! Send a signal to the Pluto's converter with the transmitter off, to test the
//! path for samples. Nothing goes on the air.
//!
//! cargo run --release -p m17-radio --example dry_run -- [URI] [SECONDS] [PAUSE_MS]
//!
//! PAUSE_MS holds the samples up once, half way, to provoke a gap.

use m17_phy::{Complex32, IQ_RATE};
use m17_radio::pluto::{Pluto, TxSettings};
use std::{
    error::Error,
    thread::sleep,
    time::{Duration, Instant},
};

fn main() -> Result<(), Box<dyn Error>> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let uri = args.first().map_or("ip:192.168.2.1", String::as_str);
    let seconds: usize = args.get(1).map_or(Ok(5), |s| s.parse())?;
    let pause = args.get(2).map_or(Ok(0), |s| s.parse())?;
    let settings = TxSettings {
        channel_hz: 441_150_000,
        ppm: 0.0,
        gain_db: -89.75,
        silent: true,
    };
    let start = Instant::now();
    let pluto = Pluto::connect(uri)?;
    let connected = start.elapsed();
    let mut transmission = pluto.transmit(&settings)?;
    println!(
        "connected in {connected:?}, ready after {:?}",
        start.elapsed()
    );

    // Frames of 40 ms at the pace of a live transmission.
    let frame = vec![Complex32::new(1.0, 0.0); IQ_RATE as usize / 25];
    let (start, mut slowest) = (Instant::now(), Duration::ZERO);
    let mut due = start;
    for n in 0..seconds * 25 {
        if n == seconds * 25 / 2 {
            due += Duration::from_millis(pause);
        }
        sleep(due.saturating_duration_since(Instant::now()));
        let began = Instant::now();
        transmission.write(&frame)?;
        slowest = slowest.max(began.elapsed());
        due += Duration::from_millis(40);
    }
    let sent = Instant::now();
    let gaps = transmission.finish()?;
    println!(
        "sent {seconds} s in {:?}, slowest frame {slowest:?}, finished {:?} later, gaps: {gaps}",
        sent - start,
        sent.elapsed()
    );
    Ok(())
}
