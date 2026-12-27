//! How much of one processor core the signal processing needs. Run it on the
//! board. It only calculates, and uses no radio.
//!
//! cargo run --release -p m17-radio --example load

use m17_phy::{Complex32, IQ_RATE, mixer::Mixer, rx::Receiver, tx};
use m17_radio::{file::write_cs16, sim::Rng};
use m17_sys::{Lsf, TYPE_VOICE_STREAM};
use std::{hint::black_box, time::Instant};

/// 40 ms at `IQ_RATE`.
const BLOCK: usize = 15_360;
const SECONDS: usize = 5;

fn main() {
    let lsf = Lsf::new("N0CALL", "@ALL", TYPE_VOICE_STREAM).unwrap();
    let payloads = vec![[0x5A; 16]; SECONDS * 25 - 3];
    let symbols = tx::voice_symbols(&lsf, &payloads).unwrap();

    let mut modulator = tx::Modulator::default();
    let (mut signal, mut iq, mut bytes) = (Vec::new(), Vec::new(), Vec::new());
    let mut worst = 0.0f64;
    let start = Instant::now();
    for frame in symbols.chunks(192) {
        let frame_start = Instant::now();
        iq.clear();
        bytes.clear();
        modulator.modulate(frame, &mut iq);
        write_cs16(&mut bytes, &iq).unwrap();
        black_box(&bytes);
        worst = worst.max(frame_start.elapsed().as_secs_f64());
        signal.extend_from_slice(&iq);
    }
    report("transmit", start, worst);

    // Shifted by 100 kHz, as the Pluto delivers it, with a little noise.
    Mixer::new(-100_000.0, IQ_RATE.into()).process(&mut signal);
    let mut rng = Rng(1);
    let mut noise = || (rng.next_u64() >> 40) as f32 / (1u64 << 24) as f32 - 0.5;
    let noisy =
        |z: &Complex32, n: &mut dyn FnMut() -> f32| z * 0.1 + Complex32::new(n(), n()) * 0.02;
    let signal: Vec<_> = signal.iter().map(|z| noisy(z, &mut noise)).collect();
    let empty: Vec<_> = signal
        .iter()
        .map(|_| Complex32::new(noise(), noise()) * 0.02)
        .collect();
    for (name, input) in [("receive, signal", &signal), ("receive, empty", &empty)] {
        let mut mixer = Mixer::new(100_000.0, IQ_RATE.into());
        let (mut receiver, mut events) = (Receiver::default(), Vec::new());
        let mut worst = 0.0f64;
        let start = Instant::now();
        for block in input.chunks(BLOCK) {
            let block_start = Instant::now();
            iq.clear();
            iq.extend_from_slice(block);
            mixer.process(&mut iq);
            receiver.process(&iq, &mut events);
            worst = worst.max(block_start.elapsed().as_secs_f64());
        }
        report(name, start, worst);
        println!("  {} events", events.len());
    }
}

fn report(name: &str, start: Instant, worst: f64) {
    let share = start.elapsed().as_secs_f64() / SECONDS as f64;
    println!(
        "{name}: {:.1}% of real time, slowest 40 ms block {:.1} ms",
        share * 100.0,
        worst * 1e3
    );
}
