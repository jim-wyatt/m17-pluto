//! The parts without I/O.

use hotspot::{
    config::Config,
    playout::{FRAME_PERIOD, Playout, Step},
    relay::{Action, MAX_FRAMES, Recorder, Refusal, Relay, Totals},
    transmitter::Permit,
};
use m17_net::packet::{LAST_FRAME, PacketDatagram, StreamPacket};
use m17_phy::rx::{Event, Signal};
use m17_sys::{Lsf, StreamFrame, TYPE_VOICE_STREAM};
use std::time::{Duration, Instant};

const MS: Duration = Duration::from_millis(1);

fn lsf(src: &str, kind: u16) -> Lsf {
    Lsf::new(src, "@ALL", kind).unwrap()
}

fn heard(frame_number: u16, synced: bool) -> Event {
    Event::Frame {
        frame: StreamFrame {
            frame_number,
            payload: [frame_number as u8; 16],
            lich: None,
            metric: 0,
        },
        synced,
        signal: Signal {
            offset_hz: 0.0,
            deviation_hz: 2400.0,
        },
    }
}

fn relay(events: &[Event]) -> Vec<Action> {
    let mut relay = Relay::new(&["w1aw".into()], 6);
    let mut out = Vec::new();
    events.iter().for_each(|e| relay.process(e, &mut out));
    out
}

fn sent(actions: &[Action]) -> Vec<u16> {
    actions
        .iter()
        .filter_map(|a| match a {
            Action::Send(p) => Some(p.frame_number),
            _ => None,
        })
        .collect()
}

#[test]
fn relays_only_listed_callsigns_in_the_open() {
    let verdict = |src: &str, kind| {
        let out = relay(&[Event::Lsf(lsf(src, kind)), heard(LAST_FRAME, true)]);
        let Action::Start(_, verdict) = out[0] else {
            panic!("{out:?}")
        };
        assert_eq!(sent(&out).len(), usize::from(verdict.is_ok()));
        verdict
    };
    assert_eq!(verdict("W1AW", TYPE_VOICE_STREAM), Ok(()));
    assert_eq!(verdict("W1AW H", TYPE_VOICE_STREAM), Ok(()));
    assert_eq!(verdict("W1AW-7", TYPE_VOICE_STREAM), Ok(()));
    for whole in [
        "W1AW    H",
        "W1AW-4H",
        "W1AW/P",
        "W1AW/3A",
        "EA8/W1AW",
        "F/W1AW",
    ] {
        assert_eq!(verdict(whole, TYPE_VOICE_STREAM), Ok(()), "{whole}");
    }
    // Voice and data, and CAN 5.
    assert_eq!(verdict("W1AW", 0x0007 | 5 << 7), Ok(()));
    for other in ["W1AWX", "W1A", "N0CALL", "#W1AW", "EA8/N0CAL", "N0CAL/W1"] {
        if let Ok(lsf) = Lsf::new(other, "@ALL", TYPE_VOICE_STREAM) {
            let out = relay(&[Event::Lsf(lsf), heard(0, true)]);
            assert_eq!(out, [Action::Start(lsf, Err(Refusal::Callsign))]);
        }
    }
    // Reserved bits.
    assert_eq!(verdict("W1AW", 0xF005), Ok(()));
    for encryption in 1..4 {
        let kind = TYPE_VOICE_STREAM | encryption << 3;
        assert_eq!(verdict("W1AW", kind), Err(Refusal::Encrypted));
    }
    // Data alone, and the reserved kind.
    assert_eq!(verdict("W1AW", 0x0003), Ok(()));
    assert_eq!(verdict("W1AW", 0x0003 | 1 << 3), Err(Refusal::Encrypted));
    assert_eq!(verdict("W1AW", 0x0001), Err(Refusal::Unknown));
    // What only hotspots and repeaters send, whoever it is.
    for src in ["W1AW", "N0CALL"] {
        assert_eq!(verdict(src, 0x0005 | 2 << 5), Err(Refusal::Gateway));
    }
}

#[test]
fn another_channel_access_number_can_stay_local() {
    let verdict = |only, can: u16, kind| {
        let mut relay = Relay::new(&["W1AW".into()], 6).only_can(only);
        let mut out = Vec::new();
        relay.process(&Event::Lsf(lsf("W1AW", kind | can << 7)), &mut out);
        let [Action::Start(_, verdict)] = out[..] else {
            panic!("{out:?}")
        };
        verdict
    };
    for can in 0..16 {
        for kind in [TYPE_VOICE_STREAM, 0] {
            assert_eq!(verdict(None, can, kind), Ok(()));
            assert_eq!(verdict(Some(can as u8), can, kind), Ok(()));
            let other = Some((can as u8 + 1) % 16);
            assert_eq!(verdict(other, can, kind), Err(Refusal::Can));
        }
    }
}

