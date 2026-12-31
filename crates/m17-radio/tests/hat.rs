//! The samples of the SX1255 board, with programs that stand in for `arecord` and `aplay`.
//! The wires need the board, or a Raspberry Pi's kernel.

#![cfg(not(target_arch = "arm"))]

#[path = "../src/fake_sx1255.rs"]
mod fake;

use m17_radio::hat::{Playback, Samples};
use num_complex::Complex32;
use std::{
    fs,
    path::{Path, PathBuf},
    process::Command,
    thread::sleep,
    time::{Duration, Instant},
};

const RATE: u32 = 125_000;
/// 40 ms.
const BLOCK: usize = 5000;

fn shell(script: &str) -> Samples {
    Samples::from_program(Command::new("sh").args(["-c", script])).unwrap()
}

/// Each test needs a name of its own.
fn file(name: &str) -> PathBuf {
    Path::new(env!("CARGO_TARGET_TMPDIR")).join(name)
}

#[test]
fn samples_arrive_in_order_and_whole() {
    // I counts up and Q down.
    let count = |n: usize| n as i32 * 65536;
    let bytes: Vec<u8> = (0..2 * BLOCK + 1234)
        .flat_map(|n| [count(n), -count(n)])
        .flat_map(i32::to_le_bytes)
        .collect();
    let path = file("samples.raw");
    fs::write(&path, bytes).unwrap();
    let mut samples = Samples::from_program(Command::new("cat").arg(&path)).unwrap();
    let mut iq = Vec::new();
    samples.read(&mut iq).unwrap();
    assert_eq!(iq.len(), BLOCK);
    samples.read(&mut iq).unwrap();
    assert_eq!(iq.len(), 2 * BLOCK);
    for (n, z) in iq.iter().enumerate() {
        let want = n as f32 / 32768.0;
        assert_eq!((z.re, z.im), (want, -want));
    }
    // What is left is no whole block.
    let error = samples.read(&mut iq).unwrap_err().to_string();
    assert_eq!(error, "arecord ended by itself");
    assert_eq!(iq.len(), 2 * BLOCK);
    assert!(samples.read(&mut iq).is_err());
}

/// What the real one says about a card that is not there.
#[test]
fn its_last_complaint_is_the_reason() {
    let mut samples = shell(
        "echo 'ALSA lib confmisc.c:165: Cannot get card index for SX1255' >&2
         echo 'arecord: main:850: audio open error: No such device' >&2; echo >&2; exit 1",
    );
    let error = samples.read(&mut Vec::new()).unwrap_err().to_string();
    assert_eq!(error, "arecord: main:850: audio open error: No such device");
}

#[test]
fn lost_samples_are_reported_once() {
    let mut samples = shell(
        "echo 'something else' >&2; echo 'overrun!!! (at least 21.700 ms long)' >&2
         exec cat /dev/zero",
    );
    let start = Instant::now();
    while !samples.overflowed() {
        assert!(start.elapsed() < Duration::from_secs(10));
        sleep(Duration::from_millis(5));
    }
    assert!(!samples.overflowed());
    // They keep coming.
    for _ in 0..100 {
        samples.read(&mut Vec::new()).unwrap();
    }
}

/// Samples as fast as the first, and what Linux counts as fast as the second.
fn counted(real: u32, count: u32) -> Samples {
    let samples = Samples::from_program(&mut fake::recorder(&[real])).unwrap();
    let ask = fake::counter(samples.id(), &[count]);
    samples.counted(ask)
}

/// With this computer's clock. It is not measured by when the samples come: more and more of
/// them may wait somewhere.
#[test]
fn it_is_measured_how_fast_samples_come() {
    std::thread::scope(|scope| {
        for (come, real) in [(RATE, RATE), (RATE, 128_000), (144_000, 144_000)] {
            scope.spawn(move || {
                let mut samples = counted(come, real);
                let start = Instant::now();
                let rate = loop {
                    samples.read(&mut Vec::new()).unwrap();
                    if let Some(rate) = samples.measured() {
                        break rate;
                    }
                };
                assert!(
                    (rate / f64::from(real) - 1.0).abs() < 0.005,
                    "{real}: {rate}"
                );
                assert!(start.elapsed() < Duration::from_secs(12));
                assert_eq!(samples.measured(), None);
            });
        }
    });
}

/// The crystal counts as the right one after two in a row that fit, so none may be left out.
#[test]
fn what_was_measured_is_kept_while_nobody_asks() {
    // The first rate lasts for 8 s.
    let samples = Samples::from_program(&mut fake::recorder(&[RATE])).unwrap();
    let ask = fake::counter(samples.id(), &[RATE, 144_000]);
    let mut samples = samples.counted(ask);
    sleep(Duration::from_secs(12));
    let mut near = || {
        let rate = samples.measured().expect("a second one is there");
        (rate / f64::from(RATE) - 1.0).abs() < 0.005
    };
    assert_eq!([near(), near()], [true, false]);
}

