//! The bench tool that sends a bit error rate test: what it demands, and what it sends.
//! That the transmitter's time limit stops it is tested in `pluto_sink.rs`, with the
//! pretended radio.

use bert_tx::{Stop, rest, send};
use hotspot::{
    air::{MAX_ON_AIR, WINDOW},
    config::Config,
    transmitter::{Permit, Sink, Transmitter},
};
use m17_phy::{Complex32, HZ_PER_UNIT, IQ_RATE, RATE_RATIO, SPS, filter::Fir};
use m17_radio::file::{self, Format};
use m17_sys::{BERT_BITS, BertContents, bert_frame, bert_preamble, eot};
use serde_json::Value;
use std::{
    cell::RefCell,
    f32::consts::TAU,
    fs, io,
    path::Path,
    sync::Arc,
    thread::{sleep, spawn},
    time::{Duration, Instant},
};

#[allow(dead_code)]
#[path = "../examples/bert_tx.rs"]
mod bert_tx;

const VECTORS: &str = concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../m17-radio/tests/data/m17-conformance/vectors"
);
/// The dibits of M17_spec 2.2.0, 1.2.
const DIBITS: [i8; 4] = [1, 3, -1, -3];

/// Each test needs a name of its own. The radio is this computer's own, which has none, so
/// that nothing is sent whatever goes wrong here.
fn config(name: &str, frequency_mhz: &str, enabled: bool) -> String {
    let path = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("{name}.toml"));
    let text = format!(
        "callsign = \"W1AW\"\n[radio]\nuri = \"local:\"\nfrequency_mhz = {frequency_mhz}\n\
         [transmit]\nenabled = {enabled}"
    );
    fs::write(&path, text).unwrap();
    path.to_str().unwrap().into()
}

fn output(name: &str) -> String {
    let path = Path::new(env!("CARGO_TARGET_TMPDIR")).join(name);
    let _ = fs::remove_file(&path);
    path.to_str().unwrap().into()
}

/// What it said, or its complaint. None of this counts as transmitting.
fn run(args: &[&str], stop: &Stop) -> Result<String, String> {
    let said = RefCell::new(String::new());
    let mut on_air = Duration::ZERO;
    let say = |line: String| *said.borrow_mut() += &(line + "\n");
    let result = bert_tx::run(args, stop, say, &mut on_air);
    assert_eq!(on_air, Duration::ZERO);
    result.map(|()| said.into_inner())
}

#[test]
fn transmits_only_when_everything_is_said() {
    let config = |name: &str, mhz, enabled| config(&format!("bert-tx-{name}"), mhz, enabled);
    let good = config("good", "441.150", true);
    let off = config("off", "441.150", false);
    let channel = config("channel", "441.000", true);
    let run = |args: &[&str]| run(args, &Stop::default()).unwrap_err();
    let text = fs::read_to_string(&good).unwrap();
    let board = output("bert-tx-board.toml");
    fs::write(&board, text.replace("local:", "sx1255:")).unwrap();
    // Even then there is no radio here, but it does look for one.
    let radio = "iio_info -u local:";
    for (args, says) in [
        (&[&*good, "1", "--transmit", "dummy-load"][..], radio),
        (&[&good, "1", "--transmit"], "only for a dummy load"),
        (&[&good, "1"], "also needs --transmit"),
        (&[&good, "1", "dummy-load"], "usage"),
        (&[&good, "1", "--transmit", "antenna"], "usage"),
        (&[&good, "1", "--transmit", "cable"], "usage"),
        (&[&good, "1", "--transmit", "dummy-load", "x"], "usage"),
        (&[&good], "usage"),
        (&[&off, "1", "--transmit", "dummy-load"], "enabled"),
        (&[&channel, "1", "--transmit", "dummy-load"], "not allowed"),
        (&[&board, "1", "--transmit", "dummy-load"], "a Pluto only"),
        (&[&good, "0", "--transmit", "dummy-load"], "from 1 to 179"),
        (&[&good, "180", "--transmit", "dummy-load"], "from 1 to 179"),
        (&[&good, "-1", "--transmit", "dummy-load"], "from 1 to 179"),
    ] {
        let error = run(args);
        assert!(error.contains(says), "{args:?}: {error}");
        assert_eq!(error.contains(radio), says == radio, "{args:?}: {error}");
    }
}

/// A file asks for the same permission, but for no load.
#[test]
fn a_file_needs_a_permit_too() {
    let file = output("bert-tx-refused.cs16");
    let off = config("bert-tx-file-off", "441.150", false);
    let args = [&*off, "1", "--transmit", "--tx-iq", &file];
    let error = run(&args, &Stop::default()).unwrap_err();
    assert!(error.contains("enabled"), "{error}");
    assert!(!Path::new(&file).exists());
}