/// M17_spec 2.2.0, "Lost Frames": "A receiver shall not present a substitute frame as a
/// received frame (e.g. to a relay, recorder or data consumer)".
#[test]
fn nothing_is_made_up_in_a_stream_with_data() {
    for kind in [0x0003, 0x0007] {
        let over = |events: &[Event]| {
            let start = Event::Lsf(lsf("W1AW", kind));
            let end = Event::End { timed_out: true };
            let out = relay(&[&[start], events, &[end]].concat());
            let got = |a: &Action| match a {
                Action::Send(p) => Some((p.frame_number, p.payload[0])),
                _ => None,
            };
            out.iter().filter_map(got).collect::<Vec<_>>()
        };
        // Whole.
        let whole = over(&[heard(0, true), heard(1, true), heard(2 | LAST_FRAME, true)]);
        assert_eq!(whole, [(0, 0), (1, 1), (2 | LAST_FRAME, 2)]);
        // With a gap, and without an end: the last one that came is the last one.
        let gap = over(&[
            heard(0, true),
            heard(1, false),
            heard(2, true),
            heard(3, false),
        ]);
        assert_eq!(gap, [(0, 0), (2 | LAST_FRAME, 2)]);
        assert_eq!(over(&[heard(0, true)]), [(LAST_FRAME, 0)]);
        assert_eq!(over(&[heard(0, false)]), []);
    }
    // Too long, and in the middle of another.
    let mut events = vec![Event::Lsf(lsf("W1AW", 0x0003))];
    events.extend((0..MAX_FRAMES as u16 + 5).map(|n| heard(n, true)));
    let numbers = sent(&relay(&events));
    assert_eq!(numbers.len(), MAX_FRAMES as usize);
    assert_eq!(
        numbers.last(),
        Some(&((MAX_FRAMES as u16 - 1) | LAST_FRAME))
    );
    let other = Event::Lsf(lsf("W1AW", TYPE_VOICE_STREAM));
    let events = [
        Event::Lsf(lsf("W1AW", 3)),
        heard(0, true),
        heard(1, true),
        other,
    ];
    assert_eq!(sent(&relay(&events)), [0, 1 | LAST_FRAME]);
}

#[test]
fn streams_can_be_addressed_to_the_reflector() {
    let to = |name: &str, module: char, dst: &str, kind: u16, events: &[Event]| {
        let config = Config::parse(&format!(
            "callsign = \"W1AW\"\n[reflector]\nhost = \"h\"\nmodule = \"{module}\"\n\
             name = \"{name}\"\nlegacy_destination = true"
        ))
        .unwrap();
        let destination = config.reflector.unwrap().destination();
        let mut relay = Relay::new(&["W1AW".into()], 6).to(destination);
        let mut out = Vec::new();
        let start = Lsf::new("W1AW", dst, kind).unwrap();
        for event in [&[Event::Lsf(start)], events].concat() {
            relay.process(&event, &mut out);
        }
        // What the page and the log say stays as it was sent.
        assert_eq!(out[0], Action::Start(start, Ok(())));
        let sent = out.iter().filter_map(|a| match a {
            Action::Send(p) => Some(p.lsf),
            _ => None,
        });
        let sent: Vec<_> = sent.collect();
        assert!(
            sent.iter()
                .all(|l| l.crc_ok() && l.0[6..28] == start.0[6..28])
        );
        sent.iter().map(Lsf::dst).collect::<Vec<_>>()
    };
    // Not by itself: a name is also for what goes on the air.
    let name = "callsign = \"W1AW\"\n[reflector]\nhost = \"h\"\nmodule = \"C\"\nname = \"M17-ABC\"";
    let reflector = Config::parse(name).unwrap().reflector.unwrap();
    assert_eq!(reflector.destination(), None);
    let end = Event::End { timed_out: true };
    let over = [heard(0, true), end];
    let voice = TYPE_VOICE_STREAM;
    // The second is the end that was made up.
    assert_eq!(to("M17-ABC", 'C', "@ALL", voice, &over), ["M17-ABC C"; 2]);
    assert_eq!(
        to("m17-abc a", 'C', "N0CALL", voice, &over),
        ["M17-ABC C"; 2]
    );
    assert_eq!(to("URFABC", 'Z', "@ALL", 3, &over), ["URFABC  Z"]);
    for name in ["ECHO", "PARROT", "#PARROT"] {
        assert_eq!(to("M17-ABC", 'C', name, voice, &over), [name; 2]);
    }
}

#[test]
fn relays_only_listed_callsigns_with_plain_packets() {
    let text = b"\x05Hi\0";
    let verdict = |src: &str, kind, packet: &[u8]| {
        let lsf = lsf(src, kind);
        let out = relay(&[Event::Lsf(lsf), Event::Packet(packet.to_vec())]);
        let [Action::Start(_, start), Action::Packet(heard, datagram)] = &out[..] else {
            panic!("{out:?}")
        };
        assert_eq!(heard, packet);
        if let Ok(d) = datagram {
            // Unchanged.
            assert_eq!((d.lsf(), d.packet()), (&lsf, packet));
        }
        let datagram = datagram.as_ref().map(|_| ()).map_err(|why| *why);
        if datagram != Err(Refusal::NoType) {
            assert_eq!(*start, datagram);
        }
        datagram
    };
    for ok in ["W1AW", "W1AW    H", "W1AW-7"] {
        assert_eq!(verdict(ok, 0, text), Ok(()));
    }
    // CAN 5, reserved bits, and another type.
    assert_eq!(verdict("W1AW", 5 << 7, text), Ok(()));
    assert_eq!(verdict("W1AW", 0xF006, text), Ok(()));
    assert_eq!(verdict("W1AW", 0, b"\xF0\x92\x8D\x85\x01"), Ok(()));
    assert_eq!(verdict("N0CALL", 0, text), Err(Refusal::Callsign));
    for encryption in 1..4 {
        let kind = encryption << 3;
        assert_eq!(verdict("W1AW", kind, text), Err(Refusal::Encrypted));
    }
    assert_eq!(verdict("W1AW", 2 << 5, text), Err(Refusal::Gateway));
    for bad in [&b"\x05"[..], b"\xFFHi", b""] {
        assert_eq!(verdict("W1AW", 0, bad), Err(Refusal::NoType));
    }
    // One of our own comes without its link setup, and none belongs in a stream.
    let packet = Event::Packet(text.to_vec());
    assert_eq!(relay(std::slice::from_ref(&packet)), []);
    let stream = Event::Lsf(lsf("W1AW", TYPE_VOICE_STREAM));
    assert_eq!(relay(&[stream, packet]).len(), 1);
    // Its end says when there was no whole one, unless it is none of our business.
    let end = Event::End { timed_out: false };
    let damaged = |kind, packet: Option<&[u8]>| {
        let mut events = vec![Event::Lsf(lsf("N0CALL", kind))];
        events.extend(packet.map(|p| Event::Packet(p.to_vec())));
        events.push(end.clone());
        relay(&events).contains(&Action::Damaged)
    };
    assert!(damaged(0, None) && !damaged(0, Some(text)));
    assert!(!damaged(1 << 3, None) && !damaged(TYPE_VOICE_STREAM, None));
    // Nor do voice frames after the link setup of a packet.
    let out = relay(&[Event::Lsf(lsf("W1AW", 0)), heard(0, true), heard(1, false)]);
    assert_eq!(out.len(), 1);
}

