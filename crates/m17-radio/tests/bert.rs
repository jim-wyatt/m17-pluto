//! The bit error rate test through the simulated channel: what is counted is what
//! was wrong.

use m17_phy::{
    Complex32, IQ_RATE,
    bert::{Checker, Event, Frame, Prbs9, Receiver},
    resample::Resampler,
    tx::{Modulator, bert_symbols},
};
use m17_radio::sim::Channel;
use m17_sys::{BERT_BITS, BertContents, FRAME_SYMBOLS};

const FRAME: usize = FRAME_SYMBOLS * 80;

fn channel(snr_db: Option<f64>) -> Channel {
    Channel {
        sample_rate: IQ_RATE.into(),
        snr_db,
        frequency_error_hz: 0.0,
        clock_error_ppm: 0.0,
        seed: 7,
    }
}

fn transmission(frames: usize) -> Vec<Complex32> {
    let (mut iq, mut modulator) = (Vec::new(), Modulator::default());
    modulator.modulate(&bert_symbols(frames), &mut iq);
    modulator.flush(&mut iq);
    // The end marker is only looked at when all of it has arrived.
    iq.extend(vec![Complex32::default(); FRAME]);
    iq
}

fn receive(iq: &[Complex32], block: usize) -> Vec<Event> {
    let (mut receiver, mut events) = (Receiver::default(), Vec::new());
    let blocks = iq.chunks(block);
    blocks.for_each(|b| receiver.process(b, &mut events));
    events
}

fn frames(events: &[Event]) -> Vec<Frame> {
    let frame = |e: &Event| match e {
        Event::Frame(frame) => Some(*frame),
        _ => None,
    };
    events.iter().filter_map(frame).collect()
}

fn sent(count: usize) -> Vec<BertContents> {
    let mut sequence = Prbs9::default();
    (0..count).map(|_| sequence.contents()).collect()
}

fn wrong(a: &BertContents, b: &BertContents) -> u64 {
    let bits = a.iter().zip(b).map(|(a, b)| (a ^ b).count_ones());
    bits.sum::<u32>().into()
}

#[test]
fn nothing_is_wrong_with_carrier_and_clock_errors() {
    for (frequency_error_hz, clock_error_ppm) in [(0.0, 0.0), (1000.0, 100.0), (-1000.0, -100.0)] {
        let channel = Channel {
            frequency_error_hz,
            clock_error_ppm,
            ..channel(Some(20.0))
        };
        let events = receive(&channel.apply(&transmission(100)), 4096);
        assert_eq!(events.first(), Some(&Event::Start));
        assert_eq!(events.last(), Some(&Event::End { timed_out: false }));
        assert_eq!(events.len(), 102);
        let mut checker = Checker::default();
        for (frame, sent) in frames(&events).iter().zip(sent(100)) {
            assert_eq!(frame.contents, sent);
            assert!(frame.synced);
            let error = f64::from(frame.signal.offset_hz) - frequency_error_hz;
            assert!(error.abs() < 60.0, "{error} Hz");
            checker.frame(&frame.contents);
        }
        assert_eq!((checker.errors, checker.lost), (0, 0));
        assert_eq!(checker.bits, 100 * BERT_BITS as u64 - 18);
    }
}

/// The bits that are wrong, compared with what was sent, and what is counted without
/// knowing that.
fn count(snr_db: f64, count: usize) -> (u64, Checker) {
    let channel = Channel {
        seed: 5,
        ..channel(Some(snr_db))
    };
    let events = receive(&channel.apply(&transmission(count)), 4096);
    assert_eq!(events.last(), Some(&Event::End { timed_out: false }));
    let frames = frames(&events);
    // It begins with a frame that is good enough, and leaves none out after that.
    let skipped = count - frames.len();
    assert!(skipped < 5, "{skipped}");
    let (mut errors, mut checker) = (0, Checker::default());
    for (frame, sent) in frames.iter().zip(&sent(count)[skipped..]) {
        errors += wrong(&frame.contents, sent);
        checker.frame(&frame.contents);
    }
    (errors, checker)
}

#[test]
fn counts_what_is_wrong() {
    let (errors, checker) = count(8.0, 1500);
    assert!(errors > 10, "{errors}");
    assert_eq!((checker.errors, checker.lost), (errors, 0));
}

/// Errors come in bursts, and in a bad one the specification has the receiver stop
/// counting. So it says too little about a bad signal, but no nonsense.
#[test]
fn counts_too_little_when_it_is_bad() {
    let (errors, checker) = count(5.0, 1000);
    assert!(checker.lost > 5, "{}", checker.lost);
    let share = checker.errors as f64 / errors as f64;
    assert!((0.4..1.0).contains(&share), "{share}");
}

#[test]
fn the_size_of_the_blocks_does_not_matter() {
    let iq = channel(Some(7.0)).apply(&transmission(40));
    let all = receive(&iq, iq.len());
    assert!(all.len() > 30);
    for block in [1, 77, 15_360] {
        assert_eq!(receive(&iq, block), all, "{block}");
    }
}

