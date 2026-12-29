//! Milestone 1: libm17 frame -> IQ -> our receiver -> the same frame.

use m17_phy::{Complex32, IQ_RATE, rx::Event, rx::Receiver, tx};
use m17_radio::sim::{Channel, Rng};
use m17_sys::{Lsf, TYPE_VOICE_STREAM};

const CLEAN: Channel = Channel {
    sample_rate: IQ_RATE as f64,
    snr_db: None,
    frequency_error_hz: 0.0,
    clock_error_ppm: 0.0,
    seed: 1,
};

fn payloads(count: usize, seed: u64) -> Vec<[u8; 16]> {
    let mut rng = Rng(seed);
    (0..count)
        .map(|_| (u128::from(rng.next_u64()) << 64 | u128::from(rng.next_u64())).to_be_bytes())
        .collect()
}

fn lsf() -> Lsf {
    Lsf::new("AB1CD", "@ALL", TYPE_VOICE_STREAM).unwrap()
}

fn transmission(data: &[[u8; 16]]) -> Vec<Complex32> {
    let mut iq = Vec::new();
    let mut modulator = tx::Modulator::default();
    modulator.modulate(&tx::voice_symbols(&lsf(), data).unwrap(), &mut iq);
    modulator.flush(&mut iq);
    iq
}

fn receive(iq: &[Complex32], block: usize) -> Vec<Event> {
    let (mut rx, mut events) = (Receiver::default(), Vec::new());
    iq.chunks(block).for_each(|b| rx.process(b, &mut events));
    events
}

/// The exact events a perfect reception from frame `from` onwards gives.
fn expect_exact(events: &[Event], data: &[[u8; 16]]) {
    assert_eq!(events.len(), data.len() + 2);
    assert_eq!(events[0], Event::Lsf(lsf()));
    for (i, want) in data.iter().enumerate() {
        let Event::Frame { frame, synced, .. } = &events[i + 1] else {
            panic!("event {i}: {:?}", events[i + 1]);
        };
        let last = if i + 1 == data.len() { 0x8000 } else { 0 };
        assert!(synced);
        assert_eq!(frame.frame_number, i as u16 | last);
        assert_eq!(&frame.payload, want);
        assert_eq!(frame.lich.unwrap().0, (i % 6) as u8);
    }
    assert_eq!(events[data.len() + 1], Event::End { timed_out: false });
}

#[test]
fn clean_channel_is_exact() {
    let data = payloads(50, 1);
    expect_exact(&receive(&transmission(&data), 4096), &data);
}

/// The symbols need not fall on samples: at 48 kS/s there are only ten each.
/// The channel filter alone costs about two corrected bits.
#[test]
fn timing_between_samples_costs_nothing() {
    let data = payloads(50, 3);
    let iq = transmission(&data);
    for late in 0..8 {
        let events = receive(&iq[late..], 4096);
        expect_exact(&events, &data);
        for event in events {
            if let Event::Frame { frame, .. } = event {
                assert!(frame.metric < 3 * 0xFFFF, "{late}: {}", frame.metric);
            }
        }
    }
}

/// The channel filter follows the signal, so a carrier error costs next to
/// nothing even close to where frames start to fail.
#[test]
fn a_carrier_error_costs_little_in_noise() {
    let data = payloads(100, 4);
    let iq = transmission(&data);
    let good = |hz: f64| {
        let received = |seed| {
            let channel = Channel {
                snr_db: Some(6.0),
                frequency_error_hz: hz,
                seed,
                ..CLEAN
            };
            right(&receive(&channel.apply(&iq), 4096), &data)
        };
        (1..=10).map(received).sum::<usize>()
    };
    for hz in [-1000.0, 0.0, 1000.0] {
        let good = good(hz);
        assert!(good > 930, "{hz} Hz: {good} of 1000");
    }
}

/// Frames that arrive as they were sent.
fn right(events: &[Event], data: &[[u8; 16]]) -> usize {
    let exact = |event: &&Event| match event {
        Event::Frame { frame, .. } => {
            data.get(usize::from(frame.frame_number & 0x7FFF)) == Some(&frame.payload)
        }
        _ => false,
    };
    events.iter().filter(exact).count()
}