#[test]
fn a_packet_goes_to_the_reflector_whole() {
    let signal = Signal {
        offset_hz: 0.0,
        deviation_hz: 2400.0,
    };
    let from = lsf("W1AW", 0);
    let mut relay = Relay::new(&["W1AW".into()], 6);
    let mut out = Vec::new();
    for event in [
        Event::Lsf(from),
        Event::PacketFrame {
            synced: true,
            signal,
        },
        Event::PacketFrame {
            synced: false,
            signal,
        },
        Event::Packet(b"\x05Hi\0".to_vec()),
        Event::End { timed_out: false },
        // The next one is relayed as ever.
        Event::Lsf(lsf("W1AW", TYPE_VOICE_STREAM)),
        heard(LAST_FRAME, true),
    ] {
        relay.process(&event, &mut out);
    }
    let totals = Totals {
        frames: 2,
        lost: 1,
        timed_out: false,
    };
    assert_eq!(
        out[..3],
        [
            Action::Start(from, Ok(())),
            Action::Packet(
                b"\x05Hi\0".to_vec(),
                Ok(PacketDatagram::new(from, b"\x05Hi\0".to_vec()).unwrap())
            ),
            Action::End(totals),
        ]
    );
    assert_eq!(sent(&out), [LAST_FRAME]);
}

#[test]
fn frames_that_were_not_received_become_gaps() {
    let last = 4 | LAST_FRAME;
    let out = relay(&[
        Event::Lsf(lsf("W1AW", TYPE_VOICE_STREAM)),
        heard(0, true),
        heard(0x9234, false),
        // Synced, but with a damaged number and a false end flag.
        heard(0xFFFF, true),
        heard(3, true),
        heard(last, true),
        Event::End { timed_out: false },
    ]);
    assert_eq!(sent(&out), [0, 2, 3, last]);
    assert_eq!(
        out.last(),
        Some(&Action::End(Totals {
            frames: 5,
            lost: 1,
            timed_out: false
        }))
    );
}

#[test]
fn joins_late_and_gives_each_transmission_its_own_id() {
    let over = |first| {
        [
            heard(first, true),
            Event::Lsf(lsf("W1AW", TYPE_VOICE_STREAM)),
            heard(first + 1, true),
            Event::End { timed_out: true },
        ]
    };
    let out = relay(&[over(100), over(7)].concat());
    // Neither had an end of its own.
    assert_eq!(sent(&out), [101, 102 | LAST_FRAME, 8, 9 | LAST_FRAME]);
    let ids: Vec<_> = out
        .iter()
        .filter_map(|a| match a {
            Action::Send(p) => Some(p.stream_id),
            _ => None,
        })
        .collect();
    assert!(ids[0] == ids[1] && ids[1] != ids[2] && ids[2] == ids[3]);
}

#[test]
fn metadata_may_change_but_the_source_may_not() {
    let first = lsf("W1AW", TYPE_VOICE_STREAM);
    let mut lsd: [u8; 28] = first.0[..28].try_into().unwrap();
    lsd[20] = 1;
    let text = Lsf::from_lsd(&lsd);
    let out = relay(&[Event::Lsf(first), Event::Lsf(text), heard(0, true)]);
    assert_eq!(out[1], Action::Meta(text));
    assert!(matches!(out[2..], [Action::Send(p)] if p.lsf == text));
    let other = lsf("N0CALL", TYPE_VOICE_STREAM);
    let out = relay(&[Event::Lsf(first), Event::Lsf(other), heard(0, true)]);
    assert_eq!(sent(&out), []);
}

/// "In a simple round robin manner", says M17_spec 2.2.0 of text and position, and
/// each says in TYPE what it is.
#[test]
fn text_and_position_may_take_turns() {
    let [text, position, encrypted, longer_key] = [0, 1 << 5, 1 << 3, 1 << 3 | 1 << 5]
        .map(|kind| Event::Lsf(lsf("W1AW", TYPE_VOICE_STREAM | kind)));
    let mut events = Vec::new();
    for n in 0..24 {
        if n % 6 == 0 {
            events.push([&text, &position][n / 6 % 2].clone());
        }
        events.push(heard(n as u16, true));
    }
    let out = relay(&events);
    let starts = |out: &[Action]| {
        let start = |a: &&Action| matches!(a, Action::Start(..));
        out.iter().filter(start).count()
    };
    // One transmission, and no end made up in the middle of it.
    assert_eq!(starts(&out), 1);
    assert_eq!(sent(&out), (0..24).collect::<Vec<_>>());
    let types = |out: &[Action]| -> Vec<u16> {
        let sent = out.iter().filter_map(|a| match a {
            Action::Send(p) => Some(p.lsf.type_field() >> 5 & 3),
            _ => None,
        });
        sent.collect()
    };
    assert_eq!(types(&out)[5..7], [0, 1]);
    // With encryption the same bits are the length of the key.
    assert_eq!(starts(&relay(&[encrypted, longer_key])), 2);
}

