//! Look for noise in which the receiver finds link setup data, and keep that
//! part as cs8 IQ at 384 kS/s. Tries one seed after another, 10 s of noise each.
//! What it is for is in tests/data/README.md.
//!
//! cargo run --release -p m17-radio --example noise -- FIRST_SEED FILE

use m17_phy::{Complex32, IQ_RATE, rx};
use m17_radio::sim::Rng;
use m17_sys::Lsf;
use std::error::Error;

/// Bytes in a millisecond. Also a multiple of the receiver's decimation, so that
/// a part that starts at one decodes like the whole.
const MS: usize = 2 * IQ_RATE as usize / 1000;

/// The first link setup data, and the millisecond in which it is complete.
fn find(noise: &[u8]) -> Option<(usize, Lsf)> {
    let mut receiver = rx::Receiver::default();
    let mut events = Vec::new();
    noise.chunks(MS).enumerate().find_map(|(ms, part)| {
        let iq: Vec<_> = (part.as_chunks::<2>().0.iter())
            .map(|[i, q]| Complex32::new(f32::from(*i as i8), f32::from(*q as i8)))
            .collect();
        receiver.process(&iq, &mut events);
        events.drain(..).find_map(|event| match event {
            rx::Event::Lsf(lsf) => Some((ms, lsf)),
            _ => None,
        })
    })
}

fn main() -> Result<(), Box<dyn Error>> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let [seed, path] = args.as_slice() else {
        return Err("usage: noise FIRST_SEED FILE".into());
    };
    for seed in seed.parse::<u64>()?.. {
        let mut rng = Rng(seed);
        // White: each byte is as likely as any other.
        let noise: Vec<u8> = (0..10_000 * MS / 8)
            .flat_map(|_| rng.next_u64().to_le_bytes())
            .collect();
        if let Some((ms, lsf)) = find(&noise) {
            println!("seed {seed}, {ms} ms: {} -> {}", lsf.src(), lsf.dst());
            // The shortest part before it that is enough.
            let mut parts = (0..=ms).rev().map(|from| &noise[from * MS..(ms + 1) * MS]);
            let clip = parts.find(|part| find(part).is_some());
            std::fs::write(path, clip.expect("the whole is enough"))?;
            break;
        }
    }
    Ok(())
}
