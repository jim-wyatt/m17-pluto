//! Decode an IQ recording and print what was in it.
//!
//! cargo run --release -p m17-radio --example replay -- FILE cs16|cf32 RATE [OFFSET_HZ]
//!
//! OFFSET_HZ is where the signal sits relative to the centre of the recording.

use m17_phy::{IQ_RATE, mixer::Mixer, resample::Resampler, rx::Event, rx::Receiver};
use m17_radio::file::{self, Format};
use m17_sys::packet::{describe, text};
use std::{error::Error, fs::File, io::BufReader};

fn main() -> Result<(), Box<dyn Error>> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let (path, format, rate, offset) = match args.as_slice() {
        [path, format, rate] => (path, format, rate, 0.0),
        [path, format, rate, offset] => (path, format, rate, offset.parse::<f64>()?),
        _ => return Err("usage: replay FILE cs16|cf32 RATE [OFFSET_HZ]".into()),
    };
    let format = Format::from_name(format).ok_or("format must be cs16 or cf32")?;
    let rate: u32 = rate.parse()?;
    if rate == 0 {
        return Err("the sample rate must be nonzero".into());
    }

    let mut input = BufReader::new(File::open(path)?);
    let mut resampler = Resampler::new(rate, IQ_RATE as u32);
    let mut receiver = Receiver::default();
    let mut mixer = Mixer::new(offset, rate.into());
    let (mut frames, mut unsynced, mut metric) = (0u32, 0u32, 0u64);
    loop {
        let mut iq = file::read(&mut input, format, 1 << 16)?;
        if iq.is_empty() {
            break;
        }
        mixer.process(&mut iq);
        let (mut resampled, mut events) = (Vec::new(), Vec::new());
        resampler.process(&iq, &mut resampled);
        receiver.process(&resampled, &mut events);
        for event in events {
            match event {
                Event::Lsf(lsf) => println!(
                    "LSF   {} -> {}  type {:04x}",
                    lsf.src(),
                    lsf.dst(),
                    lsf.type_field()
                ),
                Event::Frame { frame, synced, .. } => {
                    frames += 1;
                    unsynced += u32::from(!synced);
                    metric += u64::from(frame.metric);
                    let hex: String = frame.payload.iter().map(|b| format!("{b:02x}")).collect();
                    println!(
                        "{:04x}  {hex}{}",
                        frame.frame_number,
                        if synced { "" } else { "  no sync" }
                    );
                }
                Event::PacketFrame { .. } => {}
                Event::Packet(packet) => {
                    println!("PACKET {}: {:?}", describe(&packet), text(&packet));
                }
                Event::End { timed_out } => {
                    println!("END{}", if timed_out { "   timed out" } else { "" });
                }
            }
        }
    }
    let corrected = metric as f64 / 65535.0 / f64::from(frames.max(1));
    println!("{frames} frames, {unsynced} without sync, {corrected:.2} bits corrected per frame");
    Ok(())
}