/// The first link setup does not always have the callsigns.
#[test]
fn another_hotspot_is_cut_off_as_soon_as_it_shows() {
    let plain = lsf("W1AW", TYPE_VOICE_STREAM);
    let gateway = lsf("W1AW", TYPE_VOICE_STREAM | 2 << 5);
    let mut events = vec![Event::Lsf(plain), heard(0, true), heard(1, true)];
    events.extend([Event::Lsf(gateway), heard(2, true)]);
    // It does not start again in the same transmission.
    events.extend([Event::Lsf(plain), heard(3, true)]);
    let out = relay(&events);
    // The reflector gets an end, still without the callsigns.
    assert_eq!(sent(&out), [0, 1, 2 | LAST_FRAME]);
    let from = |a: &Action| matches!(a, Action::Send(p) if p.lsf != plain);
    assert!(!out.iter().any(from));
    let cuts = out.iter().filter(|a| matches!(a, Action::Cut(_)));
    assert_eq!(cuts.collect::<Vec<_>>(), [&Action::Cut(Refusal::Gateway)]);
}

#[test]
fn a_stuck_transmitter_is_cut_off() {
    let mut events = vec![Event::Lsf(lsf("W1AW", TYPE_VOICE_STREAM))];
    events.extend((0..MAX_FRAMES as u16 + 500).map(|n| heard(n, true)));
    let out = relay(&events);
    let sent = sent(&out);
    assert_eq!(sent.len(), MAX_FRAMES as usize);
    assert_eq!(sent.last(), Some(&((MAX_FRAMES as u16 - 1) | LAST_FRAME)));
    assert_eq!(out.last(), Some(&Action::Cut(Refusal::TooLong)));
}

fn packet(stream_id: u16, frame_number: u16) -> StreamPacket {
    StreamPacket {
        stream_id,
        lsf: lsf("N0CALL", TYPE_VOICE_STREAM),
        frame_number,
        payload: [frame_number as u8; 16],
    }
}

/// Feed frames at their times in ms, and list what plays when: the frame number,
/// -1 for a missing one, `S` for a start and `E` for an end.
fn play(delay: u64, arrivals: &[(u32, StreamPacket)], close: Option<(u32, u16)>) -> Vec<String> {
    // Leave room for times before the first one.
    let start = Instant::now();
    let mut playout = Playout::new(Duration::from_millis(delay));
    let (mut out, mut steps) = (Vec::new(), Vec::new());
    for t in 0..5000 {
        let now = start + t * MS;
        for (_, p) in arrivals.iter().filter(|a| a.0 == t) {
            playout.push(now, *p);
        }
        if let Some((at, id)) = close
            && at == t
        {
            playout.close(id);
        }
        playout.poll(now, &mut steps);
        for step in steps.drain(..) {
            out.push(match step {
                Step::Start(_) => format!("{t} S"),
                Step::Frame(Some(p)) => format!("{t} {}", p.frame_number & !LAST_FRAME),
                Step::Frame(None) => format!("{t} -1"),
                Step::End => format!("{t} E"),
            });
        }
    }
    assert_eq!(playout.next_due(), None);
    out
}

#[test]
fn uneven_arrivals_play_evenly() {
    let arrivals = [
        (0, packet(1, 0)),
        (130, packet(1, 2)),
        (131, packet(1, 1)),
        (190, packet(1, 4 | LAST_FRAME)),
    ];
    assert_eq!(
        play(100, &arrivals, None),
        [
            "100 S", "100 0", "140 1", "180 2", "220 -1", "260 4", "260 E"
        ]
    );
}

#[test]
fn an_overtaken_first_frame_still_plays_first() {
    let arrivals = [
        (0, packet(1, 1)),
        (10, packet(1, 0)),
        (40, packet(1, 2 | LAST_FRAME)),
    ];
    assert_eq!(
        play(100, &arrivals, None),
        ["60 S", "60 0", "100 1", "140 2", "140 E"]
    );
}

#[test]
fn a_late_frame_is_dropped_even_if_it_is_the_last() {
    let arrivals = [(0, packet(1, 0)), (300, packet(1, 1 | LAST_FRAME))];
    let got = play(100, &arrivals, None);
    assert_eq!(got[..3], ["100 S", "100 0", "140 -1"]);
    assert!(got.last().unwrap().ends_with('E'));
}

#[test]
fn a_silent_sender_ends_when_the_client_says_so() {
    let arrivals = [(0, packet(1, 0)), (40, packet(1, 1))];
    assert_eq!(
        play(100, &arrivals, Some((200, 1))),
        ["100 S", "100 0", "140 1", "180 -1", "220 E"]
    );
}

#[test]
fn streams_queue_up_without_mixing() {
    let arrivals = [
        (0, packet(1, 0)),
        (0, packet(1, 1 | LAST_FRAME)),
        (1, packet(2, 9)),
        (2, packet(2, 10 | LAST_FRAME)),
    ];
    assert_eq!(
        play(100, &arrivals, None),
        [
            "100 S", "100 0", "140 1", "140 E", "141 S", "141 9", "180 10", "180 E"
        ]
    );
}

#[test]
fn frame_numbers_wrap_in_playout() {
    let arrivals: Vec<_> = [0x7FFE, 0x7FFF, 0, 1 | LAST_FRAME]
        .iter()
        .enumerate()
        .map(|(i, n)| (40 * i as u32, packet(1, *n)))
        .collect();
    let got = play(100, &arrivals, None);
    assert_eq!(got[1..5], ["100 32766", "140 32767", "180 0", "220 1"]);
}

#[test]
fn hostile_frame_numbers_do_not_stall_or_panic() {
    let mut playout = Playout::new(200 * MS);
    let start = Instant::now();
    let (mut x, mut steps) = (1u32, Vec::new());
    for t in 0..200_000u32 {
        x = x.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        let now = start + t * MS;
        playout.push(now, packet((x >> 30) as u16, (x >> 8) as u16));
        if x.is_multiple_of(97) {
            playout.close((x >> 30) as u16);
        }
        playout.poll(now, &mut steps);
        assert!(steps.len() < 100);
        steps.clear();
    }
    let _ = FRAME_PERIOD;
}

