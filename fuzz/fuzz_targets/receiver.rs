//! Hostile radio signals. Whatever came before, the receiver has to get the next
//! ordinary transmission, and the one for bit error rate tests the next test.
#![no_main]

use arbitrary::Arbitrary;
use libfuzzer_sys::fuzz_target;
use m17_phy::{
    Complex32, bert,
    rx::{Event, Receiver},
    tx,
};
use m17_sys::{Lsf, TYPE_VOICE_STREAM};

#[derive(Arbitrary, Debug)]
enum Part {
    /// A sync word, then any symbols, however large.
    Frame {
        sync: u8,
        symbols: Vec<i8>,
    },
    /// A real frame, perhaps cut short.
    Real {
        lsf: bool,
        lsd: [u8; 28],
        number: u16,
        lich: u8,
        keep: u8,
    },
    /// Part of a real transmission, with some symbols changed.
    Over {
        frames: u8,
        skip: u16,
        keep: u16,
        damage: Vec<(u16, i8)>,
    },
    /// The start of a packet, then frames of any contents and order.
    Packet {
        lsd: [u8; 28],
        frames: Vec<(u8, bool, u8)>,
        tail: u8,
    },
    /// A right one.
    RightPacket(Vec<u8>),
    /// Frames of a bit error rate test, then the end marker or a part of it.
    Test {
        frames: Vec<Option<[u8; 25]>>,
        tail: u8,
    },
    Iq(Vec<(f32, f32)>),
    Silence(u8),
}

#[derive(Arbitrary, Debug)]
struct Input {
    parts: Vec<Part>,
    /// Carrier error and level of the frames above.
    offset: i8,
    level: u8,
}

fuzz_target!(|input: Input| {
    let mut iq = Vec::new();
    let mut modulator = tx::Modulator::default();
    for part in input.parts.iter().take(6) {
        match part {
            Part::Frame { sync, symbols } => {
                let sync = match sync % 6 {
                    0 => m17_sys::lsf_sync(),
                    1 => m17_sys::eot_sync(),
                    2 => m17_sys::packet_sync(),
                    3 => m17_sys::bert_sync(),
                    _ => m17_sys::stream_sync(),
                };
                modulator.modulate(&sync, &mut iq);
                modulator.modulate(&symbols[..symbols.len().min(200)], &mut iq);
            }
            Part::Real {
                lsf,
                lsd,
                number,
                lich,
                keep,
            } => {
                let header = Lsf::from_lsd(lsd);
                let frame = if *lsf {
                    m17_sys::lsf_frame(&header)
                } else {
                    m17_sys::stream_frame(&[3; 16], &header, lich % 6, *number).unwrap()
                };
                modulator.modulate(&frame[..frame.len().min(255 - usize::from(*keep))], &mut iq);
            }
            Part::Over {
                frames,
                skip,
                keep,
                damage,
            } => {
                let lsf = Lsf::new("N0CALL", "@ALL", TYPE_VOICE_STREAM).unwrap();
                let payloads = vec![[9; 16]; usize::from(frames % 12) + 1];
                let mut symbols = tx::voice_symbols(&lsf, &payloads).unwrap();
                let len = symbols.len();
                for &(at, symbol) in damage {
                    symbols[usize::from(at) % len] = symbol;
                }
                symbols.drain(..usize::from(*skip) % len);
                symbols.truncate(usize::from(*keep));
                modulator.modulate(&symbols, &mut iq);
            }
            Part::Packet { lsd, frames, tail } => {
                let mut lsd = *lsd;
                lsd[13] &= !1;
                modulator.modulate(&m17_sys::lsf_frame(&Lsf::from_lsd(&lsd)), &mut iq);
                for &(fill, last, counter) in frames.iter().take(40) {
                    let frame = m17_sys::packet_frame(&[fill; 25], last, counter % 32);
                    modulator.modulate(&frame.unwrap(), &mut iq);
                }
                modulator.modulate(&m17_sys::eot()[..usize::from(*tail) % 192], &mut iq);
            }
            Part::RightPacket(packet) => {
                let lsf = Lsf::new("N0CALL", "@ALL", 0).unwrap();
                let packet = &packet[..packet.len().min(200)];
                if let Some(symbols) = tx::packet_symbols(&lsf, packet) {
                    modulator.modulate(&symbols, &mut iq);
                }
            }
            Part::Test { frames, tail } => {
                let mut sequence = bert::Prbs9::default();
                for contents in frames.iter().take(40) {
                    // Any contents, or what belongs there.
                    let right = sequence.contents();
                    let frame = m17_sys::bert_frame(&contents.unwrap_or(right));
                    modulator.modulate(&frame, &mut iq);
                }
                modulator.modulate(&m17_sys::eot()[..usize::from(*tail) % 192], &mut iq);
            }
            Part::Iq(samples) => iq.extend(samples.iter().map(|&(re, im)| Complex32 { re, im })),
            Part::Silence(n) => iq.extend(vec![Complex32::default(); usize::from(*n) * 40]),
        }
    }
    let level = (f32::from(input.level) + 1.0) / 128.0;
    let turn = f32::from(input.offset) * 40.0 / m17_phy::IQ_RATE * std::f32::consts::TAU;
    for (i, z) in iq.iter_mut().enumerate() {
        *z *= Complex32::from_polar(level, (turn * i as f32) % std::f32::consts::TAU);
    }

    bit_errors(&iq);

    let mut receiver = Receiver::default();
    let mut events = Vec::new();
    // In the pieces the radio delivers.
    for piece in iq.chunks(8192) {
        receiver.process(piece, &mut events);
    }
    let seconds = iq.len() as f32 / m17_phy::IQ_RATE;
    assert!(
        events.len() as f32 <= 3.0 * seconds * 25.0 + 8.0,
        "{} events",
        events.len()
    );

    let packets = events.iter().filter_map(|e| match e {
        Event::Packet(packet) => Some(packet.len()),
        _ => None,
    });
    assert!(packets.into_iter().all(|len| (1..=823).contains(&len)));

    events.clear();
    receiver.process(&vec![Complex32::default(); 384 * 700], &mut events);
    assert!(
        !matches!(
            events.last(),
            Some(Event::Frame { .. } | Event::PacketFrame { .. } | Event::Packet(_))
        ),
        "never ends"
    );
    events.clear();
    let lsf = Lsf::new("W1AW", "@ALL", TYPE_VOICE_STREAM).unwrap();
    let payloads = [[1; 16], [0xA5; 16], [0x3C; 16]];
    let mut clean = Vec::new();
    let mut modulator = tx::Modulator::default();
    modulator.modulate(&tx::voice_symbols(&lsf, &payloads).unwrap(), &mut clean);
    modulator.flush(&mut clean);
    clean.extend(vec![Complex32::default(); 384 * 40]);
    receiver.process(&clean, &mut events);
    // And a packet after it.
    let packet = [0x5A; 60];
    let lsf_of_packet = Lsf::new("W1AW", "@ALL", 0).unwrap();
    let (mut after, mut modulator) = (Vec::new(), tx::Modulator::default());
    let symbols = tx::packet_symbols(&lsf_of_packet, &packet).unwrap();
    modulator.modulate(&symbols, &mut after);
    modulator.flush(&mut after);
    after.extend(vec![Complex32::default(); 384 * 40]);
    let mut later = Vec::new();
    receiver.process(&after, &mut later);
    assert_eq!(later.first(), Some(&Event::Lsf(lsf_of_packet)));
    assert!(later.contains(&Event::Packet(packet.to_vec())));
    assert_eq!(later.last(), Some(&Event::End { timed_out: false }));
    let got: Vec<_> = events
        .iter()
        .filter_map(|e| match e {
            Event::Frame { frame, .. } => Some(frame.payload),
            _ => None,
        })
        .collect();
    assert_eq!(events.first(), Some(&Event::Lsf(lsf)));
    assert_eq!(got, payloads);
    assert_eq!(events.last(), Some(&Event::End { timed_out: false }));
});

