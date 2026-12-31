//! The receiver and the transmitter at 125 and 48 kS/s, against what the resampler makes
//! of the same samples for 384 kS/s.

use m17_phy::{Complex32, IqRate, mixer::Mixer, resample::Resampler, rx::Event, rx::Receiver, tx};
use m17_radio::{
    file::{self, Format},
    sim::{Channel, Rng},
};
use m17_sys::{Lsf, TYPE_VOICE_STREAM};
use std::f64::consts::TAU;

const RATE: u32 = 125_000;

fn resampled(iq: &[Complex32], from: u32, to: u32) -> Vec<Complex32> {
    let mut out = Vec::new();
    Resampler::new(from, to).process(iq, &mut out);
    out
}

fn payloads(count: usize, seed: u64) -> Vec<[u8; 16]> {
    let mut rng = Rng(seed);
    let half = |rng: &mut Rng| u128::from(rng.next_u64());
    (0..count)
        .map(|_| (half(&mut rng) << 64 | half(&mut rng)).to_be_bytes())
        .collect()
}

fn symbols(payloads: &[[u8; 16]]) -> Vec<i8> {
    let lsf = Lsf::new("N0CALL", "@ALL", TYPE_VOICE_STREAM).unwrap();
    tx::voice_symbols(&lsf, payloads).unwrap()
}

/// At 125 kS/s by way of the resampler, without the filter that is tested.
fn sent(payloads: &[[u8; 16]]) -> Vec<Complex32> {
    let (mut modulator, mut iq) = (tx::Modulator::default(), Vec::new());
    modulator.modulate(&symbols(payloads), &mut iq);
    modulator.flush(&mut iq);
    iq.resize(iq.len() + 4_000, Complex32::default());
    resampled(&iq, 384_000, RATE)
}

fn received(iq: &[Complex32], rate: IqRate) -> Vec<Event> {
    let mut events = Vec::new();
    Receiver::new(rate).process(iq, &mut events);
    events
}

fn lost(events: &[Event], payloads: &[[u8; 16]]) -> usize {
    let arrived = |i: usize| {
        events.iter().any(|event| {
            matches!(event, Event::Frame { frame, .. }
                if usize::from(frame.frame_number & 0x7FFF) == i && frame.payload == payloads[i])
        })
    };
    (0..payloads.len()).filter(|&i| !arrived(i)).count()
}

fn channel(snr_db: f64, frequency_error_hz: f64, clock_error_ppm: f64) -> Channel {
    Channel {
        sample_rate: RATE.into(),
        snr_db: Some(snr_db),
        frequency_error_hz,
        clock_error_ppm,
        seed: 1,
    }
}

/// See tests/data/README.md for where it came from.
#[test]
fn decodes_another_implementation() {
    let bytes = include_bytes!("data/jancona_voice_125k.cs16");
    let iq = file::read(&mut bytes.as_slice(), Format::Cs16, usize::MAX / 8).unwrap();
    let data: Vec<_> = (0..20)
        .map(|i| std::array::from_fn(|j| (16 * i + j) as u8))
        .collect();
    // It was made at 125 kS/s.
    let low = resampled(&iq, RATE, 48_000);
    for (rate, iq) in [(IqRate::K48, &low), (IqRate::K125, &iq)] {
        let events = received(iq, rate);
        assert_eq!(events.len(), 22, "{rate:?}");
        assert!(matches!(&events[0], Event::Lsf(lsf) if lsf.src() == "N0CALL"));
        assert_eq!(lost(&events, &data), 0, "{rate:?}");
        assert_eq!(events[21], Event::End { timed_out: false });
    }
}

#[test]
fn loses_no_more_than_with_the_resampler() {
    let data = payloads(200, 1);
    let iq = sent(&data);
    for (snr, hz, ppm, limit) in [
        (16.0, 0.0, 0.0, 0),
        (12.0, 2_400.0, 100.0, 0),
        (12.0, -2_400.0, -100.0, 0),
        (7.0, 1_000.0, 100.0, 6),
        (7.0, -1_000.0, -100.0, 6),
    ] {
        let iq = channel(snr, hz, ppm).apply(&iq);
        let new = lost(&received(&iq, IqRate::K125), &data);
        let old = received(&resampled(&iq, RATE, 384_000), IqRate::K384);
        let old = lost(&old, &data);
        assert!(new <= old + 2, "{snr} dB, {hz} Hz: {new}, not {old}");
        assert!(new <= limit, "{snr} dB, {hz} Hz: {new}");
    }
}

/// One and two channels away, and where it would fold onto the channel: near 48 kHz, and,
/// as the samples repeat every 125 kHz, also near 19, 29 and 58. In the channels next to it
/// the neighbour's own spectrum sets the limit.
#[test]
fn a_strong_neighbour_does_no_harm() {
    let data = payloads(40, 2);
    let iq = channel(15.0, 0.0, 0.0).apply(&sent(&data));
    let neighbour = sent(&payloads(45, 3));
    for (hz, db) in [
        (12_500.0, 25.0),
        (-12_500.0, 25.0),
        (25_000.0, 60.0),
        (-25_000.0, 60.0),
        (19_000.0, 55.0),
        (-29_000.0, 70.0),
        (40_000.0, 90.0),
        (46_000.0, 90.0),
        (48_000.0, 90.0),
        (-50_000.0, 90.0),
        (58_000.0, 90.0),
    ] {
        let mut other = neighbour[1_000..].to_vec();
        Mixer::new(-hz, RATE.into()).process(&mut other);
        let gain = 10f32.powf(db / 20.0);
        let both: Vec<_> = iq.iter().zip(&other).map(|(a, b)| a + b * gain).collect();
        let events = received(&both, IqRate::K125);
        assert_eq!(lost(&events, &data), 0, "{db} dB at {hz} Hz");
    }
}