/// Found by fuzzing: 100 packets in 0.1 s played for 13 minutes.
#[test]
fn numbers_far_apart_do_not_fill_many_minutes() {
    let mut playout = Playout::new(200 * MS);
    let start = Instant::now();
    for i in 0..100 {
        playout.push(start + i * MS, packet(1, i as u16 * 200));
    }
    playout.close(1);
    assert!(playout.refused() > 90);
    let mut steps = Vec::new();
    for t in 0..6000 {
        playout.poll(start + t * MS, &mut steps);
    }
    assert_eq!(steps.last(), Some(&Step::End));
    assert_eq!(playout.next_due(), None);
}

#[test]
fn configuration_is_checked() {
    let example = include_str!("../../../hotspot.example.toml");
    assert!(Config::parse(example).unwrap_err().contains("callsign"));
    let filled = example.replace("callsign = \"\"", "callsign = \"W1AW\"");
    let config = Config::parse(&filled).unwrap();
    assert_eq!(
        (config.radio.frequency_mhz, config.reflector),
        (441.150, None)
    );

    // The commented settings have to be right too.
    let all = filled
        .replace("# [reflector]", "[reflector]")
        .replace("# [web]", "[web]")
        .replace("# gain_db", "gain_db");
    let all: String = all
        .lines()
        .map(|l| match l.strip_prefix("# ") {
            Some(setting) if setting.contains(" = ") => format!("{setting}\n"),
            _ => format!("{l}\n"),
        })
        .collect();
    let config = Config::parse(&all).unwrap();
    assert_eq!(config.relay_from(), ["W1AW", "N0CALL"]);
    assert_eq!(config.radio.gain_db, Some(40.0));
    assert!(config.web.is_some());

    let reflector = "callsign = \"W1AW\"\n[reflector]\nhost = \"h\"\nmodule = \"A\"\n";
    assert_eq!(Config::parse(reflector).unwrap().relay_from(), ["W1AW"]);
    for (callsign, extra, link) in [
        ("W1AW", "", "W1AW    H"),
        ("N0CALL-1", "", "N0CALL-1H"),
        ("N0CALL-12", "", "N0CALL-12"),
        ("W1AW", "suffix = \"R\"", "W1AW    R"),
        ("W1AW", "suffix = \"\"", "W1AW"),
        ("W1AW", "listen_only = true", "W1AW"),
    ] {
        let text = format!("{}{extra}", reflector.replace("W1AW", callsign));
        let config = Config::parse(&text).unwrap();
        assert_eq!(config.link_callsign(), link);
        assert_eq!(config.callsign, callsign);
    }
    // M17 has no small letters, and an IPv6 address is full of colons.
    let small = "callsign = \"w1aw l\"\n[reflector]\nhost = \"::1\"\nmodule = \"a\"\n\
        name = \"m17-abc a\"\nsuffix = \"h\"\nrelay_from = [\"n0call\"]";
    let config = Config::parse(small).unwrap();
    assert_eq!(config.callsign, "W1AW L");
    assert_eq!(config.relay_from(), ["N0CALL"]);
    let r = config.reflector.unwrap();
    assert_eq!((r.module, r.suffix.as_str()), ('A', "H"));
    assert_eq!(r.name.as_deref(), Some("M17-ABC A"));
    for bad in [
        "callsign = \"W1AW\"\n[reflector]\nhost = \"h\"\nmodule = \"A\"\nsuffix = \" H\"",
        "callsign = \"W1AW\"\nspelling = 1",
        "callsign = \"@ALL\"",
        "callsign = \"W1AW\"\n[radio]\nfrequency_mhz = 44.1",
        "callsign = \"W1AW\"\n[radio]\nppm = nan",
        "callsign = \"ECHO\"",
        "callsign = \"W1 AW\"",
        "callsign = \"W1\"",
        "callsign = \"W1AW\"\n[radio]\nuri = \"192.168.2.1\"",
        "callsign = \"W1AW\"\n[radio]\ngain_db = 100",
        "callsign = \"W1AW\"\n[reflector]\nhost = \"h\"\nmodule = \"1\"",
        "callsign = \"W1AW\"\n[reflector]\nhost = \"h:17000\"\nmodule = \"A\"",
        "callsign = \"W1AW\"\n[reflector]\nhost = \"h\"\nport = 0\nmodule = \"A\"",
        "callsign = \"W1AW L\"\n[reflector]\nhost = \"h\"\nmodule = \"A\"\nlisten_only = true",
        "callsign = \"W1AW\"\n[reflector]\nhost = \"\"\nmodule = \"A\"",
        "callsign = \"W1AW\"\n[reflector]\nhost = \"h\"\nmodule = \"A\"\nbuffer_ms = 5000",
        "callsign = \"W1AW\"\n[reflector]\nhost = \"h\"\nmodule = \"A\"\nrelay_from = [\"?\"]",
    ] {
        assert!(Config::parse(bad).is_err(), "{bad}");
    }
}

