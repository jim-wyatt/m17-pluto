//! Write a known transmission as cs16 IQ, to check our transmitter with
//! somebody else's receiver.
//!
//! cargo run --release -p m17-radio --example generate -- FILE RATE FRAMES [SRC DST]

use m17_phy::{Complex32, IQ_RATE, resample::Resampler, tx};
use m17_radio::file;
use m17_sys::{Lsf, TYPE_VOICE_STREAM};
use std::{error::Error, fs::File, io::BufWriter};

fn main() -> Result<(), Box<dyn Error>> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let (path, rate, frames, src, dst) = match args.as_slice() {
        [path, rate, frames] => (path, rate, frames, "AB1CD", "@ALL"),
        [path, rate, frames, src, dst] => (path, rate, frames, src.as_str(), dst.as_str()),
        _ => return Err("usage: generate FILE RATE FRAMES [SRC DST]".into()),
    };
    let payloads: Vec<[u8; 16]> = (0..frames.parse::<usize>()?)
        .map(|i| std::array::from_fn(|j| (i * 16 + j) as u8))
        .collect();
    let lsf = Lsf::new(src, dst, TYPE_VOICE_STREAM)?;
    let mut iq = vec![Complex32::default(); 40_000];
    let mut modulator = tx::Modulator::default();
    modulator.modulate(&tx::voice_symbols(&lsf, &payloads)?, &mut iq);
    modulator.flush(&mut iq);
    iq.extend(vec![Complex32::default(); 40_000]);
    let mut out = Vec::new();
    Resampler::new(IQ_RATE as u32, rate.parse()?).process(&iq, &mut out);
    out.iter_mut().for_each(|z| *z *= 0.5);
    file::write_cs16(&mut BufWriter::new(File::create(path)?), &out)?;
    Ok(())
}
