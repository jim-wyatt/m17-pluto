//! The reports and what is made of them.

use hotspot::{
    json,
    relay::Totals,
    run::LinkNews,
    status::{Fixed, LinkState, Load, Packet, RadioState, Report, Reporter, Status, TxMode},
};
use m17_net::client::{self, Dropped};
use m17_phy::rx::Signal;
use m17_sys::{Lsf, TYPE_META_CALLSIGNS, TYPE_META_POSITION, TYPE_VOICE_STREAM};
use std::{
    io::Write,
    process::{Command, Stdio},
    time::{Duration, Instant},
};

const GOLDEN: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/data/status.json");

/// An independent reader: runs Python on `input`, and returns what it prints.
fn python(args: &[&str], input: &str) -> String {
    let mut child = Command::new("python3")
        .arg("-I")
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut stdin = child.stdin.take().unwrap();
    stdin.write_all(input.as_bytes()).unwrap();
    drop(stdin);
    let output = child.wait_with_output().unwrap();
    assert!(output.status.success(), "{input}");
    String::from_utf8(output.stdout).unwrap()
}

/// The value at `path`, a Python expression on `d`.
fn get(json: &str, path: &str) -> String {
    let script = format!("import json,sys; d=json.load(sys.stdin); print(({path}))");
    python(&["-c", &script], json).trim_end().to_string()
}

struct Page {
    status: Status,
    start: Instant,
}

impl Page {
    fn new() -> Self {
        Self::with(Some(("host:17000".into(), 'A', false)))
    }

    fn with(reflector: Option<(String, char, bool)>) -> Self {
        let start = Instant::now();
        let fixed = Fixed {
            version: "0.1.0",
            callsign: "W1AW".into(),
            frequency_hz: 441_150_000,
            reflector,
            tx: TxMode::Off,
        };
        Page {
            status: Status::new(fixed, start),
            start,
        }
    }

    fn at(&mut self, ms: u64, report: Report) {
        let now = self.start + Duration::from_millis(ms);
        self.status.apply(now, report);
    }

    fn json(&self, ms: u64, since: u64, load: &Load) -> String {
        let mut out = String::new();
        let now = self.start + Duration::from_millis(ms);
        self.status.write_json(now, since, load, 0, &mut out);
        out
    }

    /// Of `heard`: origin, source, fate, duration, frames, lost.
    fn heard(&self) -> String {
        let keys = "('origin','src','fate','duration_ms','frames','lost')";
        get(
            &self.json(0, 0, &Load::default()),
            &format!("[tuple(h[k] for k in {keys}) for h in d['heard']]"),
        )
    }
}

fn lsf(src: &str, dst: &str, kind: u16) -> Lsf {
    Lsf::new(src, dst, kind).unwrap()
}

/// With `meta` in its place, and the type that says what it is.
fn with_meta(kind: u16, meta: &[u8]) -> Lsf {
    let mut lsd = [0; 28];
    lsd.copy_from_slice(&lsf("W1AW", "@ALL", TYPE_VOICE_STREAM | kind).0[..28]);
    lsd[14..14 + meta.len()].copy_from_slice(meta);
    Lsf::from_lsd(&lsd)
}

fn rf_start(src: &str) -> Report {
    Report::RfStart {
        lsf: lsf(src, "@ALL", TYPE_VOICE_STREAM),
        fate: "relaying",
    }
}

fn rf_packet_start(src: &str, dst: &str) -> Report {
    Report::RfStart {
        lsf: lsf(src, dst, 0),
        fate: "relaying",
    }
}

fn net_packet(src: &str, packet: &[u8]) -> Report {
    Report::NetPacket {
        lsf: lsf(src, "W1AW", 0),
        packet: Packet::new(packet),
        fate: None,
        number: None,
    }
}

fn net_start(src: &str) -> Report {
    Report::NetStart(lsf(src, "@ALL", TYPE_VOICE_STREAM))
}

fn frame(synced: bool, offset_hz: f32, deviation_hz: f32) -> Report {
    Report::RfFrame {
        synced,
        signal: Signal {
            offset_hz,
            deviation_hz,
        },
    }
}

