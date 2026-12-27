//! Milestone 2: decode IQ that this project did not generate.
//! See tests/data/README.md for where it came from.

use m17_phy::{Complex32, IQ_RATE, resample::Resampler, rx::Event, rx::Receiver};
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
    let mut events = Vec::new();
    Receiver::default().process(iq, &mut events);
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
