//! The transmitter still sends the signal that another receiver has decoded.
//!
//! `firmware/rt950pro/rx-check/check.py` has the receiver of OpenRTX decode what the
//! hotspot sends, and keeps one over of it: every 16th sample. After a change that
//! is meant to alter the signal, run it with `--update`.
//!
//! The samples are compared and not a hash of them, because their last bit may depend
//! on the processor and the maths library.

use hotspot::{
    air::{Air, Order},
    config::Config,
    playout::Step,
    transmitter::{Permit, Sink, Transmitter},
};
use m17_net::packet::{LAST_FRAME, StreamPacket};
use m17_phy::Complex32;
use m17_radio::file::{self, Format};
use m17_sys::{Lsf, TYPE_VOICE_STREAM};
use std::{
    io,
    sync::{Arc, Mutex},
    time::Instant,
};

#[derive(Clone, Default)]
struct Memory(Arc<Mutex<Vec<Complex32>>>);

impl Sink for Memory {
    fn start(&mut self) -> io::Result<()> {
        Ok(())
    }
    fn write(&mut self, iq: &[Complex32]) -> io::Result<()> {
        self.0.lock().unwrap().extend(iq);
        Ok(())
    }
    fn stop(&mut self) -> io::Result<()> {
        // The beginning of the pause
        self.0.lock().unwrap().extend([Complex32::default(); 160]);
        Ok(())
    }
}

/// Nine frames from the reflector, the fifth of them lost.
fn over() -> Vec<Complex32> {
    let lsf = Lsf::new("AB1CD", "@ALL", TYPE_VOICE_STREAM).unwrap();
    let mut air = Air::new("N0CALL", Some("M17-SIM A"), 5).unwrap();
    let (now, mut orders) = (Instant::now(), Vec::new());
    air.step(now, &Step::Start(lsf), &mut orders);
    for n in 0..9u16 {
        let packet = StreamPacket {
            stream_id: 1,
            lsf,
            frame_number: if n == 8 { n | LAST_FRAME } else { n },
            payload: std::array::from_fn(|j| (((u32::from(n) * 16 + j as u32) * 40503) >> 7) as u8),
        };
        air.step(now, &Step::Frame((n != 4).then_some(packet)), &mut orders);
    }
    air.step(now, &Step::End, &mut orders);

    let config = Config::parse("callsign = \"N0CALL\"\n[transmit]\nenabled = true").unwrap();
    let memory = Memory::default();
    let sink = Box::new(memory.clone());
    let transmitter = Transmitter::new(&Permit::new(&config, true).unwrap(), sink);
    for order in orders {
        if !matches!(order, Order::Note(_)) {
            transmitter.send(order);
        }
    }
    drop(transmitter);
    let iq = memory.0.lock().unwrap();
    iq.iter().step_by(16).copied().collect()
}

#[test]
fn sends_what_openrtx_has_decoded() {
    let kept = include_bytes!("data/transmission_24k.cs16");
    let kept = file::read(&mut &kept[..], Format::Cs16, usize::MAX / 8).unwrap();
    let sent = over();
    assert_eq!(sent.len(), kept.len());
    let differ = sent.iter().zip(&kept).map(|(a, b)| (a - b).norm());
    let most = differ.fold(0.0, f32::max);
    // It is 3e-5 on x86_64 and armv7, from the rounding in the file. A deviation
    // that is 0.1 % off gives 0.4, because the phase adds up.
    assert!(most < 1e-3, "differs by {most}");
}