fn rf_end(frames: u32, lost: u32) -> Report {
    Report::RfEnd {
        totals: Totals {
            frames,
            lost,
            timed_out: false,
        },
        unsent: 0,
    }
}

#[test]
fn a_script_gives_the_golden_example() {
    let mut p = Page::new();
    p.at(
        1000,
        Report::Radio(RadioState::Up("PlutoSDR, firmware v0.40".into())),
    );
    p.at(1000, Report::Link(LinkState::Linking));
    p.at(4000, Report::Link(LinkState::Linked));
    p.at(5000, Report::Link(LinkState::Linked));
    p.at(5000, Report::Dropped(Dropped::default()));
    for n in 0..56 {
        p.at(5000, Report::Log(format!("line {n}")));
    }
    p.at(60_000, net_start("N0CALL"));
    for n in 0..50 {
        p.at(60_000 + 40 * n, Report::NetFrame { missing: n < 2 });
    }
    p.at(62_000, Report::NetEnd);
    // The mean, and not of what was not received.
    p.at(90_000, rf_start("N0CALL"));
    for n in 0..80u8 {
        let (offset, deviation) = if n % 2 == 0 {
            (10.0, 2400.0)
        } else {
            (14.0, 2420.0)
        };
        p.at(90_000 + 40 * u64::from(n), frame(true, offset, deviation));
    }
    p.at(93_200, rf_end(80, 0));
    p.at(110_000, rf_packet_start("W1AW", "K1ABC"));
    p.at(110_000, frame(true, 0.0, 2400.0));
    let packet = Some(Packet::new(b"\x02Hi"));
    let fate = "sent to the reflector";
    p.at(110_100, Report::RfPacket { packet, fate });
    p.at(110_100, rf_end(1, 0));
    p.at(119_000, net_packet("K1ABC", b"\x05See you \"9\""));
    p.at(120_000, rf_start("W1AW"));
    p.at(
        120_000,
        Report::Log("RF: W1AW -> ALL, relaying".to_string()),
    );
    p.at(120_000, frame(false, 9999.0, f32::NAN));
    for _ in 0..79 {
        p.at(121_000, frame(true, -35.0, 2390.0));
    }
    let load = Load {
        cpu_percent: Some(41.0),
        system_percent: Some(55.0),
        load1: Some(0.9),
        mem_free_kb: Some(400_000),
    };
    // Keys in the same order, and equal values. Python prints 1 and 1.0
    // differently.
    p.status
        .set_passes(p.start + Duration::from_millis(123_451), 1);
    let json = p.json(123_456, 56, &load);
    let golden = std::fs::read_to_string(GOLDEN).unwrap();
    assert_eq!(get(&json, "d"), get(&golden, "d"));
}

#[test]
fn says_how_long_the_main_loop_has_stood_still() {
    let mut p = Page::new();
    let age = |p: &mut Page, ms: u64, passes| {
        let now = p.start + Duration::from_millis(ms);
        p.status.set_passes(now, passes);
        get(&p.json(ms, 0, &Load::default()), "d['loop_age_ms']")
    };
    assert_eq!(age(&mut p, 1000, 0), "1000");
    assert_eq!(age(&mut p, 2000, 7), "0");
    assert_eq!(age(&mut p, 5000, 7), "3000");
    assert_eq!(age(&mut p, 6000, 8), "0");
}

