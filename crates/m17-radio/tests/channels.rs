//! Where the signal is, whatever is set: on the hotspot's channels, and clear of the
//! national calling frequency. Both radios are pretended ones, and what counts is the
//! frequency that they were tuned to.

#![cfg(not(target_arch = "arm"))]

#[path = "../src/fake.rs"]
mod fake;
#[path = "../src/fake_sx1255.rs"]
mod fake_sx1255;

use m17_phy::{Complex32, IQ_RATE, tx::Modulator, tx::voice_symbols};
use m17_radio::{
    pluto::{self, CHANNELS_HZ, Pluto},
    sx1255::{self, Bus, Gain, Sx1255},
    watchdog::{PAUSE, Watchdog},
};
use m17_sys::{Lsf, TYPE_VOICE_STREAM};
use std::f64::consts::TAU;

/// 99 % of the power is within this, half of it to each side.
const WIDTH_HZ: f64 = 9_000.0;
/// The national digital calling frequency, and how far to stay away from it.
const CALLING_HZ: f64 = 441e6;
const CLEAR_HZ: f64 = 5_000.0;

/// From the most negative to the most positive.
fn corrections(most: f64) -> impl Iterator<Item = f64> {
    (-20..=20).map(move |n| f64::from(n) / 20.0 * most)
}

fn assert_clear(hz: f64, what: &str) {
    let gap = (hz - CALLING_HZ).abs() - WIDTH_HZ / 2.0;
    assert!(
        gap > CLEAR_HZ,
        "{what}: {gap} Hz from the calling frequency"
    );
}

/// The width that the other tests count with is that of our signal.
#[test]
fn the_signal_is_as_narrow_as_assumed() {
    let lsf = Lsf::new("N0CALL", "@ALL", TYPE_VOICE_STREAM).unwrap();
    // Anything but the same over and over.
    let mut seed = 1u32;
    let payloads: Vec<[u8; 16]> = (0..60)
        .map(|_| {
            std::array::from_fn(|_| {
                seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                (seed >> 24) as u8
            })
        })
        .collect();
    let mut iq = Vec::new();
    let symbols = voice_symbols(&lsf, &payloads).unwrap();
    Modulator::default().modulate(&symbols, &mut iq);
    // At 48 kS/s: hardly anything is outside of that.
    let iq: Vec<Complex32> = iq.into_iter().step_by(8).collect();
    let rate = f64::from(IQ_RATE) / 8.0;

    // The spectrum, in steps of 47 Hz, from pieces with soft edges.
    const N: usize = 1024;
    let turn: Vec<(f64, f64)> = (0..N)
        .map(|n| (TAU * n as f64 / N as f64).sin_cos())
        .collect();
    let mut power = vec![0.0; N];
    for piece in iq.as_chunks::<N>().0 {
        for (k, power) in power.iter_mut().enumerate() {
            let (mut re, mut im) = (0.0, 0.0);
            for (n, z) in piece.iter().enumerate() {
                let edge = 0.5 - 0.5 * turn[n].1;
                let (sin, cos) = turn[k * n % N];
                let (i, q) = (f64::from(z.re) * edge, f64::from(z.im) * edge);
                re += i * cos + q * sin;
                im += q * cos - i * sin;
            }
            *power += re * re + im * im;
        }
    }
    let all: f64 = power.iter().sum();
    let within = |hz: f64| {
        let far = |k: usize| k.min(N - k) as f64 * rate / N as f64;
        let near = power.iter().enumerate().filter(|(k, _)| far(*k) <= hz);
        near.map(|(_, p)| p).sum::<f64>() / all
    };
    assert!(within(WIDTH_HZ / 2.0) >= 0.99, "{}", within(WIDTH_HZ / 2.0));
    // It is no guess that would do for anything.
    assert!(within(WIDTH_HZ / 2.0 - 200.0) < 0.99);
}

