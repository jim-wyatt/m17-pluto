//! Milestone 2: decode IQ that this project did not generate.
//! See tests/data/README.md for where it came from.

use m17_phy::{Complex32, IQ_RATE, mixer::Mixer, resample::Resampler, rx::Event, rx::Receiver};
use m17_radio::{
    file::{self, Format},
    sim::Channel,
};

fn recording() -> Vec<Complex32> {
    let bytes = include_bytes!("data/jancona_voice_125k.cs16");
    let iq = file::read(&mut bytes.as_slice(), Format::Cs16, usize::MAX / 8).unwrap();
    let mut out = Vec::new();
    Resampler::new(125_000, IQ_RATE as u32).process(&iq, &mut out);
    out
}

fn expect_exact(iq: &[Complex32]) {
    let events = decode(iq);
    assert_eq!(events.len(), 22);
    let Event::Lsf(lsf) = &events[0] else {
        panic!("{:?}", events[0]);
    };
    assert_eq!((lsf.src().as_str(), lsf.dst().as_str()), ("N0CALL", "@ALL"));
    assert_eq!(lsf.type_field(), m17_sys::TYPE_VOICE_STREAM);
    for (i, event) in events[1..21].iter().enumerate() {
        let Event::Frame {
            frame,
            synced: true,
            ..
        } = event
        else {
            panic!("frame {i}: {event:?}");
        };
        assert_eq!(
            frame.frame_number,
            i as u16 | if i == 19 { 0x8000 } else { 0 }
        );
        assert_eq!(frame.payload, std::array::from_fn(|j| (16 * i + j) as u8));
        assert_eq!(frame.lich.unwrap().0, (i % 6) as u8);
    }
    assert_eq!(events[21], Event::End { timed_out: false });
}

#[test]
fn decodes_another_implementation() {
    expect_exact(&recording());
}

#[test]
fn decodes_it_with_noise_and_carrier_and_clock_errors() {
    // The recording is at half scale, and the channel expects unit power.
    let iq: Vec<_> = recording().iter().map(|z| z * 2.0).collect();
    for (hz, ppm) in [(1000.0, 100.0), (-1000.0, -100.0)] {
        let channel = Channel {
            sample_rate: f64::from(IQ_RATE),
            snr_db: Some(14.0),
            frequency_error_hz: hz,
            clock_error_ppm: ppm,
            seed: 1,
        };
        expect_exact(&channel.apply(&iq));
    }
}

/// FM-modulate a 48 kHz, 16-bit baseband recording the way a radio would.
fn modulated(baseband: &[u8], hz_per_unit: f32) -> Vec<Complex32> {
    let mut phase = 0.0f32;
    let iq: Vec<_> = baseband
        .as_chunks()
        .0
        .iter()
        .map(|b| {
            let hz = f32::from(i16::from_le_bytes(*b)) * hz_per_unit;
            phase = (phase + std::f32::consts::TAU * hz / 48_000.0) % std::f32::consts::TAU;
            Complex32::from_polar(1.0, phase)
        })
        .collect();
    let mut out = Vec::new();
    Resampler::new(48_000, IQ_RATE as u32).process(&iq, &mut out);
    out
}

fn decode(iq: &[Complex32]) -> Vec<Event> {
    let mut events = Vec::new();
    Receiver::default().process(iq, &mut events);
    events
}

/// SDRangel, through its own FM modulator. See tests/data/README.md.
#[test]
fn decodes_sdrangel() {
    let bytes = include_bytes!("data/sdrangel_voice_48k.cs16");
    let recording = file::read(&mut bytes.as_slice(), Format::Cs16, usize::MAX / 8).unwrap();
    let mut clean = Vec::new();
    Resampler::new(48_000, IQ_RATE as u32).process(&recording, &mut clean);
    let noisy = Channel {
        sample_rate: f64::from(IQ_RATE),
        snr_db: Some(14.0),
        frequency_error_hz: 1000.0,
        clock_error_ppm: 50.0,
        seed: 1,
    };
    for iq in [noisy.apply(&clean), clean] {
        let events = decode(&iq);
        let Event::Lsf(lsf) = &events[0] else {
            panic!("{:?}", events[0]);
        };
        assert_eq!((lsf.src().as_str(), lsf.dst().as_str()), ("N0CALL", "@ALL"));
        assert_eq!(lsf.type_field(), m17_sys::TYPE_VOICE_STREAM);
        let frames = events.iter().filter_map(|event| match event {
            Event::Frame { frame, synced, .. } => Some((frame, synced)),
            _ => None,
        });
        let mut numbers = Vec::new();
        for (frame, synced) in frames {
            assert!(synced);
            // Silence, as Codec2 has it. It takes a few frames to settle.
            if frame.frame_number > 5 {
                let half = frame.payload.as_chunks::<8>().0;
                assert_eq!(half, [[1, 0, 9, 0x43, 0x9c, 0xe4, 0x21, 8]; 2]);
            }
            numbers.push(frame.frame_number);
        }
        // The last frame does not say that it is the last. Only the end marker does.
        assert_eq!(numbers, (0..30).collect::<Vec<_>>());
        assert_eq!(events.last(), Some(&Event::End { timed_out: false }));
    }
}