#[test]
fn strings_are_escaped() {
    let hostile = "\"\\/\n\r\t\0\u{1b}\u{7f}\u{85}\u{fffd}\u{2028}é😀</script>";
    let mut out = String::from("[");
    json::string(&mut out, hostile);
    out.push(',');
    // Bytes that are not text cannot get further than this.
    json::string(&mut out, &String::from_utf8_lossy(b"\xff\"\xc3"));
    out.push(']');
    assert!(!out.chars().any(char::is_control), "{out}");
    python(&["-m", "json.tool"], &out);
    let codes = |s: &str| format!("{:?}", s.chars().map(u32::from).collect::<Vec<_>>());
    assert_eq!(get(&out, "[ord(c) for c in d[0]]"), codes(hostile));
    assert_eq!(
        get(&out, "[ord(c) for c in d[1]]"),
        codes("\u{fffd}\"\u{fffd}")
    );

    // The same everywhere a string can get in.
    let mut p = Page::with(Some((hostile.into(), '"', true)));
    p.at(0, Report::Radio(RadioState::Down(hostile.into())));
    let block = &hostile.as_bytes()[..13];
    let text = with_meta(0, &[b"\x11", block].concat());
    p.at(0, rf_start("W1AW"));
    p.at(0, Report::RfMeta(text));
    let message = [b"\x05", hostile.as_bytes()].concat();
    p.at(0, net_packet("W1AW", &message));
    p.at(0, Report::NetStart(text));
    p.at(
        0,
        Report::Tx {
            on: true,
            who: hostile.into(),
        },
    );
    p.at(0, Report::Log(hostile.into()));
    let json = p.json(0, 0, &Load::default());
    python(&["-m", "json.tool"], &json);
    assert_eq!(
        get(&json, "[ord(c) for c in d['log']['lines'][0]['text']]"),
        codes(hostile)
    );
}

#[test]
fn a_message_from_a_stranger_is_one_line_of_text() {
    let text = |contents: &[u8]| Packet::new(&[b"\x05", contents].concat()).text.unwrap();
    assert_eq!(text(b"73 \xC3\xA9\0rest"), "73 \u{e9}");
    assert_eq!(text(b"a\nb\x1b[31m\x7f\xC2\x85c"), "a b [31m  c");
    // Characters that turn what comes after them around.
    assert_eq!(
        text("\u{202E}a\u{2066}b\u{2028}c\u{200F}".as_bytes()),
        " a b c "
    );
    // Not UTF-8, as from a radio that sends Latin-1.
    assert_eq!(text(b"caf\xE9 \xFF"), "caf\u{fffd} \u{fffd}");
    assert_eq!(text(b"\0"), "");
    // The longest one is shown whole.
    let most = "x".repeat(821);
    assert_eq!(text(most.as_bytes()), most);
    // Each of these takes three bytes to say that it is none.
    let long = text(&[0xFF; 822]);
    assert!(long.len() <= 1645 && long.ends_with('…'), "{}", long.len());
    // Other types may hold anything.
    let other = Packet::new(b"\x02W1AW>APRS:hello");
    assert_eq!((other.kind.as_str(), other.text), ("APRS", None));
    assert_eq!(Packet::new(b"\xFF").kind, "no valid type");
}

#[test]
fn a_packet_from_the_radio_is_followed_to_its_end() {
    let mut p = Page::new();
    let packet = |p: &Page, path: &str| {
        let json = p.json(9000, 0, &Load::default());
        get(
            &json,
            &format!("[(t['fate'], t['packet']) for t in {path}]"),
        )
    };
    p.at(1000, rf_packet_start("W1AW", "@ALL"));
    p.at(1000, frame(true, 0.0, 2400.0));
    let empty = "{'kind': None, 'bytes': None, 'text': None}";
    let known = "{'kind': 'a text message', 'bytes': 4, 'text': 'Hi'}";
    assert_eq!(packet(&p, "[d['rf']]"), format!("[('relaying', {empty})]"));
    let (whole, fate) = (Some(Packet::new(b"\x05Hi\0")), "sent to the reflector");
    p.at(
        1100,
        Report::RfPacket {
            packet: whole.clone(),
            fate,
        },
    );
    assert_eq!(packet(&p, "[d['rf']]"), format!("[('{fate}', {known})]"));
    p.at(1100, rf_end(1, 0));
    p.at(2000, rf_packet_start("W1AW", "@ALL"));
    p.at(
        2100,
        Report::RfPacket {
            packet: None,
            fate: "damaged",
        },
    );
    p.at(2100, rf_end(2, 1));
    let heard = format!("[('damaged', {empty}), ('{fate}', {known})]");
    assert_eq!(packet(&p, "d['heard']"), heard);
    // Of nobody.
    p.at(
        3000,
        Report::RfPacket {
            packet: whole,
            fate,
        },
    );
    assert_eq!(packet(&p, "d['heard']"), heard);
    // In the middle of a stream from the reflector, which goes on.
    p.at(4000, net_start("N0CALL"));
    p.at(4000, net_packet("K1ABC", b"\x05Hi\0"));
    assert_eq!(packet(&p, "[d['net']]"), "[(None, None)]");
    assert_eq!(packet(&p, "d['heard'][:1]"), format!("[(None, {known})]"));
}

