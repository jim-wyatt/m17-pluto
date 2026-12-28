//! Frame error rate against SNR, for the simulated channel, and how many
//! packets arrive.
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

/// Whether a packet of 100 bytes arrives, or a wrong one.
fn packet(snr_db: f64, seed: u64) -> (bool, bool) {
    let mut rng = Rng(seed);
    let data: Vec<u8> = (0..100).map(|_| rng.next_u64() as u8).collect();
    let lsf = Lsf::new("AB1CD", "@ALL", 0).unwrap();
    let mut iq = Vec::new();
    let mut modulator = tx::Modulator::default();
    modulator.modulate(&tx::packet_symbols(&lsf, &data).unwrap(), &mut iq);
    modulator.flush(&mut iq);
    let channel = Channel {
        sample_rate: f64::from(IQ_RATE),
        snr_db: Some(snr_db),
        frequency_error_hz: 0.0,
        clock_error_ppm: 0.0,
        seed: seed ^ 0x5555,
    };
    let mut events = Vec::new();
    Receiver::default().process(&channel.apply(&iq), &mut events);
    let is = |right: bool| {
        let packet = |e: &Event| matches!(e, Event::Packet(p) if (*p == data) == right);
        events.iter().any(packet)
    };
    (is(true), is(false))
}

fn packets(threads: u64) {
    const PACKETS: u64 = 400;
    println!("\n{PACKETS} packets of 100 bytes per row.\nSNR dB  lost packets  wrong packets");
    for snr in [4.0, 5.0, 6.0, 7.0, 8.0, 9.0, 10.0, 12.0] {
        let (good, wrong) = std::thread::scope(|s| {
            let count = |thread| {
                let seeds = (1..=PACKETS).skip(thread as usize);
                let all = seeds.step_by(threads as usize).map(|i| packet(snr, i));
                all.fold((0, 0), |n, (a, b)| (n.0 + u64::from(a), n.1 + u64::from(b)))
            };
            let threads: Vec<_> = (0..threads).map(|t| s.spawn(move || count(t))).collect();
            let counts = threads.into_iter().map(|t| t.join().unwrap());
            counts.fold((0, 0), |n, (a, b)| (n.0 + a, n.1 + b))
        });
        let lost = 100.0 * (PACKETS - good) as f64 / PACKETS as f64;
        println!("{snr:>6}  {lost:>11.2}%  {wrong:>13}");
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
    packets(threads);
}