#[test]
fn block_size_does_not_change_the_result() {
    let data = payloads(20, 4);
    let iq = channel(9.0, 700.0, 50.0).apply(&sent(&data));
    let whole = received(&iq, IqRate::K125);
    assert!(whole.len() > 15);
    for block in [1, 7, 125, 4_999, 5_000] {
        let (mut receiver, mut events) = (Receiver::new(IqRate::K125), Vec::new());
        iq.chunks(block)
            .for_each(|iq| receiver.process(iq, &mut events));
        assert_eq!(events, whole, "block {block}");
    }

    let symbols = symbols(&data);
    let mut whole = Vec::new();
    tx::Modulator::new(IqRate::K125).modulate(&symbols, &mut whole);
    assert_eq!(whole.len(), symbols.len() / 192 * 5_000);
    for block in [1, 7, 24, 192] {
        let (mut modulator, mut parts) = (tx::Modulator::new(IqRate::K125), Vec::new());
        symbols
            .chunks(block)
            .for_each(|symbols| modulator.modulate(symbols, &mut parts));
        assert_eq!(parts, whole, "{block} symbols");
    }
}

/// A symbol is no whole number of samples, but a frame is.
#[test]
fn frames_come_in_time_and_with_the_right_carrier() {
    let data = payloads(200, 7);
    let iq = channel(20.0, -1_300.0, 0.0).apply(&sent(&data));
    let (mut receiver, mut events, mut came) = (Receiver::new(IqRate::K125), vec![], vec![]);
    // As often as it looks whether there is a frame.
    for (n, block) in iq.chunks(125).enumerate() {
        receiver.process(block, &mut events);
        came.resize(events.len(), n * 125);
    }
    assert_eq!(events.len(), 202);
    assert_eq!(events[201], Event::End { timed_out: false });
    for (i, event) in events[1..201].iter().enumerate() {
        let late = came[1 + i].abs_diff(came[1] + i * 5_000);
        assert!(late <= 125, "frame {i} is off by {late} samples");
        let Event::Frame { signal, .. } = event else {
            panic!("{event:?}")
        };
        let error = signal.offset_hz + 1_300.0;
        assert!(error.abs() < 20.0, "frame {i}: {error} Hz");
    }
}

#[test]
fn damaged_samples_do_no_lasting_harm() {
    let data = payloads(10, 5);
    let iq = sent(&data);
    for rate in [IqRate::K48, IqRate::K125] {
        let mut receiver = Receiver::new(rate);
        let bad = [f32::NAN, f32::INFINITY, f32::NEG_INFINITY, f32::MAX];
        let bad: Vec<_> = (0..200)
            .map(|n| Complex32::new(bad[n % 4], bad[n / 4 % 4]))
            .collect();
        let mut events = Vec::new();
        receiver.process(&bad, &mut events);
        receiver.process(&resampled(&iq, RATE, rate.hz() as u32), &mut events);
        assert_eq!(lost(&events, &data), 0, "{rate:?}");
        assert!(matches!(events[0], Event::Lsf(_)), "{rate:?}");
    }
}

/// Power between the two distances from the middle, in dB of all.
fn beside(iq: &[Complex32], from_hz: f64, to_hz: f64) -> f64 {
    const N: usize = 1024;
    let turn: Vec<_> = (0..N)
        .map(|n| (TAU * n as f64 / N as f64).sin_cos())
        .collect();
    let (mut some, mut all) = (0.0, 0.0);
    for piece in iq[10_000..].as_chunks::<N>().0.iter().take(40) {
        for k in 0..N {
            let (mut re, mut im) = (0.0, 0.0);
            for (n, z) in piece.iter().enumerate() {
                // Blackman-Harris: what it lets through elsewhere is 92 dB down.
                let cos = |times: usize| turn[n * times % N].1;
                let edge = 0.35875 - 0.48829 * cos(1) + 0.14128 * cos(2) - 0.01168 * cos(3);
                let (sin, cos) = turn[k * n % N];
                let (i, q) = (f64::from(z.re) * edge, f64::from(z.im) * edge);
                re += i * cos + q * sin;
                im += q * cos - i * sin;
            }
            let power = re * re + im * im;
            all += power;
            let hz = k.min(N - k) as f64 * f64::from(RATE) / N as f64;
            if (from_hz..to_hz).contains(&hz) {
                some += power;
            }
        }
    }
    10.0 * (some / all).log10()
}

#[test]
fn transmits_the_same_spectrum_as_the_resampler() {
    let data = payloads(40, 6);
    let old = sent(&data);
    let mut new = Vec::new();
    tx::Modulator::new(IqRate::K125).modulate(&symbols(&data), &mut new);
    assert!(new.iter().all(|z| (z.norm() - 1.0).abs() < 1e-4));
    // The channel and the two beside it.
    for (from, to) in [(0.0, 2_000.0), (4_500.0, 6_250.0), (8_000.0, 17_000.0)] {
        let (old, new) = (beside(&old, from, to), beside(&new, from, to));
        assert!((old - new).abs() < 0.2, "{from} Hz: {new} dB, not {old}");
    }
    // The first image of the baseband is there, and the second folds onto it.
    let image = beside(&new, 40_000.0, 56_000.0);
    assert!(image < -105.0, "{image} dB");
}