/// It is known only later whether a packet goes on the air.
#[test]
fn a_packet_from_the_reflector_shows_what_became_of_it() {
    let mut p = Page::new();
    let waiting = "waiting to be transmitted";
    for number in [Some(1), Some(2), None] {
        let Report::NetPacket { lsf, packet, .. } = net_packet("K1ABC", b"\x05Hi\0") else {
            unreachable!()
        };
        let fate = Some(number.map_or("not transmitted: why", |_| waiting));
        p.at(
            0,
            Report::NetPacket {
                lsf,
                packet,
                fate,
                number,
            },
        );
    }
    let fates = |p: &Page| {
        let json = p.json(9000, 0, &Load::default());
        get(&json, "[t['fate'] for t in d['heard']]")
    };
    // Newest first. One that is no longer there changes nothing.
    for number in [1, 7] {
        let fate = "transmitted";
        p.at(1000, Report::NetPacketFate { number, fate });
    }
    assert_eq!(
        fates(&p),
        format!("['not transmitted: why', '{waiting}', 'transmitted']")
    );
}

/// What a station sends next to its voice, as it comes in.
#[test]
fn text_and_position_stay_until_there_is_news() {
    let mut p = Page::new();
    let shown = |p: &Page, path: &str| {
        let json = p.json(9000, 0, &Load::default());
        let keys = "('can','kind','text','position')";
        get(&json, &format!("[tuple({path}[k] for k in {keys})]"))
    };
    let other = lsf("W1AW", "@ALL", 0x0807 | 5 << 7);
    p.at(0, Report::RfMeta(other));
    p.at(
        1000,
        Report::RfStart {
            lsf: other,
            fate: "",
        },
    );
    let nothing = "[(5, 'voice and data, signed', None, None)]";
    assert_eq!(shown(&p, "d['rf']"), nothing);

    p.at(2000, Report::NetStart(with_meta(0, b"\x31CQ CQ from W1")));
    assert_eq!(shown(&p, "d['net']"), "[(0, 'voice', None, None)]");
    // Its place as in the test vector of M17_spec, the only thing valid of it.
    let place = b"\x01\x80\x00\x3C\x71\xC7\xCD\x55\x56";
    let position = "{'latitude': 42.5, 'longitude': -71.25, 'altitude_m': None, \
                    'speed_kmh': None, 'bearing': None}";
    p.at(2200, Report::NetMeta(with_meta(TYPE_META_POSITION, place)));
    p.at(2400, Report::NetMeta(with_meta(0, b"\x32AW\n<b>       ")));
    let both = format!("[(0, 'voice', 'CQ CQ from W1AW <b>', {position})]");
    assert_eq!(shown(&p, "d['net']"), both);
    // Neither a type that is no text nor a position that is not valid.
    p.at(
        2600,
        Report::NetMeta(with_meta(TYPE_META_CALLSIGNS, b"\x11no")),
    );
    p.at(
        2800,
        Report::NetMeta(with_meta(TYPE_META_POSITION, b"\x01\x70")),
    );
    p.at(3000, Report::NetEnd);
    p.at(3000, Report::NetMeta(with_meta(0, b"\x11of nobody")));
    assert_eq!(shown(&p, "d['heard'][0]"), both);
    // Spaces only.
    p.at(4000, Report::NetStart(with_meta(0, b"\x11             ")));
    assert_eq!(shown(&p, "d['net']"), "[(0, 'voice', None, None)]");
    // Nothing of it belongs to the radio.
    assert_eq!(shown(&p, "d['rf']"), nothing);
    p.at(5000, Report::RfCut("stopped relaying"));
    let json = p.json(9000, 0, &Load::default());
    assert_eq!(get(&json, "d['rf']['fate']"), "stopped relaying");
}