/// In noise a sync word can be wrong about the carrier by hundreds of Hz. The frames
/// before it know better. Believing the sync word alone loses 17 of these.
#[test]
fn the_carrier_is_known_from_the_frames_before() {
    let data = payloads(1000, 11);
    let iq = &transmission(&data);
    let lost = std::thread::scope(|s| {
        let threads = [1, 2, 3, 4].map(|seed| {
            let channel = Channel {
                snr_db: Some(8.0),
                frequency_error_hz: 700.0,
                seed,
                ..CLEAN
            };
            let data = &data;
            s.spawn(move || data.len() - right(&receive(&channel.apply(iq), 4096), data))
        });
        threads.map(|t| t.join().unwrap()).iter().sum::<usize>()
    });
    assert!(lost <= 2, "{lost} of 4000 lost");
}

/// But they are not believed for ever if the carrier jumps.
#[test]
fn a_jump_of_the_carrier_costs_a_moment() {
    let data = payloads(60, 12);
    let clean = transmission(&data);
    for hz in [-2000.0, -1200.0, 600.0, 1200.0, 2000.0] {
        // In the middle of a frame.
        let jump = 15_360 * 20 + 15_360 / 2;
        let mut iq = clean.clone();
        for (i, z) in iq[jump..].iter_mut().enumerate() {
            let turns = (hz * i as f64 / f64::from(IQ_RATE)).fract();
            *z *= Complex32::from_polar(1.0, (turns * std::f64::consts::TAU) as f32);
        }
        let channel = Channel {
            snr_db: Some(15.0),
            ..CLEAN
        };
        let right = right(&receive(&channel.apply(&iq), 4096), &data);
        assert!(right >= 58, "{hz} Hz: {right} of 60");
    }
}

/// Every corner of the tolerances in M17_spec 2.2.0, with moderate noise.
/// 250 frames are 10 s, over which 100 ppm drifts by almost five symbols.
#[test]
fn spec_tolerances_are_exact_with_noise() {
    let data = payloads(250, 2);
    let iq = transmission(&data);
    std::thread::scope(|s| {
        for hz in [-1000.0, 1000.0] {
            for ppm in [-100.0, 100.0] {
                let (iq, data) = (&iq, &data);
                s.spawn(move || {
                    let channel = Channel {
                        snr_db: Some(16.0),
                        frequency_error_hz: hz,
                        clock_error_ppm: ppm,
                        ..CLEAN
                    };
                    expect_exact(&receive(&channel.apply(iq), 4096), data);
                });
            }
        }
    });
}

#[test]
fn deviation_error_is_tolerated() {
    let data = payloads(30, 3);
    for scale in [0.95f32, 1.05] {
        // Scaling the phase steps scales the deviation.
        let (mut phase, mut previous) = (0.0, Complex32::new(1.0, 0.0));
        let iq: Vec<_> = transmission(&data)
            .iter()
            .map(|z| {
                phase += (z * previous.conj()).arg() * scale;
                previous = *z;
                Complex32::from_polar(1.0, phase)
            })
            .collect();
        let channel = Channel {
            snr_db: Some(16.0),
            ..CLEAN
        };
        expect_exact(&receive(&channel.apply(&iq), 4096), &data);
    }
}

#[test]
fn block_size_does_not_change_the_result() {
    let channel = Channel {
        snr_db: Some(8.0),
        ..CLEAN
    };
    let iq = channel.apply(&transmission(&payloads(40, 4)));
    let whole = receive(&iq, iq.len());
    assert!(whole.len() > 40);
    for block in [1, 77, 4096, 100_003] {
        assert_eq!(receive(&iq, block), whole, "block {block}");
    }
}