fn bit_errors(iq: &[Complex32]) {
    let mut receiver = bert::Receiver::default();
    let mut checker = bert::Checker::default();
    let mut events = Vec::new();
    for piece in iq.chunks(8192) {
        receiver.process(piece, &mut events);
    }
    let seconds = iq.len() as f32 / m17_phy::IQ_RATE;
    assert!(
        events.len() as f32 <= 3.0 * seconds * 25.0 + 8.0,
        "{} events",
        events.len()
    );
    // Without a signal it ends.
    receiver.process(&vec![Complex32::default(); 384 * 400], &mut events);
    let mut running = false;
    for event in &events {
        match event {
            bert::Event::Start => {
                assert!(!running);
                running = true;
            }
            bert::Event::Frame(frame) => {
                assert!(running);
                checker.frame(&frame.contents);
            }
            bert::Event::End { .. } => {
                assert!(running);
                running = false;
            }
        }
    }
    assert!(!running, "never ends");
    assert!(checker.errors <= checker.bits);

    let (mut clean, mut modulator) = (Vec::new(), tx::Modulator::default());
    modulator.modulate(&tx::bert_symbols(4), &mut clean);
    modulator.flush(&mut clean);
    clean.extend(vec![Complex32::default(); 384 * 40]);
    events.clear();
    receiver.process(&clean, &mut events);
    let mut sequence = bert::Prbs9::default();
    let frames = events.iter().filter_map(|event| match event {
        bert::Event::Frame(frame) => Some(frame.contents),
        _ => None,
    });
    assert!(frames.eq((0..4).map(|_| sequence.contents())));
    assert_eq!(events.first(), Some(&bert::Event::Start));
    assert_eq!(events.last(), Some(&bert::Event::End { timed_out: false }));
}