#[test]
fn unknown_numbers_are_null() {
    let mut p = Page::with(None);
    p.at(0, rf_start("W1AW"));
    p.at(0, frame(true, f32::NAN, f32::INFINITY));
    let load = Load {
        cpu_percent: Some(f32::NAN),
        system_percent: Some(f32::INFINITY),
        load1: Some(f32::NEG_INFINITY),
        mem_free_kb: None,
    };
    let json = p.json(0, 0, &load);
    python(&["-m", "json.tool"], &json);
    assert_eq!(get(&json, "d['link'], d['net']"), "(None, None)");
    assert_eq!(get(&json, "set(d['load'].values())"), "{None}");
    assert_eq!(
        get(&json, "d['rf']['offset_hz'], d['rf']['deviation_hz']"),
        "(None, None)"
    );
    // As large as they get, they are still numbers.
    p.at(0, frame(true, f32::MAX, f32::MIN));
    p.at(0, frame(true, f32::MAX, f32::MIN));
    let json = p.json(0, 0, &Load::default());
    assert_eq!(get(&json, "d['rf']['offset_hz'] > 1e38"), "True");
}

#[test]
fn the_transmitter_says_who() {
    let mut p = Page::new();
    let tx = |on, who: &str| Report::Tx {
        on,
        who: who.into(),
    };
    p.at(700, tx(true, "N0CALL"));
    let get_tx = |p: &Page| get(&p.json(900, 0, &Load::default()), "d['tx']");
    assert_eq!(
        get_tx(&p),
        "{'mode': 'off', 'on_air': True, 'who': 'N0CALL', 'since_ms': 700, 'refused': False, 'resting': False, 'guard': None}"
    );
    p.at(800, tx(false, ""));
    assert_eq!(
        get_tx(&p),
        "{'mode': 'off', 'on_air': False, 'who': None, 'since_ms': None, 'refused': False, 'resting': False, 'guard': None}"
    );
}

#[test]
fn every_transmission_that_starts_is_heard() {
    let mut p = Page::new();
    // Joined in the middle: the first frame came before it was known whose.
    p.at(1000, frame(true, 0.0, 2400.0));
    p.at(1200, rf_start("A1A"));
    p.at(1200, frame(false, 0.0, 2400.0));
    // Somebody else, without an end. The totals count both.
    p.at(2000, rf_start("B1B"));
    p.at(2000, frame(true, 0.0, 2400.0));
    p.at(3000, rf_end(4, 2));
    // The radio is lost, with and without an end.
    p.at(4000, rf_start("C1C"));
    p.at(4000, frame(true, 0.0, 2400.0));
    p.at(4100, Report::Radio(RadioState::Down("gone".into())));
    p.at(4100, Report::Radio(RadioState::Down("gone".into())));
    // An end without a start is nobody's.
    p.at(4200, rf_end(1, 0));
    // The reflector starts another without an end, and the link goes.
    p.at(5000, net_start("D1D"));
    p.at(5000, Report::NetFrame { missing: false });
    p.at(6000, net_start("E1E"));
    p.at(6000, Report::Link(LinkState::Lost));
    p.at(6000, Report::NetFrame { missing: true });
    p.at(6100, Report::NetEnd);
    p.at(6100, Report::NetEnd);
    // Nothing got out.
    p.at(7000, rf_start("F1F"));
    p.at(
        7000,
        Report::RfEnd {
            totals: Totals {
                frames: 1,
                lost: 0,
                timed_out: true,
            },
            unsent: 1,
        },
    );
    assert_eq!(
        p.heard(),
        "[('rf', 'F1F', 'not all relayed: no link', 40, 1, 0), \
         ('net', 'E1E', None, 40, 1, 1), \
         ('net', 'D1D', None, 40, 1, 0), \
         ('rf', 'C1C', 'relaying', 40, 1, 0), \
         ('rf', 'B1B', 'relaying', 80, 2, 1), \
         ('rf', 'A1A', 'relaying', 80, 2, 1)]"
    );
    let json = p.json(8000, 0, &Load::default());
    assert_eq!(
        get(&json, "d['rf'], d['net'], d['heard'][-1]['start_ms']"),
        "(None, None, 1000)"
    );
}