/// Symbols from the frequency of the signal, with nothing of our receiver but the filter
/// that the specification has it use. The timing is that of the first sample.
fn demodulate(iq: &[Complex32]) -> Vec<i8> {
    let rrc = m17_sys::rrc_taps_48k();
    let gain: f32 = rrc.iter().map(|h| h * h).sum::<f32>() * (SPS as f32).sqrt();
    let mut matched = Fir::new(rrc.map(|h| h / gain).to_vec(), 1);
    let per_unit = TAU * HZ_PER_UNIT / IQ_RATE;
    let mut shaped = Vec::new();
    for block in iq.windows(RATE_RATIO + 1).step_by(RATE_RATIO) {
        let turned: f32 = block.windows(2).map(|w| (w[1] * w[0].conj()).arg()).sum();
        shaped.extend(matched.push(turned / RATE_RATIO as f32 / per_unit));
    }
    // Both filters are 80 samples late, and the interpolation is 6.
    let symbols = shaped.iter().skip(86).step_by(SPS);
    symbols
        .map(|units| {
            let nearest = DIBITS.map(f32::from).into_iter();
            let nearest = nearest.min_by(|a, b| (a - units).abs().total_cmp(&(b - units).abs()));
            nearest.unwrap() as i8
        })
        .collect()
}

/// The whole transmission, with the sequence of M17_spec 2.2.0, G.1, written down here
/// once more: x^9 + x^5 + 1, so a bit is the sum of those nine and five before it, and
/// before the first bit there are zeros and then a one. It goes on from frame to frame.
fn expected(frames: usize) -> Vec<i8> {
    let mut bits = vec![false, false, false, false, false, false, false, false, true];
    for n in 9..9 + frames * BERT_BITS {
        bits.push(bits[n - 9] ^ bits[n - 5]);
    }
    let mut symbols = bert_preamble().to_vec();
    for frame in bits[9..].chunks(BERT_BITS) {
        let mut contents = BertContents::default();
        for (i, bit) in frame.iter().enumerate() {
            contents[i / 8] |= u8::from(*bit) << (7 - i % 8);
        }
        symbols.extend(bert_frame(&contents));
    }
    symbols.extend(eot());
    symbols
}

fn vector(name: &str) -> Value {
    let text = fs::read(format!("{VECTORS}/{name}.json")).unwrap();
    serde_json::from_slice(&text).unwrap()
}

/// The vectors were not made by this project. They have the first frames, and one has
/// the preamble and the end as well.
#[test]
fn the_file_has_the_symbols_of_the_vectors() {
    let file = output("bert-tx.cs16");
    let config = config("bert-tx-file", "441.150", true);
    let args = [&*config, "1", "--transmit", "--tx-iq", &file];
    let said = run(&args, &Stop::default()).unwrap();
    assert!(said.contains("not to a radio") && said.contains("sent 25 frames, 1.0 s"));

    let mut input = &fs::read(&file).unwrap()[..];
    let iq = file::read(&mut input, Format::Cs16, usize::MAX / 8).unwrap();
    let sent = demodulate(&iq);
    let sent = &sent[..27 * 192];
    let short = vector("tx/encode/bert-4-frames");
    let short: Vec<i8> = short["expected"]["symbols"]
        .as_array()
        .unwrap()
        .iter()
        .map(|s| s.as_i64().unwrap() as i8)
        .collect();
    assert_eq!(short.len(), 6 * 192);
    // The preamble and four frames, and the end marker.
    assert_eq!(sent[..5 * 192], short[..5 * 192]);
    assert_eq!(sent[26 * 192..], short[5 * 192..]);

    let encoded = vector("bert/encode/first-3");
    let frames = encoded["expected"]["frames"].as_array().unwrap();
    assert_eq!(frames.len(), 3);
    for (frame, sent) in frames.iter().zip(sent[192..].chunks(192)) {
        let digits = frame["hex"].as_str().unwrap().chars();
        let digits = digits.map(|c| c.to_digit(16).unwrap() as usize);
        let symbols: Vec<i8> = digits
            .flat_map(|d| [DIBITS[d >> 2], DIBITS[d & 3]])
            .collect();
        assert_eq!(symbols, sent);
    }
    // And the frames after those of the vectors.
    assert_eq!(sent, expected(25));
}

/// Ctrl-C ends it as the end of the test does.
#[test]
fn stops_with_an_end_marker_when_told_to() {
    let file = output("bert-tx-stopped.cs16");
    let config = config("bert-tx-stopped", "441.150", true);
    let args = [&*config, "60", "--transmit", "--tx-iq", &file];
    let stop = Arc::new(Stop::default());
    spawn({
        let stop = stop.clone();
        move || {
            sleep(Duration::from_millis(500));
            stop.press();
        }
    });
    let start = Instant::now();
    let said = run(&args, &stop).unwrap();
    assert!(start.elapsed() < Duration::from_secs(20));
    let count = said.split("sent ").nth(1).unwrap();
    let count: usize = count.split(' ').next().unwrap().parse().unwrap();
    assert!((1..25 * 60).contains(&count), "{said}");

    let mut input = &fs::read(&file).unwrap()[..];
    let iq = file::read(&mut input, Format::Cs16, usize::MAX / 8).unwrap();
    let expected = expected(count);
    assert_eq!(demodulate(&iq)[..expected.len()], expected);

    // Too early for anything to go out.
    let said = run(&args, &stop).unwrap();
    assert!(said.contains("before anything was sent"), "{said}");
    assert_eq!(fs::metadata(&file).unwrap().len(), 0);
}

