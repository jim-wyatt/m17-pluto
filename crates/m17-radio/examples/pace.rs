//! Measure how fast an SX1255's samples come, as the hotspot does before it may transmit.
//! This never transmits. The hotspot must not run at the same time.
//!
//! cargo run --release -p m17-radio --example pace -- SECONDS
//! cargo run --release -p m17-radio --example pace -- SECONDS CARD RATE
//!
//! The second one records from another sound card, such as one at 96000 samples a second, to
//! see that a wrong pace is noticed. `arecord -l` shows the names of the cards.

#[cfg(target_arch = "arm")]
fn main() {
    eprintln!("a program for a Pluto has no SX1255 in it");
}

#[cfg(not(target_arch = "arm"))]
fn main() -> Result<(), Box<dyn std::error::Error>> {
    use m17_radio::{
        hat::{Samples, Wires},
        sx1255::{Gain, Settings, Sx1255, fits},
    };
    use std::{
        fs::read_to_string,
        process::Command,
        time::{Duration, Instant},
    };

    let args: Vec<String> = std::env::args().skip(1).collect();
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    let (seconds, card) = match args[..] {
        [seconds] => (seconds, None),
        [seconds, card, rate] => (seconds, Some((card.to_owned(), rate))),
        _ => return Err("usage: pace SECONDS [CARD RATE]".into()),
    };
    let time = Duration::from_secs(seconds.parse()?);
    let mut _chip = None;
    let mut samples = match card {
        Some((card, rate)) => {
            let mut command = Command::new("arecord");
            command.arg(format!("--device=plughw:{card},0"));
            command.args(["--quiet", "--file-type=raw", "--format=S32_LE"]);
            command.args(["--channels=2", "--period-size=4096", "--buffer-size=65536"]);
            let samples = Samples::from_program(command.arg(format!("--rate={rate}")))?;
            let ask =
                move |name: &str| read_to_string(format!("/proc/asound/{card}/pcm0c/sub0/{name}"));
            samples.counted(Box::new(ask))
        }
        None => {
            let mut chip = Sx1255::new(Wires::open()?)?;
            chip.receive(&Settings {
                channel_hz: 441.15e6,
                ppm: 0.0,
                gain: Gain::default(),
            })?;
            _chip = Some(chip);
            Samples::start()?
        }
    };
    if let Some(why) = samples.behind() {
        println!("it may not run ahead of other programs, see docs/configuration.md: {why}");
    }
    let start = Instant::now();
    let (mut last, mut longest) = (start, Duration::ZERO);
    let (mut good, mut bad) = (0, 0);
    let mut iq = Vec::new();
    while start.elapsed() < time {
        iq.clear();
        samples.read(&mut iq)?;
        if samples.overflowed() {
            println!("{:5} s: samples were lost", start.elapsed().as_secs());
        }
        longest = longest.max(last.elapsed());
        // No number stands for measurements that were given up.
        if let Some(rate) = samples.measured().filter(|rate| !rate.is_nan()) {
            last = Instant::now();
            let verdict = if fits(rate) { "fits" } else { "does NOT fit" };
            (good, bad) = if fits(rate) {
                (good + 1, bad)
            } else {
                (good, bad + 1)
            };
            println!(
                "{:5} s: {rate:.0} a second, {verdict}",
                start.elapsed().as_secs()
            );
        }
    }
    println!(
        "{good} measurements fit, {bad} do not, and the longest time without one was {:.1} s",
        longest.as_secs_f64()
    );
    if let Some(why) = samples.unmeasured() {
        println!("nothing is measured: {why}");
    }
    Ok(())
}