/// The reflector refuses for four weeks, but for one try that it does not answer.
#[test]
fn a_link_refused_for_weeks_is_logged_once_and_shown_all_the_time() {
    const HOUR: u64 = 3_600_000;
    let mut p = Page::new();
    let settings = client::Config {
        callsign: "W1AW".into(),
        module: 'A',
        listen_only: false,
    };
    let mut link = client::Client::new(&settings, p.start).unwrap();
    let (mut news, mut log) = (LinkNews::default(), Vec::new());
    let mut run = |p: &mut Page, answer: Option<&[u8]>, until: u64| {
        let end = p.start + Duration::from_millis(until);
        let mut states = Vec::new();
        while !link.is_linked()
            && let Some(at) = link.next_timeout().filter(|at| *at < end)
        {
            link.poll(at);
            while let Some(d) = link.transmit() {
                if let Some(answer) = answer.filter(|_| d.starts_with(b"CONN")) {
                    link.receive(at, answer);
                }
            }
            while let Some(event) = link.event() {
                let (state, text) = news.tell(event, "host", true).unwrap();
                log.extend(text);
                p.status.apply(at, Report::Link(state));
                states.push(state);
            }
        }
        states
    };
    let shown = |p: &Page, ms| {
        let keys = "[d['link'][k] for k in ('state', 'since_ms', 'next_try_ms')]";
        get(&p.json(ms, 0, &Load::default()), keys)
    };

    run(&mut p, Some(b"NACK"), 30_000);
    assert_eq!(shown(&p, 30_000), "['rejected', 1000, 61000]");
    run(&mut p, Some(b"NACK"), 100_000);
    // Still the same refusal, but another time.
    assert_eq!(shown(&p, 100_000), "['rejected', 1000, 181000]");
    let states = run(&mut p, Some(b"NACK"), 2 * 7 * 24 * HOUR);
    assert!(states.len() > 300);
    // The next try and a few after it.
    let states = run(&mut p, None, (2 * 7 * 24 + 1) * HOUR);
    assert_eq!(states, [LinkState::Unanswered]);
    let json = shown(&p, 0);
    assert!(json.starts_with("['unanswered', ") && json.ends_with(", None]"));
    run(&mut p, Some(b"NACK"), 4 * 7 * 24 * HOUR);
    assert!(shown(&p, 0).starts_with("['rejected', "));
    let states = run(&mut p, Some(b"ACKN"), 5 * 7 * 24 * HOUR);
    assert_eq!(states, [LinkState::Linked]);
    assert!(shown(&p, 0).ends_with(", None]"));

    let starts: Vec<_> = log.iter().map(|l| &l[..l.len().min(21)]).collect();
    let expected = [
        "host refused the link",
        "no answer from host, ",
        "linked to host",
    ];
    assert_eq!(starts, expected);
}

#[test]
fn log_lines_come_once() {
    let mut p = Page::new();
    let numbers = |p: &Page, since| {
        get(
            &p.json(0, since, &Load::default()),
            "d['log']['next'], [l['n'] for l in d['log']['lines']]",
        )
    };
    assert_eq!(numbers(&p, 0), "(0, [])");
    for _ in 0..3 {
        p.at(0, Report::Log("x".into()));
    }
    assert_eq!(numbers(&p, 0), "(3, [0, 1, 2])");
    assert_eq!(numbers(&p, 2), "(3, [2])");
    assert_eq!(numbers(&p, 3), "(3, [])");
    // The page has been open since before a restart.
    assert_eq!(numbers(&p, 4), "(3, [0, 1, 2])");
    assert_eq!(numbers(&p, u64::MAX), "(3, [0, 1, 2])");
}

