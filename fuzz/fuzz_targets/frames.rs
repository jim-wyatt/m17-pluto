//! Hostile symbols from the air: through libm17's decoders and the relay.
#![no_main]

use arbitrary::Arbitrary;
use hotspot::relay::{Action, MAX_FRAMES, Relay};
use libfuzzer_sys::fuzz_target;
use m17_net::packet::StreamPacket;
use m17_phy::rx::{Event, Signal};
use m17_sys::{
    Decoder, Frame, Lsf, PAYLOAD_SYMBOLS, PayloadSymbols, SYNC_SYMBOLS,
    packet::{Assembler, MAX_BYTES, describe, split, text},
};

#[derive(Arbitrary, Debug)]
enum Op {
    /// Any 32 bits, so also infinities and not-a-number.
    Wild {
        stream: bool,
        start: u8,
        bits: Vec<u32>,
    },
    Lsf {
        ours: bool,
        voice: bool,
        lsd: [u8; 28],
        damage: Vec<(u8, i8)>,
    },
    Stream {
        payload: [u8; 16],
        lich: u8,
        number: u16,
        synced: bool,
        damage: Vec<(u8, i8)>,
    },
    /// The same frame over and over.
    Repeat {
        number: u16,
        count: u16,
    },
    /// A packet frame, and perhaps a new packet before it.
    Packet {
        first: bool,
        data: [u8; 25],
        last: bool,
        counter: u8,
        damage: Vec<(u8, i8)>,
    },
    /// What is in a packet, whatever way it came.
    Contents(Vec<u8>),
    End(bool),
}

fn received(frame: &Frame, damage: &[(u8, i8)]) -> PayloadSymbols {
    let mut symbols = [0.0; PAYLOAD_SYMBOLS];
    for (to, from) in symbols.iter_mut().zip(&frame[SYNC_SYMBOLS..]) {
        *to = f32::from(*from);
    }
    for &(at, by) in damage {
        symbols[usize::from(at) % PAYLOAD_SYMBOLS] += f32::from(by) / 16.0;
    }
    symbols
}

fuzz_target!(|ops: Vec<Op>| {
    let mut decoder = Decoder::default();
    let mut assembler = Assembler::default();
    let mut relay = Relay::new(&["W1AW".into()], 1);
    let mut lsf = Lsf::from_lsd(&[0; 28]);
    let (mut sent, mut stream_id) = (0, None);
    let signal = Signal {
        offset_hz: 0.0,
        deviation_hz: 2400.0,
    };
    let mut left = 5000u16;
    for op in ops {
        let mut events = Vec::new();
        let frame = |frame, synced| Event::Frame {
            frame,
            synced,
            signal,
        };
        match op {
            Op::Wild {
                stream,
                start,
                bits,
            } => {
                let mut symbols = [0.0; PAYLOAD_SYMBOLS];
                for (to, from) in symbols.iter_mut().skip(start.into()).zip(bits) {
                    *to = f32::from_bits(from);
                }
                let _ = decoder.packet(&symbols);
                if stream {
                    events.push(frame(decoder.stream(&symbols), true));
                } else {
                    // The receiver drops an LSF with a bad CRC.
                    let (lsf, _) = decoder.lsf(&symbols);
                    events.extend(lsf.crc_ok().then_some(Event::Lsf(lsf)));
                }
            }
            Op::Lsf {
                ours,
                voice,
                mut lsd,
                damage,
            } => {
                if ours {
                    lsd[6..12].copy_from_slice(&m17_sys::address("W1AW").unwrap());
                }
                if voice {
                    lsd[12..14].copy_from_slice(&[0, 5]);
                }
                lsf = Lsf::from_lsd(&lsd);
                let (got, _) = decoder.lsf(&received(&m17_sys::lsf_frame(&lsf), &damage));
                assert!(!damage.is_empty() || got == lsf);
                events.extend(got.crc_ok().then_some(Event::Lsf(got)));
            }
            Op::Stream {
                payload,
                lich,
                number,
                synced,
                damage,
            } => {
                let made = m17_sys::stream_frame(&payload, &lsf, lich % 6, number).unwrap();
                let got = decoder.stream(&received(&made, &damage));
                if damage.is_empty() {
                    assert_eq!((got.payload, got.frame_number), (payload, number));
                    assert_eq!(got.lich.map(|l| l.0), Some(lich % 6));
                }
                events.push(frame(got, synced));
            }
            Op::Repeat { number, count } => {
                let made = m17_sys::stream_frame(&[7; 16], &lsf, 0, number).unwrap();
                let got = decoder.stream(&received(&made, &[]));
                let count = count.min(left);
                left -= count;
                events.extend((0..count).map(|_| frame(got, true)));
            }
            Op::Packet {
                first,
                data,
                last,
                counter,
                damage,
            } => {
                if first {
                    assembler = Assembler::default();
                }
                let made = m17_sys::packet_frame(&data, last, counter % 32).unwrap();
                let got = decoder.packet(&received(&made, &damage));
                if damage.is_empty() {
                    let got = (got.data, got.last, got.counter);
                    assert_eq!(got, (data, last, counter % 32));
                }
                if let Some(packet) = assembler.push(&got) {
                    assert!((1..=MAX_BYTES).contains(&packet.len()));
                    events.push(Event::Packet(packet));
                }
                events.push(Event::PacketFrame {
                    synced: true,
                    signal,
                });
            }
            Op::Contents(packet) => {
                let (kind, text) = (split(&packet), text(&packet));
                assert!(text.is_none() || kind.is_some_and(|(kind, _)| kind == 5));
                assert!(describe(&packet).is_ascii());
            }
            Op::End(timed_out) => events.push(Event::End { timed_out }),
        }

        let mut actions = Vec::new();
        for event in &events {
            if let Event::Lsf(lsf) = event {
                for (name, address) in [(lsf.src(), &lsf.0[6..12]), (lsf.dst(), &lsf.0[..6])] {
                    assert!(
                        name.len() < 11 && name.bytes().all(|b| b.is_ascii_graphic() || b == b' ')
                    );
                    if let Ok(again) = m17_sys::address(&name) {
                        assert_eq!(m17_sys::callsign(&again), name, "{address:02x?}");
                    }
                }
            }
            relay.process(event, &mut actions);
        }
        for action in actions {
            let Action::Send(packet) = action else {
                continue;
            };
            assert_eq!(StreamPacket::parse(&packet.to_bytes()), Some(packet));
            assert!(packet.lsf.src().contains("W1AW"), "relayed somebody else");
            // A stream in the open, with voice, data or both.
            let kind = packet.lsf.type_field();
            assert_eq!(kind & 0b11001, 1, "encrypted or no stream");
            assert_ne!(kind & 0b110, 0, "nothing known in it");
            if stream_id.replace(packet.stream_id) != Some(packet.stream_id) {
                sent = 0;
            }
            sent += 1;
            assert!(sent <= MAX_FRAMES, "longer than 180 s");
        }
    }
});
