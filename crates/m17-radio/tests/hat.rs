//! The samples of the SX1255 board, with programs that stand in for `arecord` and `aplay`.
//! The wires need the board, or a Raspberry Pi's kernel.

#![cfg(not(target_arch = "arm"))]

use m17_radio::hat::{Playback, Samples};
use num_complex::Complex32;
use std::{
    fs,
    path::{Path, PathBuf},
    process::Command,
    thread::sleep,
    time::{Duration, Instant},
};

/// 40 ms at 125 kS/s.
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
        playback.write(&vec![z; BLOCK]).unwrap();
    }
    playback.finish().unwrap();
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
    let error = playback.finish().unwrap_err().to_string();
    assert_eq!(error, "the SX1255 does not finish");
    assert!(start.elapsed() < Duration::from_secs(5));
    assert!(!Path::new(&process).exists());
}

#[test]
fn a_player_that_fails_at_the_end_is_an_error() {
    let script = "cat >/dev/null; echo 'aplay: xrun:1630: write error' >&2; exit 1";
    let playback = Playback::to_program(Command::new("sh").args(["-c", script])).unwrap();
    let error = playback.finish().unwrap_err().to_string();
    assert_eq!(error, "aplay: xrun:1630: write error");
}