/// The samples of a card with the smallest buffer known, and where it says what was lost.
fn from_small_buffer(name: &str, rate: u32) -> (Samples, PathBuf) {
    let lost = file(name);
    let _ = fs::remove_file(&lost);
    let samples = Samples::from_program(&mut fake::small_recorder(rate, &lost)).unwrap();
    let ask = fake::small_counter(samples.id(), rate, &lost);
    (samples.counted(ask), lost)
}

/// The next result. Every 0.4 s something takes 150 ms, as the search for a lost signal may on
/// a slow computer. The buffer lasts for 33.
fn measure(samples: &mut Samples) -> f64 {
    let start = Instant::now();
    for n in 1.. {
        assert!(start.elapsed() < Duration::from_secs(40), "no result");
        samples.read(&mut Vec::new()).unwrap();
        if n % 10 == 0 {
            sleep(Duration::from_millis(150));
        }
        if let Some(rate) = samples.measured() {
            return rate;
        }
    }
    unreachable!()
}

#[test]
fn a_small_buffer_is_measured_while_we_are_busy_with_the_samples() {
    std::thread::scope(|scope| {
        for rate in [RATE, 128_000] {
            scope.spawn(move || {
                let (mut samples, _) = from_small_buffer(&format!("small-{rate}"), rate);
                let got = measure(&mut samples);
                assert!((got / f64::from(rate) - 1.0).abs() < 0.005, "{rate}: {got}");
            });
        }
    });
}

/// `arecord` stands still for longer than the buffer lasts.
#[test]
fn a_small_buffer_that_runs_over_is_told_and_measured_anew() {
    let (mut samples, lost) = from_small_buffer("small-lost", RATE);
    for _ in 0..50 {
        samples.read(&mut Vec::new()).unwrap();
    }
    let losses = || fs::read_to_string(&lost).map_or(0, |n| n.parse::<u32>().unwrap());
    let before = losses();
    let _ = samples.overflowed();
    let signal = |name: &str| {
        let kill = Command::new("kill")
            .args([name, &samples.id().to_string()])
            .status();
        assert!(kill.unwrap().success());
    };
    signal("-STOP");
    sleep(Duration::from_millis(100));
    signal("-CONT");
    let start = Instant::now();
    while losses() == before {
        assert!(start.elapsed() < Duration::from_secs(5), "nothing was lost");
        sleep(Duration::from_millis(5));
    }
    // Nothing from before counts.
    let _ = samples.measured();
    let start = Instant::now();
    let rate = measure(&mut samples);
    assert!((rate / f64::from(RATE) - 1.0).abs() < 0.005, "{rate}");
    assert!(start.elapsed() > Duration::from_millis(4500));
    assert!(samples.overflowed());
}

/// Samples that come as they should prove nothing then.
#[test]
fn without_a_count_of_our_own_program_nothing_is_measured() {
    std::thread::scope(|scope| {
        for case in 0..3 {
            scope.spawn(move || {
                let samples = Samples::from_program(&mut fake::recorder(&[RATE])).unwrap();
                let id = samples.id();
                let mut samples = match case {
                    0 => samples,
                    1 => samples.counted(fake::counter(id + 1, &[RATE])),
                    _ => samples.counted(Box::new(|_| Err(std::io::Error::other("gone")))),
                };
                for _ in 0..190 {
                    samples.read(&mut Vec::new()).unwrap();
                    assert_eq!(samples.measured(), None, "{case}");
                }
            });
        }
    });
}

/// It must not go on in the background, where it would keep the sound card.
#[test]
fn the_program_ends_with_it() {
    let path = file("pid");
    let _ = fs::remove_file(&path);
    let mut samples = shell(&format!(
        "echo $$ > '{0}.new'; mv '{0}.new' '{0}'; exec cat /dev/zero",
        path.display()
    ));
    samples.read(&mut Vec::new()).unwrap();
    let process = format!("/proc/{}", fs::read_to_string(&path).unwrap().trim());
    assert!(Path::new(&process).exists());
    // Its output is full by now, as nobody reads it.
    sleep(Duration::from_millis(100));
    drop(samples);
    assert!(!Path::new(&process).exists());
}

#[test]
fn silence_is_an_error_before_long() {
    let mut samples = shell("exec sleep 60");
    let start = Instant::now();
    let error = samples.read(&mut Vec::new()).unwrap_err().to_string();
    assert_eq!(error, "no samples come from the SX1255");
    assert!((2..10).contains(&start.elapsed().as_secs()));
}