#[test]
fn a_million_reports_take_no_more_room() {
    let mut p = Page::with(Some(("h".repeat(100_000), 'A', false)));
    let long = "😀\"\u{1}".repeat(300);
    let message = [b"\x05", "é\"\\\u{1}".repeat(160).as_bytes()].concat();
    let blocks = [1, 2, 4, 8].map(|n| with_meta(0, &[&[0xF0 | n], &[0xFF; 13][..]].concat()));
    for n in 0..200_000 {
        p.at(n, Report::Log(long.clone()));
        p.at(n, rf_start("W1AW"));
        p.at(n, frame(true, 0.0, 2400.0));
        p.at(n, Report::NetStart(blocks[n as usize % 4]));
        for block in blocks {
            p.at(n, Report::NetMeta(block));
        }
        p.at(n, net_packet("W1AW", &message));
        p.at(n, Report::Radio(RadioState::Up(long.clone())));
    }
    let json = p.json(0, 0, &Load::default());
    assert_eq!(
        get(&json, "len(d['heard']), len(d['log']['lines'])"),
        "(20, 100)"
    );
    assert_eq!(
        get(
            &json,
            "max(len(l['text']) for l in d['log']['lines']) <= 200, \
             d['log']['lines'][0]['text'][-1] == '…', \
             d['net']['text'] == '\u{fffd}' * 52, len(d['radio']['detail']) <= 200"
        ),
        "(True, True, True, True)"
    );
    // Escapes make this larger than what is stored.
    assert!(json.len() < 128 * 1024, "{}", json.len());

    // What fits is not touched.
    let line = "x".repeat(200);
    p.at(0, Report::Log(line.clone()));
    assert!(p.json(0, 0, &Load::default()).contains(&line));
}

/// Nobody reads, and the sender must not notice.
#[test]
fn a_full_queue_does_not_hold_up_the_sender() {
    let mut times = Vec::new();
    // Other programs can only make it slower, so the best of a few counts.
    for _ in 0..20 {
        let (reporter, reports) = Reporter::channel();
        let start = Instant::now();
        for _ in 0..100_000 {
            reporter.report(frame(true, 0.0, 2400.0));
        }
        times.push(start.elapsed());
        let received = reports.try_iter().count() as u64;
        assert_eq!(reporter.dropped(), 100_000 - received);
        assert_eq!(received, 1024);
    }
    let best = times.iter().min().unwrap();
    assert!(*best < Duration::from_millis(50), "{times:?}");
}

/// The page may miss who is on the air, but not that somebody is.
#[test]
fn a_lost_report_does_not_hide_the_transmitter() {
    let (reporter, reports) = Reporter::channel();
    let mut page = Page::new();
    let tx = |on| Report::Tx {
        on,
        who: "W1AW".into(),
    };
    let mut shown = |ms: u64| {
        for report in reports.try_iter() {
            page.at(ms, report);
        }
        let now = page.start + Duration::from_millis(ms);
        page.status.set_on_air(now, reporter.on_air());
        page.json(ms, 0, &Load::default())
    };
    for _ in 0..2000 {
        reporter.report(Report::Overrun);
    }
    reporter.report(tx(true));
    assert!(shown(1000).contains(r#""on_air":true,"who":"","since_ms":1000"#));
    reporter.report(tx(false));
    assert!(shown(2000).contains(r#""on_air":false,"who":null,"since_ms":null"#));
    reporter.report(tx(true));
    assert!(shown(3000).contains(r#""on_air":true,"who":"W1AW","since_ms":3000"#));
    for _ in 0..2000 {
        reporter.report(Report::Overrun);
    }
    reporter.report(tx(false));
    assert!(shown(4000).contains(r#""on_air":false"#));
}

#[test]
fn a_transmitter_that_stays_off_is_known_without_a_report() {
    let reporter = Reporter::none();
    let mut page = Page::new();
    for (refused, resting) in [(true, false), (false, true), (false, false)] {
        reporter.set_refused(refused);
        reporter.set_resting(resting);
        page.status.set_refused(reporter.refused());
        page.status.set_resting(reporter.resting());
        let json = page.json(1000, 0, &Load::default());
        let wanted = format!(r#""refused":{refused},"resting":{resting},"guard":null}}"#);
        assert!(json.contains(&wanted), "{json}");
    }
}

#[test]
fn what_the_guard_of_a_board_says_is_shown_until_it_is_over() {
    let mut p = Page::new();
    let get_guard = |p: &Page| get(&p.json(900, 0, &Load::default()), "d['tx']['guard']");
    p.at(100, Report::Guard(Some("no sign \"of\" life".into())));
    assert_eq!(get_guard(&p), "no sign \"of\" life");
    p.at(200, Report::Guard(None));
    assert_eq!(get_guard(&p), "None");
}