#[test]
fn mistakes_are_explained_in_plain_words() {
    let reflector = "[reflector]\nhost = \"h\"\nmodule =";
    for (text, want) in [
        (
            "[radio]\nfrequency_mhz = \"441.15\"",
            "line 3: radio.frequency_mhz must be a number, without quotes",
        ),
        (
            "[web]\nlisten = \"localhost:8017\"",
            "line 3: web.listen must be an IP address and port, such as 127.0.0.1:8017",
        ),
        (
            "[web]\nlisten = 8017",
            "line 3: web.listen must be an IP address and port, such as 127.0.0.1:8017",
        ),
        (
            "[transmit]\nenabled = \"true\"",
            "line 3: transmit.enabled must be true or false, without quotes",
        ),
        (
            "[transmit]\ncan = \"0\"",
            "line 3: transmit.can must be a whole number, without quotes",
        ),
        (
            "[transmit]\ncan = -1",
            "line 3: transmit.can: invalid value: integer `-1`, expected u8",
        ),
        (
            &format!("{reflector} \"AB\""),
            "line 4: reflector.module must be one letter in quotes",
        ),
        (
            &format!("{reflector} \"A\"\nrelay_from = \"W1AW\""),
            "line 5: reflector.relay_from must be a list, such as [\"W1AW\"]",
        ),
        (
            "[web]\nhosts = \"pluto\"",
            "line 3: web.hosts must be a list, such as [\"pluto.example\"]",
        ),
        (
            "[reflector]\nmodule = \"A\"",
            "line 2: reflector.host is missing",
        ),
        ("[radio]\ncan = 16", "radio.can must be 0 to 15"),
        (
            "[transmit]\npacket_types = 5",
            "line 3: transmit.packet_types must be a list, such as [5, 2]",
        ),
        (
            "[transmit]\npacket_types = [\"SMS\"]",
            "line 3: transmit.packet_types must be a whole number, without quotes",
        ),
        (
            "[transmit]\npacket_types = [2097152]",
            "transmit.packet_types must be numbers from 0 to 2097151",
        ),
        (
            "[transmit]\npackets = true\npacket_types = []",
            "transmit.packets needs a type in transmit.packet_types",
        ),
        (
            &format!("{reflector} \"A\"\nlegacy_destination = true"),
            "reflector.legacy_destination needs reflector.name, such as \"M17-ABC A\"",
        ),
        (
            &format!("{reflector} \"A\"\nname = \"M17-ABCDE\"\nlegacy_destination = true"),
            "reflector.legacy_destination needs reflector.name, such as \"M17-ABC A\"",
        ),
        (
            "[radio]\nuri = 5",
            "line 3: radio.uri must be text in quotes",
        ),
    ] {
        let error = Config::parse(&format!("callsign = \"W1AW\"\n{text}")).unwrap_err();
        assert_eq!(error, want);
    }
    let error = Config::parse("[radio]\nppm = 1.0").unwrap_err();
    assert_eq!(error, "callsign is missing");
}

#[test]
fn a_callsign_in_small_letters_is_the_same_callsign() {
    let config = Config::parse("callsign = \"w1aw\"").unwrap();
    assert_eq!(config.callsign, "W1AW");
    assert_eq!(config.relay_from(), ["W1AW"]);
}

#[test]
fn advice_fits_where_the_hotspot_runs() {
    let advice = |uri: &str| {
        let text = format!("callsign = \"W1AW\"\n[radio]\nuri = \"{uri}\"");
        Config::parse(&text).unwrap().radio.advice()
    };
    let usb = advice("ip:192.168.3.1");
    assert!(usb.contains("iio_info -u ip:192.168.3.1") && usb.contains("driver"));
    let board = advice("local:");
    assert!(board.contains("iio_info -u local:") && !board.contains("driver"));
    let pi = advice("sx1255:");
    assert!(pi.contains("arecord -l") && !pi.contains("Pluto"));
    for text in [usb, board, pi] {
        assert!(text.contains("only one program"), "{text}");
        assert!(text.contains("docs/troubleshooting.md"), "{text}");
    }
}

#[test]
fn an_sx1255_has_limits_of_its_own() {
    let parse = |uri: &str, rest: &str| {
        Config::parse(&format!(
            "callsign = \"W1AW\"\n[radio]\nuri = \"{uri}\"\n{rest}"
        ))
    };
    for (uri, rest, want) in [
        ("sx1255", "", "radio.uri: \"sx1255\" must start with"),
        ("sx1255:0", "", "radio.uri: \"sx1255:0\" must start with"),
        (
            "sx1255:",
            "frequency_mhz = 400.01",
            "radio.frequency_mhz must be 400.02 to 510, in MHz with an SX1255",
        ),
        (
            "sx1255:",
            "frequency_mhz = 510.1",
            "radio.frequency_mhz must be 400.02 to 510, in MHz with an SX1255",
        ),
        (
            "sx1255:",
            "gain_db = -1.0",
            "radio.gain_db must be 0 to 78 with an SX1255",
        ),
        (
            "sx1255:",
            "gain_db = 78.1",
            "radio.gain_db must be 0 to 78 with an SX1255",
        ),
        (
            "sx1255:",
            "[transmit]\ngain_db = -39.1",
            "transmit.gain_db must be -39 to -20 with an SX1255",
        ),
        (
            "sx1255:",
            "[transmit]\ngain_db = -19.9",
            "transmit.gain_db must be -39 to -20 with an SX1255",
        ),
        (
            "ip:192.168.2.1",
            "guard_port = \"/dev/ttyS1\"",
            "radio.guard_port is only for an SX1255, uri = \"sx1255:\"",
        ),
        (
            "sx1255:",
            "guard_port = \"ttyS1\"",
            "radio.guard_port must be a serial device, such as /dev/ttyS1",
        ),
        // A typing error of 2.0, and what puts 441.025 on the calling frequency.
        ("sx1255:", "ppm = 20.0", "radio.ppm must be -3 to 3 with an"),
        (
            "sx1255:",
            "ppm = -3.01",
            "radio.ppm must be -3 to 3 with an",
        ),
        (
            "ip:192.168.2.1",
            "ppm = -56.7",
            "radio.ppm must be -25 to 25,",
        ),
        ("local:", "ppm = 25.1", "radio.ppm must be -25 to 25,"),
        (
            "ip:192.168.2.1",
            "[transmit]\ngain_db = -90.0",
            "transmit.gain_db must be -89.75 to -20",
        ),
        ("ip:192.168.2.1", "gain_db = 74.0", "must be -10 to 73"),
        (
            "ip:192.168.2.1",
            "frequency_mhz = 69.9",
            "must be 70 to 6000, in MHz",
        ),
    ] {
        let error = parse(uri, rest).unwrap_err();
        assert!(error.contains(want), "{uri} {rest}: {error}");
    }
    parse("sx1255:", "frequency_mhz = 400.02\ngain_db = 78.0").unwrap();
    parse("sx1255:", "ppm = 3.0\n[transmit]\ngain_db = -39.0").unwrap();
    for port in ["", "/dev/ttyS1"] {
        let radio = parse("sx1255:", &format!("guard_port = \"{port}\"")).unwrap();
        assert_eq!(radio.radio.guard_port, port);
    }
    parse("ip:192.168.2.1", "ppm = -25.0").unwrap();
    parse("ip:192.168.2.1", "frequency_mhz = 145.0\ngain_db = -10.0").unwrap();
}

