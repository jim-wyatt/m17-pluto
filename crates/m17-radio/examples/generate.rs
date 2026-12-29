//! Write a known transmission as cs16 IQ, to check our transmitter with
//! somebody else's receiver.
//!
//! cargo run --release -p m17-radio --example generate -- FILE RATE FRAMES [SRC DST]
//!
//! In place of FRAMES, `codec2:PATH` sends the speech in a file made by `c2enc 3200`,
//! `text:MESSAGE` a text message, and `bert:FRAMES` a bit error rate test.

use m17_phy::{Complex32, IQ_RATE, resample::Resampler, tx};
use m17_radio::file;
use m17_sys::{Lsf, TYPE_DATA, TYPE_VOICE_STREAM, packet};
use std::{error::Error, fs, fs::File, io::BufWriter};

fn main() -> Result<(), Box<dyn Error>> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let (path, rate, what, src, dst) = match args.as_slice() {
        [path, rate, what] => (path, rate, what, "AB1CD", "@ALL"),
        [path, rate, what, src, dst] => (path, rate, what, src.as_str(), dst.as_str()),
        _ => return Err("usage: generate FILE RATE FRAMES [SRC DST]".into()),
    };
    let mut iq = vec![Complex32::default(); 40_000];
    let mut modulator = tx::Modulator::default();
    modulator.modulate(&symbols(what, src, dst)?, &mut iq);
    modulator.flush(&mut iq);
    iq.extend(vec![Complex32::default(); 40_000]);
    let mut out = Vec::new();
    Resampler::new(IQ_RATE as u32, rate.parse()?).process(&iq, &mut out);
    out.iter_mut().for_each(|z| *z *= 0.5);
    file::write_cs16(&mut BufWriter::new(File::create(path)?), &out)?;
    Ok(())
}

fn symbols(what: &str, src: &str, dst: &str) -> Result<Vec<i8>, Box<dyn Error>> {
    let payloads: Vec<[u8; 16]> = match what.split_once(':') {
        Some(("codec2", path)) => {
            let bytes = fs::read(path)?;
            // `c2enc` writes a header of 7 bytes when the name ends in .c2.
            let header = if bytes.starts_with(&[0xc0, 0xde, 0xc2]) {
                7
            } else {
                0
            };
            bytes[header..].as_chunks().0.to_vec()
        }
        Some(("text", message)) => {
            let packet = packet::text_message(message).ok_or("the message is too long")?;
            let lsf = Lsf::new(src, dst, TYPE_DATA)?;
            return Ok(tx::packet_symbols(&lsf, &packet).ok_or("the message is too long")?);
        }
        Some(("bert", frames)) => return Ok(tx::bert_symbols(frames.parse()?)),
        Some(_) => return Err("expected codec2:PATH, text:MESSAGE or bert:FRAMES".into()),
        None => (0..what.parse::<usize>()?)
            .map(|i| std::array::from_fn(|j| (i * 16 + j) as u8))
            .collect(),
    };
    Ok(tx::voice_symbols(
        &Lsf::new(src, dst, TYPE_VOICE_STREAM)?,
        &payloads,
    )?)
}
