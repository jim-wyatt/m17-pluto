//! Hostile transmissions, after the receiver: what is relayed and what is sent
//! back as an echo, connected as in `hotspot::run`.
#![no_main]

use arbitrary::Arbitrary;
use hotspot::{
    air::{Air, Order},
    relay::{Action, MAX_FRAMES, Recorder, Relay},
    status::Packet,
};
use libfuzzer_sys::fuzz_target;
use m17_net::packet::{PacketDatagram, StreamPacket};
use m17_phy::rx::{Event, Signal};
use m17_sys::{Lsf, StreamFrame, meta::Text};
use std::time::{Duration, Instant};

#[derive(Arbitrary, Debug)]
enum Op {
    /// From somebody who may be relayed. Bits of TYPE as they come.
    Allowed {
        echo: bool,
        packet: bool,
        kind: u16,
    },
    Lsf([u8; 28]),
    /// `count` frames with numbers `step` apart.
    Frames {
        number: u16,
        step: i8,
        count: u16,
        synced: bool,
    },
    Packet {
        frames: u8,
        packet: Vec<u8>,
    },
    End {
        timed_out: bool,
    },
}

fuzz_target!(|input: (u16, Option<u8>, bool, Vec<Op>)| {
    let (first_id, can, legacy, ops) = input;
    let can = can.map(|can| can & 0xF);
    let to = m17_sys::address("M17-ABC A").unwrap();
    let mut relay = Relay::new(&["W1AW".into()], first_id)
        .only_can(can)
        .to(legacy.then_some(to));
    let mut recorder = Recorder::default();
    let mut air = Air::new("W1AW", None, 0).unwrap();
    let mut now = Instant::now();
    let mut text = Text::default();
    let (mut heard, mut open) = (0u32, None::<u16>);
    let mut left = 10_000u16;
    let signal = Signal {
        offset_hz: 0.0,
        deviation_hz: 2400.0,
    };
    for op in ops {
        let events = match op {
            Op::Allowed { echo, packet, kind } => {
                let to = if echo { "ECHO" } else { "@ALL" };
                let kind = if packet { kind & !1 } else { kind | 1 };
                vec![Event::Lsf(Lsf::new("W1AW", to, kind).unwrap())]
            }
            Op::Lsf(lsd) => vec![Event::Lsf(Lsf::from_lsd(&lsd))],
            Op::Frames {
                number,
                step,
                count,
                synced,
            } => {
                let count = count.min(left);
                left -= count;
                (0..count)
                    .map(|i| Event::Frame {
                        frame: StreamFrame {
                            frame_number: number.wrapping_add(i.wrapping_mul(step as u16)),
                            payload: [i as u8; 16],
                            lich: None,
                            metric: 0,
                        },
                        synced,
                        signal,
                    })
                    .collect()
            }
            Op::Packet { frames, packet } => {
                let frame = Event::PacketFrame {
                    synced: true,
                    signal,
                };
                let mut events = vec![frame; frames.into()];
                events.push(Event::Packet(packet));
                events
            }
            Op::End { timed_out } => vec![Event::End { timed_out }],
        };
        for event in events {
            let ends = matches!(event, Event::End { .. });
            heard += u32::from(matches!(event, Event::Frame { .. }));
            let mut actions = Vec::new();
            relay.process(&event, &mut actions);
            for action in actions {
                if let Action::Start(lsf, _) | Action::Meta(lsf) = &action {
                    let whole = text.push(lsf).unwrap_or_default();
                    assert!(whole.len() <= 52 && whole.len() % 13 == 0);
                    if let Some(p) = lsf.position() {
                        assert!(p.latitude.abs() < 90.1 && p.longitude.abs() < 180.1);
                    }
                    assert!(!lsf.kind().is_empty() && lsf.can() < 16);
                }
                if let Action::Packet(packet, _) = &action {
                    let text = Packet::new(packet).text.unwrap_or_default();
                    assert!(text.len() <= 1645 && !text.contains(char::is_control));
                }
                if let Action::Packet(_, Ok(d)) = &action {
                    // From somebody who may, in the open, and nothing else.
                    assert_eq!((&*d.lsf().src(), d.lsf().type_field() & 0x19), ("W1AW", 0));
                    assert!(!d.lsf().from_gateway());
                    assert_eq!(PacketDatagram::parse(&d.to_bytes()).as_ref(), Some(d));
                    assert_eq!(open, None);
                }
                let Action::Send(packet) = action else {
                    continue;
                };
                assert!(!packet.lsf.from_gateway() && packet.lsf.source_is_station());
                assert!(can.is_none_or(|can| can == packet.lsf.can()));
                assert!(
                    !legacy
                        || packet.lsf.0[..6] == to
                        || ["ECHO", "PARROT", "#PARROT"].contains(&&*packet.lsf.dst())
                );
                // The reflector takes one stream at a time, and not number 0.
                assert_ne!(packet.stream_id, 0);
                assert!(open.is_none_or(|id| id == packet.stream_id), "two at once");
                open = (!packet.is_last()).then_some(packet.stream_id);
                assert_eq!(StreamPacket::parse(&packet.to_bytes()), Some(packet));
                if packet.lsf.dst() == "ECHO" {
                    recorder.push(&packet);
                }
            }
            if !ends {
                continue;
            }
            assert_eq!(open, None, "the reflector still waits for the rest");
            let Some((lsf, payloads)) = recorder.take() else {
                heard = 0;
                continue;
            };
            // It never talks longer than whoever it answers.
            let most = heard + 1;
            heard = 0;
            assert!(
                payloads.len() as u32 <= most.min(MAX_FRAMES),
                "{} of {most}",
                payloads.len()
            );
            air.echo(now, &lsf, payloads);
            let mut orders = Vec::new();
            while !air.idle() {
                now += Duration::from_millis(40);
                let before = orders.len();
                air.poll(now, &mut orders);
                if orders[before..].contains(&Order::Unkey) {
                    air.finished(now);
                }
            }
            let symbols = |o: &&Order| matches!(o, Order::Symbols(_));
            let sent = orders.iter().filter(symbols).count() as u32;
            // Preamble, LSF and end marker as well.
            assert!(sent <= most + 3, "{sent} for {most}");
            now += Duration::from_secs(1);
        }
    }
});