fn sx1255_sends_on(channel_hz: u32, ppm: f64) -> std::io::Result<f64> {
    let wires = fake_sx1255::Wires::new(|_| {});
    let mut chip = Sx1255::new(wires.clone())?;
    chip.receive(&sx1255::Settings {
        channel_hz: 441.15e6,
        ppm: 0.0,
        gain: Gain::default(),
    })?;
    let rate = wires.chip().rate();
    chip.clocked(rate.into());
    chip.clocked(rate.into());
    let sent = send(&wires, &mut chip, channel_hz, ppm);
    assert_eq!(wires.chip().mistakes, [] as [String; 0]);
    assert_eq!(sent.is_ok(), !wires.chip().aired.is_empty());
    sent
}

fn send(
    wires: &fake_sx1255::Wires,
    chip: &mut Sx1255<impl Bus>,
    channel_hz: u32,
    ppm: f64,
) -> std::io::Result<f64> {
    let fine = sx1255::TxSettings {
        channel_hz: 441_150_000,
        ppm: 0.0,
        gain_db: -30.0,
    };
    chip.leave_to_watchdog(&fine)?;
    let (mut watchdog, mut beside) = (Watchdog::default(), wires.beside());
    for n in 0..5 {
        watchdog.look(&mut beside, PAUSE * n, None);
    }
    let proof = chip.watched()?.expect("the watchdog acts");
    let settings = sx1255::TxSettings {
        channel_hz,
        ppm,
        ..fine
    };
    chip.transmit(&settings, proof)?;
    Ok(wires.chip().tx_hz())
}

#[test]
fn an_sx1255_stays_inside_its_own_channel() {
    for channel_hz in CHANNELS_HZ {
        for ppm in corrections(sx1255::MAX_PPM) {
            let set_hz = sx1255_sends_on(channel_hz, ppm).unwrap();
            // The oscillator of M17's board is good to half a part per million.
            for off in [-0.5, 0.0, 0.5] {
                let hz = set_hz * (1.0 + off * 1e-6);
                let what = format!("{channel_hz} Hz, {ppm} ppm");
                assert_clear(hz, &what);
                let edge = (hz - f64::from(channel_hz)).abs() + WIDTH_HZ / 2.0;
                assert!(edge < 12_500.0 / 2.0, "{what}: {edge} Hz");
            }
        }
        for ppm in [-3.01, 3.01, 20.0, -56.7, 200.0, f64::NAN] {
            let error = sx1255_sends_on(channel_hz, ppm).unwrap_err().to_string();
            assert!(error.contains("ppm"), "{error}");
        }
    }
}

fn pluto_sends_on(channel_hz: u32, ppm: f64) -> iio::Result<f64> {
    let fake = fake::Fake::new(1);
    let pluto = Pluto::new(fake.clone())?;
    let fine = pluto::TxSettings {
        channel_hz: 441_150_000,
        ppm: 0.0,
        gain_db: -40.0,
    };
    let proof = pluto.check_watchdog(&fine)?;
    let settings = pluto::TxSettings {
        channel_hz,
        ppm,
        ..fine
    };
    let sent = pluto.transmit(&settings, proof).map(drop);
    let board = fake.board();
    assert_eq!(board.mistakes, [] as [String; 0]);
    assert_eq!(sent.is_ok(), !board.on_air.is_empty());
    sent.map(|()| board.on_air[0].0)
}

/// As far as the setting goes. A crystal that is off, too, and the other way than the setting
/// says, adds to it: nothing here can know that.
#[test]
fn a_pluto_stays_clear_of_the_calling_frequency() {
    for channel_hz in CHANNELS_HZ {
        for ppm in corrections(pluto::MAX_PPM) {
            let hz = pluto_sends_on(channel_hz, ppm).unwrap();
            assert_clear(hz, &format!("{channel_hz} Hz, {ppm} ppm"));
            // Set right, it is where it should be.
            let real = hz * (1.0 - ppm * 1e-6);
            assert!((real - f64::from(channel_hz)).abs() < 3.0, "{real}");
        }
        for ppm in [-25.1, 25.1, -56.7, 200.0, f64::NAN] {
            let error = pluto_sends_on(channel_hz, ppm).unwrap_err().to_string();
            assert!(error.contains("ppm"), "{error}");
        }
    }
}