/// Joining mid-stream: frames must arrive, and the LSF must come from LICH.
#[test]
fn late_entry_recovers_lsf_from_lich() {
    let data = payloads(40, 5);
    let iq = transmission(&data);
    // Start partway through stream frame 7 (after preamble, LSF, 7 frames).
    let events = receive(&iq[9 * 15_360 + 5_000..], 4096);
    let frames: Vec<_> = events
        .iter()
        .filter_map(|e| match e {
            Event::Frame { frame, .. } => Some(frame),
            _ => None,
        })
        .collect();
    assert_eq!(frames.len(), 32);
    for f in frames {
        assert_eq!(f.payload, data[usize::from(f.frame_number & 0x7FFF)]);
    }
    assert!(events.contains(&Event::Lsf(lsf())));
    assert_eq!(events.last(), Some(&Event::End { timed_out: false }));
}

#[test]
fn a_fade_is_bridged_and_a_lost_signal_times_out() {
    let data = payloads(60, 6);
    let noise = Channel {
        snr_db: Some(16.0),
        ..CLEAN
    };
    let blank = |iq: &mut [Complex32], from: usize, to: usize| {
        iq[(from + 2) * 15_360..(to + 2) * 15_360].fill(Complex32::default());
    };

    let mut faded = transmission(&data);
    blank(&mut faded, 20, 24);
    let events = receive(&noise.apply(&faded), 4096);
    let good = events
        .iter()
        .filter(|e| {
            matches!(e, Event::Frame { frame, synced: true, .. }
            if data.get(usize::from(frame.frame_number & 0x7FFF)) == Some(&frame.payload))
        })
        .count();
    assert!(good >= 55, "{good}");
    let ends = events
        .iter()
        .filter(|e| matches!(e, Event::End { .. }))
        .count();
    assert_eq!(
        (ends, events.last()),
        (1, Some(&Event::End { timed_out: false }))
    );

    let mut lost = transmission(&data);
    blank(&mut lost, 20, 61);
    let events = receive(&noise.apply(&lost), 4096);
    assert_eq!(events.last(), Some(&Event::End { timed_out: true }));
}

/// A second transmission that starts while the first is still timing out.
#[test]
fn a_new_transmission_interrupts_a_lost_one() {
    let data = payloads(20, 7);
    let mut iq = transmission(&data);
    iq.truncate(12 * 15_360 + 3_333);
    iq.extend(transmission(&data));
    let noise = Channel {
        snr_db: Some(16.0),
        ..CLEAN
    };
    let events = receive(&noise.apply(&iq), 4096);
    let split = events
        .iter()
        .rposition(|e| matches!(e, Event::Lsf(_)))
        .unwrap();
    expect_exact(&events[split..], &data);
    assert_eq!(events[split - 1], Event::End { timed_out: true });
}

/// m17-fme does this. It is one transmission, not two.
#[test]
fn a_repeated_lsf_is_one_transmission() {
    let data = payloads(10, 9);
    let mut symbols = tx::voice_symbols(&lsf(), &data).unwrap();
    symbols.splice(192..192, m17_sys::lsf_frame(&lsf()));
    let (mut modulator, mut iq) = (tx::Modulator::default(), Vec::new());
    modulator.modulate(&symbols, &mut iq);
    modulator.flush(&mut iq);
    expect_exact(&receive(&iq, 4096), &data);
}

/// Two minutes of an empty channel must not produce a transmission.
#[test]
fn noise_alone_is_silent() {
    std::thread::scope(|s| {
        for seed in 0..8 {
            s.spawn(move || {
                let channel = Channel {
                    snr_db: Some(0.0),
                    seed,
                    ..CLEAN
                };
                let silence = vec![Complex32::default(); 15 * IQ_RATE as usize];
                assert_eq!(receive(&channel.apply(&silence), 65_536), []);
            });
        }
    });
}

#[test]
fn hostile_samples_do_not_panic_or_stick() {
    let mut iq = vec![Complex32::new(f32::NAN, 0.0); 5_000];
    iq.extend([Complex32::new(f32::INFINITY, f32::NEG_INFINITY); 5_000]);
    iq.extend([Complex32::new(f32::MAX, f32::MIN); 20_000]);
    iq.extend([Complex32::new(1e-40, 0.0); 5_000]);
    let data = payloads(10, 8);
    iq.extend(vec![Complex32::default(); 5_000]);
    iq.extend(transmission(&data));
    expect_exact(&receive(&iq, 4096), &data);
}
