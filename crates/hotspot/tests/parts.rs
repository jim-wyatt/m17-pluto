//! The parts without I/O.

use hotspot::{
    config::Config,
    playout::{FRAME_PERIOD, Playout, Step},
    relay::{Action, MAX_FRAMES, Refusal, Relay, Totals},
};
use m17_net::packet::{LAST_FRAME, StreamPacket};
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
fn relays_only_listed_callsigns_with_plain_voice() {
    let verdict = |src: &str, kind| {
        let out = relay(&[Event::Lsf(lsf(src, kind)), heard(0, true)]);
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
    for kind in [0x0000, 0x0001, 0x0003, 0x0004] {
        assert_eq!(verdict("W1AW", kind), Err(Refusal::NotVoice), "{kind:04x}");
    }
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
    assert_eq!(sent(&out), [101, 8]);
    let ids: Vec<_> = out
        .iter()
        .filter_map(|a| match a {
            Action::Send(p) => Some(p.stream_id),
            _ => None,
        })
        .collect();
    assert_ne!(ids[0], ids[1]);
}

#[test]
fn metadata_may_change_but_the_source_may_not() {
    let first = lsf("W1AW", TYPE_VOICE_STREAM);
    let mut lsd: [u8; 28] = first.0[..28].try_into().unwrap();
    lsd[20] = 1;
    let text = Lsf::from_lsd(&lsd);
    let out = relay(&[Event::Lsf(first), Event::Lsf(text), heard(0, true)]);
    assert_eq!(out.len(), 2);
    assert!(matches!(out[1], Action::Send(p) if p.lsf == text));
    let other = lsf("N0CALL", TYPE_VOICE_STREAM);
    let out = relay(&[Event::Lsf(first), Event::Lsf(other), heard(0, true)]);
    assert_eq!(sent(&out), []);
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
            "100 S", "100 0", "140 1", "140 E", "140 S", "140 9", "180 10", "180 E"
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
        .replace("# gain_db", "gain_db");
    let all: String = all
        .lines()
        .map(|l| match l.strip_prefix("# ") {
            Some(setting) if setting.contains(" = ") => format!("{setting}\n"),
            _ => format!("{l}\n"),
        })
        .collect();
    let config = Config::parse(&all).unwrap();
    assert_eq!(config.relay_from(), ["CALL1", "CALL2"]);
    assert_eq!(config.radio.gain_db, Some(40.0));

    let reflector = "callsign = \"W1AW\"\n[reflector]\nhost = \"h\"\nmodule = \"A\"\n";
    assert_eq!(Config::parse(reflector).unwrap().relay_from(), ["W1AW"]);
    for (callsign, extra, link) in [
        ("W1AW", "", "W1AW    H"),
        ("KI4DZW-1", "", "KI4DZW-1H"),
        ("KI4DZW-12", "", "KI4DZW-12"),
        ("W1AW", "suffix = \"R\"", "W1AW    R"),
        ("W1AW", "suffix = \"\"", "W1AW"),
        ("W1AW", "listen_only = true", "W1AW"),
    ] {
        let text = format!("{}{extra}", reflector.replace("W1AW", callsign));
        let config = Config::parse(&text).unwrap();
        assert_eq!(config.link_callsign(), link);
        assert_eq!(config.callsign, callsign);
    }
    for bad in [
        "callsign = \"W1AW\"\n[reflector]\nhost = \"h\"\nmodule = \"A\"\nsuffix = \" H\"",
        "callsign = \"W1AW\"\nspelling = 1",
        "callsign = \"@ALL\"",
        "callsign = \"W1AW\"\n[radio]\nfrequency_mhz = 44.1",
        "callsign = \"W1AW\"\n[radio]\nppm = nan",
        "callsign = \"W1AW\"\n[reflector]\nhost = \"h\"\nmodule = \"a\"",
        "callsign = \"W1AW L\"\n[reflector]\nhost = \"h\"\nmodule = \"A\"\nlisten_only = true",
        "callsign = \"W1AW\"\n[reflector]\nhost = \"\"\nmodule = \"A\"",
        "callsign = \"W1AW\"\n[reflector]\nhost = \"h\"\nmodule = \"A\"\nbuffer_ms = 5000",
        "callsign = \"W1AW\"\n[reflector]\nhost = \"h\"\nmodule = \"A\"\nrelay_from = [\"?\"]",
    ] {
        assert!(Config::parse(bad).is_err(), "{bad}");
    }
}