/// Scales that give 2400 Hz outer deviation.
const OPENRTX_TX_HZ: f32 = 0.0968;
const OPENRTX_REFERENCE_HZ: f32 = 0.3537;

#[test]
fn decodes_the_openrtx_transmitter() {
    let baseband = include_bytes!("data/openrtx_tx_48k.s16");
    expect_exact(&modulated(baseband, OPENRTX_TX_HZ));
}

#[test]
fn rejects_inverted_polarity() {
    let baseband = include_bytes!("data/openrtx_tx_48k.s16");
    assert_eq!(decode(&modulated(baseband, -OPENRTX_TX_HZ)), []);
}

/// The source, the frame numbers and the payload of a run of OpenRTX's
/// reference recording.
fn expect_reference(events: &[Event], first: u16) {
    const PAYLOAD: [u8; 16] = [
        0, 0, 0, 0, 0, 0, 0, 0, 0x2a, 0xab, 0x88, 0x7a, 0x5e, 0x7f, 0, 0,
    ];
    let mut numbers = Vec::new();
    let mut links = 0;
    for event in events {
        match event {
            Event::Lsf(lsf) => {
                links += 1;
                assert_eq!((lsf.src().as_str(), lsf.dst().as_str()), ("OPNRTX", "@ALL"));
            }
            Event::Frame {
                frame,
                synced,
                signal,
            } => {
                assert!(synced);
                assert_eq!(frame.payload, PAYLOAD);
                assert!((signal.deviation_hz - 2400.0).abs() < 50.0, "{signal:?}");
                numbers.push(frame.frame_number);
            }
            Event::PacketFrame { .. } | Event::Packet(_) => panic!("it is voice"),
            Event::End { .. } => panic!("the recording has no end"),
        }
    }
    assert_eq!(links, 1);
    assert_eq!(numbers, (first..72).collect::<Vec<_>>());
}

#[test]
fn decodes_the_openrtx_reference_recording() {
    let baseband = include_bytes!("data/openrtx_reference_48k.s16");
    let events = decode(&modulated(baseband, OPENRTX_REFERENCE_HZ));
    assert!(matches!(events[0], Event::Lsf(_)));
    expect_reference(&events, 0);
}

#[test]
fn joins_the_openrtx_reference_recording_late() {
    // One second in, so the callsign has to come from the link data that is
    // spread over the voice frames.
    let baseband = &include_bytes!("data/openrtx_reference_48k.s16")[96_000..];
    let events = decode(&modulated(baseband, OPENRTX_REFERENCE_HZ));
    assert!(matches!(events[0], Event::Frame { .. }));
    expect_reference(&events, 23);
}

/// What the RT-950 Pro should put on the air. Its symbols are less clean than
/// the others: 23 dB modulation error ratio.
fn rt950pro() -> Vec<Complex32> {
    modulated(include_bytes!("data/rt950pro_48k.s16"), 0.25)
}

#[test]
fn decodes_the_rt950pro_transmitter() {
    expect_exact(&rt950pro());
}

#[test]
fn decodes_the_rt950pro_with_noise_and_carrier_and_clock_errors() {
    for (hz, ppm) in [(1000.0, 100.0), (-1000.0, -100.0)] {
        let channel = Channel {
            sample_rate: f64::from(IQ_RATE),
            snr_db: Some(14.0),
            frequency_error_hz: hz,
            clock_error_ppm: ppm,
            seed: 1,
        };
        expect_exact(&channel.apply(&rt950pro()));
    }
}

/// Interleaved signed 8-bit IQ.
fn noise(bytes: &[u8]) -> Vec<Complex32> {
    (bytes.as_chunks::<2>().0.iter())
        .map(|[i, q]| Complex32::new(f32::from(*i as i8), f32::from(*q as i8)) / 32768.0)
        .collect()
}

fn expect_nothing(mut iq: Vec<Complex32>) {
    // The receiver's filters start empty, and it looks at whole frames.
    iq.resize(iq.len() + IQ_RATE as usize / 5, Complex32::default());
    assert_eq!(decode(&iq), []);
}

/// Noise from a real receiver that happens to look like two frames in a row.
#[test]
fn noise_is_no_transmission() {
    let mut iq = noise(include_bytes!("data/pluto_noise_384k.cs8"));
    Mixer::new(100_000.0, IQ_RATE.into()).process(&mut iq);
    expect_nothing(iq);
}

/// Noise that happens to look like link setup data with a valid checksum.
#[test]
fn noise_with_a_valid_checksum_is_no_station() {
    expect_nothing(noise(include_bytes!("data/lsf_noise_384k.cs8")));
}