/// The same as for a Pluto.
#[test]
fn an_sx1255_needs_a_permit() {
    let permit = |mhz: &str, enabled: bool, flag: bool| {
        let text = format!(
            "callsign = \"W1AW\"\n[radio]\nuri = \"sx1255:\"\nfrequency_mhz = {mhz}\n\
             [transmit]\nenabled = {enabled}"
        );
        Permit::new(&Config::parse(&text).unwrap(), flag)
    };
    assert_eq!(
        permit("441.150", true, true).unwrap().frequency_hz(),
        441_150_000
    );
    for (mhz, enabled, flag, why) in [
        ("441.150", false, true, "transmit.enabled"),
        ("441.150", true, false, "--transmit"),
        ("441.000", true, true, "not a hotspot channel"),
        ("433.500", true, true, "not a hotspot channel"),
    ] {
        let refused = permit(mhz, enabled, flag).unwrap_err();
        assert!(refused.contains(why), "{refused}");
    }
}

#[test]
fn web_settings() {
    let parse = |web: &str| Config::parse(&format!("callsign = \"W1AW\"\n{web}"));
    assert_eq!(parse("").unwrap().web, None);
    let web = parse("[web]\n").unwrap().web.unwrap();
    assert_eq!(web.listen.to_string(), "127.0.0.1:8017");
    parse("[web]\nlisten = \"[::1]:80\"\n").unwrap();
    for listen in ["192.168.2.1:8017", "0.0.0.0:80", "[::]:80"] {
        let web = |password: &str| {
            parse(&format!(
                "[web]\nlisten = \"{listen}\"\npassword = \"{password}\"\n"
            ))
        };
        assert!(web("").is_err(), "{listen}");
        let short = web("elevenchars").unwrap_err();
        assert!(!short.contains("elevenchars"), "{short}");
        let config = web("twelve-chars").unwrap();
        assert!(!format!("{config:?}").contains("twelve-chars"));
        assert_eq!(config.web.unwrap().password.expose(), "twelve-chars");
    }
    assert!(parse("[web]\nlisten = \"pluto.local:80\"\n").is_err());
    // Mistakes on the password's line must not quote it.
    for line in [
        "password = 123456789012",
        "password = \"hunter2hunter2",
        "password = hunter2hunter2",
        "pasword = \"hunter2hunter2\"",
        "password = \"hunter2hunter2\" x",
    ] {
        let error = parse(&format!("[web]\n{line}\n")).unwrap_err();
        assert!(error.starts_with("line 3: "), "{error}");
        assert!(
            !error.contains("hunter2") && !error.contains("123456789012"),
            "{error}"
        );
    }
}

fn lsf_signed() -> Lsf {
    lsf("W1AW", TYPE_VOICE_STREAM | 1 << 11)
}

#[test]
fn a_lost_last_frame_is_made_up_for() {
    let start = Event::Lsf(lsf("W1AW", TYPE_VOICE_STREAM));
    for (heard_last, end, want) in [
        // The last frame is lost, but not the end marker.
        (heard(0x1234, false), false, 3),
        // Its number is damaged.
        (heard(0x9234, true), false, 3),
        // The signal fades.
        (heard(0x1234, false), true, 3),
    ] {
        let out = relay(&[
            start.clone(),
            heard(0, true),
            heard(1, true),
            heard_last,
            Event::End { timed_out: end },
            start.clone(),
            heard(0, true),
        ]);
        let ends: Vec<_> = out
            .iter()
            .filter_map(|a| match a {
                Action::Send(p) if p.is_last() => Some(p.frame_number & !LAST_FRAME),
                _ => None,
            })
            .collect();
        assert_eq!(ends, [want]);
        // The stream that is still running has not ended.
        assert_eq!(sent(&out).last(), Some(&0));
    }
    // Somebody else comes in without an end.
    let other = Event::Lsf(lsf("W1AW", TYPE_VOICE_STREAM | 1 << 7));
    let out = relay(&[start.clone(), heard(0, true), other, heard(0, true)]);
    let ids: Vec<_> = out
        .iter()
        .filter_map(|a| match a {
            Action::Send(p) => Some((p.stream_id, p.is_last())),
            _ => None,
        })
        .collect();
    assert_eq!(ids, [(7, false), (7, true), (8, false)]);
    // Nothing to end.
    let out = relay(&[start, heard(0, false), Event::End { timed_out: true }]);
    assert_eq!(sent(&out), []);
}

#[test]
fn frames_count_from_zero_after_an_lsf() {
    for first in [heard(0x0A57, false), heard(0x4000, true)] {
        let out = relay(&[
            Event::Lsf(lsf("W1AW", TYPE_VOICE_STREAM)),
            first,
            heard(1, true),
            heard(2 | LAST_FRAME, true),
            Event::End { timed_out: false },
        ]);
        let sent = sent(&out);
        assert_eq!(sent[sent.len() - 2..], [1, 2 | LAST_FRAME]);
    }
}

#[test]
fn a_signature_is_relayed_as_it_came() {
    let mut events = vec![Event::Lsf(lsf_signed())];
    let numbers = [0, 1, 2, 0x7FFB, 0x7FFC, 0x7FFD, 0x7FFE, 0xFFFF];
    events.extend(numbers.map(|n| heard(n, true)));
    events.push(Event::End { timed_out: false });
    assert_eq!(sent(&relay(&events)), numbers);
}