/// If this program is killed, `aplay` has to end too: its input does.
#[test]
fn what_is_played_arrives_whole_and_then_it_ends() {
    let path = file("played.raw");
    let script = format!("exec cat >'{}'", path.display());
    let mut playback = Playback::to_program(Command::new("sh").args(["-c", &script])).unwrap();
    for n in 1..=20 {
        let z = Complex32::new(n as f32 / 32.0, 0.0);
        playback.write(&vec![z; BLOCK], &mut || Ok(())).unwrap();
    }
    playback.finish(&mut || Ok(())).unwrap();
    let bytes = fs::read(&path).unwrap();
    // 131 ms of silence first.
    assert_eq!(bytes.len(), (16_384 + 20 * BLOCK) * 8);
    assert!(bytes[..16_384 * 8].iter().all(|&b| b == 0));
    let mut iq = Vec::new();
    m17_radio::sx1255::unpack(&bytes[16_384 * 8..], &mut iq);
    for (n, block) in (1..).zip(iq.chunks(BLOCK)) {
        let want = 0.7 * n as f32 / 32.0;
        assert!(
            block
                .iter()
                .all(|z| (z.re - want).abs() < 1e-6 && z.im == 0.0)
        );
    }
}

#[test]
fn a_player_that_does_not_end_is_ended() {
    let path = file("player");
    let _ = fs::remove_file(&path);
    let script = format!(
        "echo $$ >'{0}.new'; mv '{0}.new' '{0}'; cat >/dev/null; exec sleep 60",
        path.display()
    );
    let playback = Playback::to_program(Command::new("sh").args(["-c", &script])).unwrap();
    let process = format!("/proc/{}", fs::read_to_string(&path).unwrap().trim());
    assert!(Path::new(&process).exists());
    let start = Instant::now();
    let error = playback.finish(&mut || Ok(())).unwrap_err().to_string();
    assert_eq!(error, "the SX1255 does not finish");
    assert!(start.elapsed() < Duration::from_secs(5));
    assert!(!Path::new(&process).exists());
}

#[test]
fn a_player_that_fails_at_the_end_is_an_error() {
    let script = "cat >/dev/null; echo 'aplay: xrun:1630: write error' >&2; exit 1";
    let playback = Playback::to_program(Command::new("sh").args(["-c", script])).unwrap();
    let error = playback.finish(&mut || Ok(())).unwrap_err().to_string();
    assert_eq!(error, "aplay: xrun:1630: write error");
}

/// The board's guard has to see that the hotspot lives, whatever `aplay` does.
#[test]
fn what_has_to_go_on_does_while_the_player_takes_nothing() {
    let lead = 16_384 * 8;
    let script = format!("head -c {lead} >/dev/null; sleep 0.3; cat >/dev/null; sleep 0.3");
    let mut playback = Playback::to_program(Command::new("sh").args(["-c", &script])).unwrap();
    let mut times = vec![Instant::now()];
    let mut tend = || {
        times.push(Instant::now());
        Ok(())
    };
    let start = Instant::now();
    for _ in 0..5 {
        playback
            .write(&vec![Complex32::default(); BLOCK], &mut tend)
            .unwrap();
    }
    let written = start.elapsed();
    playback.finish(&mut tend).unwrap();
    times.push(Instant::now());
    assert!(written > Duration::from_millis(200), "it did not wait");
    assert!(start.elapsed() > written + Duration::from_millis(250));
    let longest = times.windows(2).map(|t| t[1] - t[0]).max().unwrap();
    assert!(longest < Duration::from_millis(80), "{longest:?}");

    // What goes wrong there ends it.
    let script = "exec cat >/dev/null";
    let playback = Playback::to_program(Command::new("sh").args(["-c", script])).unwrap();
    let error = playback.finish(&mut || Err(std::io::Error::other("no line")));
    assert_eq!(error.unwrap_err().to_string(), "no line");
}

/// The pipe may take all of the first samples before the sound card is open.
#[test]
fn a_player_that_opens_no_sound_card_says_why() {
    let settings = file("hw_params");
    fs::write(&settings, "closed\n").unwrap();
    let lead = 16_384 * 8;
    let script =
        format!("head -c {lead} >/dev/null; sleep 0.1; echo 'audio open error' >&2; exit 1");
    let mut playback = Playback::to_program(Command::new("sh").args(["-c", &script])).unwrap();
    let start = Instant::now();
    let error = playback.buffer(&settings).unwrap_err().to_string();
    assert_eq!(error, "audio open error");
    assert!(start.elapsed() < Duration::from_millis(400));

    // One that hangs does not hold anything up for long.
    let script = "cat >/dev/null; exec sleep 60";
    let mut playback = Playback::to_program(Command::new("sh").args(["-c", script])).unwrap();
    let start = Instant::now();
    let error = playback.buffer(&settings).unwrap_err().to_string();
    assert!(error.starts_with("Linux does not say"), "{error}");
    assert!((400..800).contains(&start.elapsed().as_millis()));
    // As Linux has it.
    let text = "access: MMAP_INTERLEAVED\nformat: S32_LE\nsubformat: STD\nchannels: 2\n\
                rate: 48000 (48000/1)\nperiod_size: 1024\nbuffer_size: 16384\n";
    fs::write(&settings, text).unwrap();
    assert_eq!(playback.buffer(&settings).unwrap(), 16_384);
}