/// Four frames without a signal: they are part of the test and count as errors.
/// A long gap ends it, and what comes after is found again.
#[test]
fn a_gap_counts_and_a_loss_does_not() {
    let clean = transmission(40);
    let noise = |iq: &mut [Complex32]| {
        let other = channel(Some(-20.0)).apply(&vec![Complex32::default(); iq.len() + 1]);
        iq.copy_from_slice(&other[..iq.len()]);
    };
    let mut iq = clean.clone();
    noise(&mut iq[FRAME * 11..FRAME * 15]);
    let events = receive(&iq, 4096);
    let got = frames(&events);
    assert_eq!((events.len(), got.len()), (42, 40));
    assert!(got[..10].iter().chain(&got[14..]).all(|f| f.synced));
    assert!(got[10..14].iter().any(|f| !f.synced));

    let mut iq = clean;
    noise(&mut iq[FRAME * 11..FRAME * 21]);
    let events = receive(&iq, 4096);
    let lost = events
        .iter()
        .position(|e| *e == Event::End { timed_out: true });
    let lost = lost.unwrap();
    // Nothing of the noise is delivered.
    assert_eq!(frames(&events[..lost]).len(), 10);
    assert_eq!(events[lost + 1], Event::Start);
    assert_eq!(frames(&events[lost..]).len(), 20);
    assert_eq!(events.last(), Some(&Event::End { timed_out: false }));
}

/// The carrier drifts, and a frame without a sync word needs to know where it is. The
/// next test is somewhere else.
#[test]
fn follows_the_carrier() {
    let mut symbols = bert_symbols(60);
    for frame in [1, 55] {
        let sync = &mut symbols[FRAME_SYMBOLS * (frame + 1)..][..8];
        sync.copy_from_slice(&[3, -3, -3, 3, -3, -3, 3, -3]);
    }
    let mut modulator = Modulator::default();
    let mut iq = Vec::new();
    modulator.modulate(&symbols, &mut iq);
    iq.extend(vec![Complex32::default(); FRAME]);
    let first = iq.len();
    iq.extend(transmission(10));
    let mut turns = 0.0f64;
    for (i, z) in iq.iter_mut().enumerate() {
        let hz = if i < first {
            -1000.0 + 3400.0 * i as f64 / first as f64
        } else {
            -2400.0
        };
        turns = (turns + hz / f64::from(IQ_RATE)).fract();
        *z *= Complex32::from_polar(1.0, (turns * std::f64::consts::TAU) as f32);
    }
    let got = frames(&receive(&channel(Some(14.0)).apply(&iq), 4096));
    let unsynced: Vec<_> = (0..got.len()).filter(|i| !got[*i].synced).collect();
    assert_eq!(unsynced, [1, 55]);
    let contents: Vec<_> = got.iter().map(|f| f.contents).collect();
    assert_eq!(contents, [sent(60), sent(10)].concat());
}

/// It goes on while the receiver starts, and stops without an end marker.
#[test]
fn joins_late_and_notices_a_loss() {
    let iq = &transmission(30)[FRAME * 5 + 1234..FRAME * 25];
    let mut iq = iq.to_vec();
    iq.extend(vec![Complex32::default(); 10 * FRAME]);
    let events = receive(&channel(Some(15.0)).apply(&iq), 4096);
    let got = frames(&events);
    assert_eq!(got[0].contents, sent(30)[5]);
    assert_eq!(got.len(), 19);
    assert_eq!(events.last(), Some(&Event::End { timed_out: true }));
}

#[test]
fn noise_is_no_test() {
    let iq = channel(Some(0.0)).apply(&vec![Complex32::default(); 30 * IQ_RATE as usize]);
    assert_eq!(receive(&iq, 1 << 16), []);
}

/// See tests/data/README.md.
#[test]
fn receives_another_implementation() {
    const HZ: f32 = 0.1134;
    let baseband = include_bytes!("data/mobilinkd_bert_48k.s16");
    let mut phase = 0.0;
    let iq = baseband.as_chunks().0.iter().map(|b| {
        let hz = f32::from(i16::from_le_bytes(*b)) * HZ;
        phase = (phase + std::f32::consts::TAU * hz / 48_000.0) % std::f32::consts::TAU;
        Complex32::from_polar(1.0, phase)
    });
    let mut out = Vec::new();
    Resampler::new(48_000, IQ_RATE as u32).process(&iq.collect::<Vec<_>>(), &mut out);
    let frames = frames(&receive(&out, 4096));
    // The recording stops within the last one.
    assert_eq!(frames.len(), 47);
    let mut checker = Checker::default();
    for (frame, sent) in frames.iter().zip(sent(47)) {
        assert_eq!(frame.contents, sent);
        assert!((frame.signal.deviation_hz - 2400.0).abs() < 50.0);
        checker.frame(&frame.contents);
    }
    assert_eq!((checker.errors, checker.lost), (0, 0));
}