/// A damaged or careless transmission flags an early frame as its last one.
#[test]
fn nothing_follows_a_last_frame() {
    let mut events = vec![Event::Lsf(lsf("W1AW", TYPE_VOICE_STREAM))];
    events.extend([0, 1, 2 | LAST_FRAME, 3, 4].map(|n| heard(n, true)));
    events.push(Event::End { timed_out: false });
    assert_eq!(sent(&relay(&events)), [0, 1, 2 | LAST_FRAME]);
}

#[test]
fn stream_id_0_is_never_used() {
    let mut relay = Relay::new(&["W1AW".into()], 0xFFFE);
    let mut out = Vec::new();
    for _ in 0..3 {
        relay.process(&Event::Lsf(lsf("W1AW", TYPE_VOICE_STREAM)), &mut out);
        relay.process(&heard(LAST_FRAME, true), &mut out);
        relay.process(&Event::End { timed_out: false }, &mut out);
    }
    let ids: Vec<_> = out
        .iter()
        .filter_map(|a| match a {
            Action::Send(p) => Some(p.stream_id),
            _ => None,
        })
        .collect();
    assert_eq!(ids, [0xFFFF, 1, 2]);
}

/// The delay grows by 250 ms after 1 s, more than the buffer can hide.
#[test]
fn a_slower_network_costs_a_moment_and_not_the_rest() {
    let arrivals: Vec<_> = (0..100u16)
        .map(|n| {
            let last = if n == 99 { LAST_FRAME } else { 0 };
            let late = if n >= 25 { 250 } else { 0 };
            (u32::from(n) * 40 + late, packet(1, n | last))
        })
        .collect();
    let got = play(200, &arrivals, None);
    let played = got.iter().filter(|s| !s.ends_with("-1")).count() - 2;
    assert!(played >= 95, "{played} of 100");
    assert!(got.last().unwrap().ends_with('E'));
    // One step every 40 ms throughout: the transmitter must not starve.
    let times: Vec<u32> = got
        .iter()
        .filter(|s| !s.ends_with(['S', 'E']))
        .map(|s| s.split(' ').next().unwrap().parse().unwrap())
        .collect();
    assert!(times.windows(2).all(|w| w[1] - w[0] == 40), "{got:?}");
}

#[test]
fn a_stream_waits_for_the_channel_but_not_for_long() {
    for (busy_ms, starts_at, first) in [(700, 700..710, 0), (60_000, 2150..2210, 0)] {
        let start = Instant::now();
        let mut playout = Playout::new(200 * MS);
        let (mut out, mut steps) = (Vec::new(), Vec::new());
        for t in 0..8000u32 {
            let now = start + t * MS;
            if t % 40 == 0 && t / 40 < 100 {
                let n = (t / 40) as u16;
                let last = if n == 99 { LAST_FRAME } else { 0 };
                playout.push(now, packet(1, n | last));
            }
            if t < busy_ms {
                playout.hold(now);
            }
            playout.poll(now, &mut steps);
            out.extend(steps.drain(..).map(|s| (t, s)));
        }
        assert!(starts_at.contains(&out[0].0), "{}", out[0].0);
        let frames: Vec<_> = out
            .iter()
            .filter_map(|(_, s)| match s {
                Step::Frame(p) => Some(p.expect("nothing is lost").frame_number & !LAST_FRAME),
                _ => None,
            })
            .collect();
        assert_eq!(frames, (first..100).collect::<Vec<_>>());
    }
}

/// 0.3 s of a signed transmission once became an echo of 180 s.
#[test]
fn an_echo_is_no_longer_than_what_was_heard() {
    let plain = lsf("W1AW", TYPE_VOICE_STREAM);
    for (lsf, numbers, want) in [
        (
            lsf_signed(),
            vec![0, 1, 2, 0x7FFB, 0x7FFC, 0x7FFD, 0x7FFE, 0xFFFF],
            3,
        ),
        (plain, vec![0, 1, 2, 0x7FFB, 0x7FFC, 0x7FFE, 0xFFFF], 8),
        (plain, vec![0x4000, 1, 0x9000], 4),
    ] {
        let mut events = vec![Event::Lsf(lsf)];
        events.extend(numbers.iter().map(|n| heard(*n, true)));
        events.push(Event::End { timed_out: false });
        let mut recorder = Recorder::default();
        for action in relay(&events) {
            if let Action::Send(packet) = action {
                recorder.push(&packet);
            }
        }
        let (_, payloads) = recorder.take().unwrap();
        assert_eq!(payloads.len(), want, "{numbers:x?}");
    }
    // Nor does it trust the numbers it is given.
    let mut recorder = Recorder::default();
    for n in [5, 6, 9, 4000, 10, 4, 0x7FFF, 11] {
        recorder.push(&packet(1, n));
    }
    let (_, payloads) = recorder.take().unwrap();
    let got: Vec<_> = payloads.iter().map(|p| p.map(|p| p[0])).collect();
    let want = [Some(5), Some(6), None, None, Some(9), Some(10), Some(11)];
    assert_eq!(got, want);
    assert!(recorder.take().is_none());
}

/// Late frames do not move a stream that still has some to play.
#[test]
fn stragglers_do_not_shift_the_rest() {
    let start = Instant::now();
    let mut playout = Playout::new(200 * MS);
    let mut steps = Vec::new();
    for n in 0..20 {
        playout.push(start, packet(1, n));
    }
    playout.poll(start + 600 * MS, &mut steps);
    let due = playout.next_due();
    for n in 0..8 {
        playout.push(start + 601 * MS, packet(1, n));
    }
    assert_eq!((playout.refused(), playout.next_due()), (8, due));
    steps.clear();
    playout.poll(start + 640 * MS, &mut steps);
    assert_eq!(steps, [Step::Frame(Some(packet(1, 11)))]);
}
