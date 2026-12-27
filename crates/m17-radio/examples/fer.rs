//! Frame error rate against SNR, for the simulated channel.
//!
//! cargo run --release -p m17-radio --example fer

use m17_phy::{IQ_RATE, rx::Event, rx::Receiver, tx};
use m17_radio::sim::{Channel, Rng, SNR_BANDWIDTH};
use m17_sys::{Lsf, TYPE_VOICE_STREAM};

const FRAMES: usize = 100;
const RUNS: u64 = 40;

#[derive(Default, Clone, Copy)]
struct Count {
    /// Frames missing, or with any wrong bit in the payload or frame number.
    lost: usize,
    lsf_missed: usize,
    /// Wrong frames the receiver delivered as synced.
    wrong: usize,
}

fn run(snr_db: f64, frequency_error_hz: f64, clock_error_ppm: f64, seed: u64) -> Count {
    let mut rng = Rng(seed);
    let data: Vec<[u8; 16]> = (0..FRAMES)
        .map(|_| (u128::from(rng.next_u64()) << 64 | u128::from(rng.next_u64())).to_be_bytes())
        .collect();
    let lsf = Lsf::new("AB1CD", "@ALL", TYPE_VOICE_STREAM).unwrap();
    let mut iq = Vec::new();
    let mut modulator = tx::Modulator::default();
    modulator.modulate(&tx::voice_symbols(&lsf, &data).unwrap(), &mut iq);
    modulator.flush(&mut iq);
    let channel = Channel {
        sample_rate: f64::from(IQ_RATE),
        snr_db: Some(snr_db),
        frequency_error_hz,
        clock_error_ppm,
        seed: seed ^ 0x5555,
    };
    let mut events = Vec::new();
    Receiver::default().process(&channel.apply(&iq), &mut events);

    let (mut good, mut wrong) = (vec![false; FRAMES], 0);
    for event in &events {
        if let Event::Frame { frame, synced, .. } = event {
            let i = usize::from(frame.frame_number & 0x7FFF);
            if data.get(i) == Some(&frame.payload) {
                good[i] = true;
            } else if *synced {
                wrong += 1;
            }
        }
    }
    Count {
        lost: good.iter().filter(|g| !**g).count(),
        lsf_missed: usize::from(events.first() != Some(&Event::Lsf(lsf))),
        wrong,
    }
}

fn main() {
    let threads = std::thread::available_parallelism().map_or(4, |n| n.get().div_ceil(2)) as u64;
    let total = FRAMES * RUNS as usize;
    println!("{total} frames per row. SNR is in {SNR_BANDWIDTH} Hz.");
    println!("freq Hz  clock ppm  SNR dB  frame errors  LSFs missed  wrong but synced");
    for (hz, ppm) in [(0.0, 0.0), (1000.0, 100.0), (-1000.0, -100.0)] {
        for snr in [4.0, 5.0, 6.0, 7.0, 8.0, 9.0, 10.0, 12.0] {
            let sum = std::thread::scope(|s| {
                let workers: Vec<_> = (0..threads)
                    .map(|t| {
                        s.spawn(move || {
                            (t..RUNS)
                                .step_by(threads as usize)
                                .map(|seed| run(snr, hz, ppm, seed + 1))
                                .collect::<Vec<_>>()
                        })
                    })
                    .collect();
                workers.into_iter().flat_map(|w| w.join().unwrap()).fold(
                    Count::default(),
                    |a, b| Count {
                        lost: a.lost + b.lost,
                        lsf_missed: a.lsf_missed + b.lsf_missed,
                        wrong: a.wrong + b.wrong,
                    },
                )
            });
            println!(
                "{hz:>7}  {ppm:>9}  {snr:>6}  {:>11.2}%  {:>8}/{RUNS}  {:>16}",
                100.0 * sum.lost as f64 / total as f64,
                sum.lsf_missed,
                sum.wrong
            );
        }
    }
}