#[test]
fn ctrl_c_says_what_becomes_of_the_transmitter() {
    let config = config("bert-tx-pressed", "441.150", true);
    let stop = Stop::default();
    // It stays so after the radio could not be reached.
    run(&[&config, "1", "--transmit", "dummy-load"], &stop).unwrap_err();
    let (text, end) = stop.press();
    assert!(text.unwrap().contains("wait until") && !end);
    let (text, end) = stop.press();
    let text = text.unwrap();
    assert!(text.contains("may still be on") && text.contains("unplug the Pluto") && end);

    // At the end the last check decides, and only "off" settles it.
    assert!(stop.ended(false).contains("may still be on") && stop.unsure());
    assert_eq!(stop.ended(true), "; the transmitter is off");
    assert!(!stop.unsure());

    // Without a radio there is nothing to say.
    let stop = Stop::default();
    assert_eq!(stop.press(), (None, false));
    assert_eq!(stop.press(), (None, true));
    assert_eq!((stop.ended(false), stop.unsure()), (String::new(), false));
}

/// Stands still once, as a pipe whose reader pauses.
struct Pausing(bool);

impl Sink for Pausing {
    fn start(&mut self) -> io::Result<()> {
        Ok(())
    }
    fn write(&mut self, _: &[Complex32]) -> io::Result<()> {
        if !std::mem::replace(&mut self.0, true) {
            sleep(Duration::from_millis(300));
        }
        Ok(())
    }
    fn stop(&mut self) -> io::Result<()> {
        Ok(())
    }
}

fn permit() -> Permit {
    let config = Config::parse("callsign = \"W1AW\"\n[transmit]\nenabled = true");
    Permit::new(&config.unwrap(), true).unwrap()
}

#[test]
fn a_lost_frame_is_no_success() {
    let permit = permit();
    // The queue holds 25 orders. With 24 frames the order to end is the one that is lost,
    // and with 25 the end marker.
    for frames in [23, 24, 25, 100] {
        let transmitter = Transmitter::new(&permit, Box::new(Pausing(false)));
        let result = send(&transmitter, frames, &Stop::default(), |n| {
            // Until the first one has been taken from the queue.
            if n == 1 {
                sleep(Duration::from_millis(50));
            }
        });
        let lost = match frames {
            23 => {
                assert_eq!(result, Ok(23));
                continue;
            }
            24 => "the next frame did not come",
            _ => "a frame was lost",
        };
        assert!(result.unwrap_err().contains(lost), "{frames}");
    }
}

/// Frames in the middle are lost, and all that comes after them arrives.
#[test]
fn a_gap_is_noticed_even_if_the_end_arrives() {
    let permit = permit();
    let transmitter = Transmitter::new(&permit, Box::new(Pausing(false)));
    let result = send(&transmitter, 60, &Stop::default(), |n| match n {
        1 => sleep(Duration::from_millis(50)),
        // The pause is over, and the queue is empty.
        35 => sleep(Duration::from_millis(300)),
        36.. => sleep(Duration::from_millis(5)),
        _ => {}
    });
    assert!(result.unwrap_err().contains("a frame was lost"));
}

/// Whatever the lengths, no 15 minutes have more than 10 of them on the air.
#[test]
fn the_pause_keeps_the_limit_from_start_to_start() {
    let check = |lengths: &mut dyn FnMut(usize) -> u64| {
        let (mut now, mut past) = (0.0, Vec::new());
        for n in 0..200 {
            let on = Duration::from_secs(lengths(n));
            past.push((now, now + on.as_secs_f64()));
            now += (on + rest::length(on)).as_secs_f64();
        }
        // The worst one begins or ends with a transmission.
        let (window, most) = (WINDOW.as_secs_f64(), MAX_ON_AIR.as_secs_f64());
        for &(start, end) in &past {
            for from in [start, end - window] {
                let part = |&(a, b): &(f64, f64)| (b.min(from + window) - a.max(from)).max(0.0);
                let on: f64 = past.iter().map(part).sum();
                assert!(on <= most, "{on} s");
            }
        }
    };
    // A little longer than the 180 s: the transmitter takes a moment to end.
    for seconds in 1..=185 {
        check(&mut |_| seconds);
        check(&mut |n| if n % 2 == 0 { seconds } else { 185 });
    }
    let mut seed = 1u64;
    for _ in 0..200 {
        check(&mut |_| {
            seed = seed.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1);
            1 + (seed >> 33) % 185
        });
    }
}

#[test]
fn the_pause_can_be_ended_and_says_how_long_is_left() {
    let said = RefCell::new(Vec::new());
    let say = |line| said.borrow_mut().push(line);
    let start = Instant::now();
    rest::rest(Duration::from_millis(400), || false, say);
    assert!(start.elapsed() >= Duration::from_millis(300));
    assert_eq!(said.borrow().len(), 1);
    rest::rest(Duration::from_secs(60), || true, say);
    let said = said.borrow();
    assert!(said[1].starts_with("waiting 45 s with the transmitter off"));
    assert!(said[2].contains("again in 45 s"), "{said:?}");
}
