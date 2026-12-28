use m17_net::{
    client::{
        Client, Config, ConfigError, Event, FIRST_REFUSED, FIRST_RETRY, LINK_TIMEOUT, Lost,
        MAX_REFUSED, STREAM_TIMEOUT, SendError, TAKEOVER,
    },
    packet::{self, FromReflector, LAST_FRAME, PacketDatagram, StreamPacket},
    sim::Reflector,
};
use m17_sys::{Lsf, TYPE_ENCRYPTION, TYPE_VOICE_STREAM, packet::text_message};
use std::{
    collections::HashSet,
    net::SocketAddr,
    time::{Duration, Instant},
};

const MS: Duration = Duration::from_millis(1);
const SECOND: Duration = Duration::from_secs(1);
const MINUTE: Duration = Duration::from_secs(60);
const ACKN: &[u8] = b"ACKN";
const NACK: &[u8] = b"NACK";

fn config(module: char) -> Config {
    Config {
        callsign: "W1AW".into(),
        module,
        listen_only: false,
    }
}

fn client(now: Instant) -> Client {
    Client::new(&config('A'), now).unwrap()
}

fn linked(now: Instant) -> Client {
    let mut c = client(now);
    c.poll(now);
    c.receive(now, ACKN);
    assert_eq!(events(&mut c), [Event::Linked]);
    sent(&mut c);
    c
}

fn events(c: &mut Client) -> Vec<Event> {
    std::iter::from_fn(|| c.event()).collect()
}

fn sent(c: &mut Client) -> Vec<Vec<u8>> {
    std::iter::from_fn(|| c.transmit()).collect()
}

fn from_reflector(magic: &[u8; 4]) -> Vec<u8> {
    [&magic[..], &m17_sys::address("M17-TST").unwrap()].concat()
}

fn payload(i: u16) -> [u8; 16] {
    std::array::from_fn(|j| (16 * usize::from(i) + j) as u8)
}

fn frame(stream_id: u16, frame_number: u16) -> StreamPacket {
    StreamPacket {
        stream_id,
        lsf: Lsf::new("N0CALL", "@ALL", TYPE_VOICE_STREAM).unwrap(),
        frame_number,
        payload: payload(frame_number & !LAST_FRAME),
    }
}

fn unhex(hex: &str) -> Vec<u8> {
    hex.as_bytes()
        .chunks(2)
        .map(|c| u8::from_str_radix(std::str::from_utf8(c).unwrap(), 16).unwrap())
        .collect()
}

fn capture() -> Vec<Vec<u8>> {
    include_str!("data/mrefd_capture.txt")
        .lines()
        .map(|line| unhex(line.split(' ').next().unwrap()))
        .collect()
}

/// The datagrams with packets that are marked like this in the other capture.
fn packets(mark: &str) -> Vec<Vec<u8>> {
    let lines = include_str!("data/mrefd_packets.txt").lines();
    let found: Vec<_> = lines
        .filter_map(|line| line.split_once(": ").filter(|(m, _)| *m == mark))
        .map(|(_, hex)| unhex(hex))
        .collect();
    assert!(!found.is_empty(), "{mark}");
    found
}

fn packet(to: &str, contents: &[u8]) -> PacketDatagram {
    PacketDatagram::new(Lsf::new("N0CALL", to, 0).unwrap(), contents.to_vec()).unwrap()
}

/// The packets that were sent, one after the other.
fn sent_packets() -> Vec<PacketDatagram> {
    let long: Vec<u8> = (0..822).map(|i| (i * 7) as u8).collect();
    vec![
        packet("W1AW", b"\x05Hello\0"),
        packet("M17-TST A", "\x0573 \u{e9}\0".as_bytes()),
        packet("@ALL", &[&[0], &long[..]].concat()),
        packet("W1AW", b"\xF0\x92\x8D\x85\x01"),
        packet("#PARROT", b"\x05Back?\0"),
    ]
}

/// The 20 frames in the capture, as they should come out.
fn captured_frames() -> Vec<StreamPacket> {
    (0..20)
        .map(|i| frame(0x1234, i | if i == 19 { LAST_FRAME } else { 0 }))
        .collect()
}

#[test]
fn receives_from_a_real_reflector() {
    let now = Instant::now();
    let mut c = client(now);
    c.poll(now);
    let datagrams = capture();
    for d in &datagrams[..datagrams.len() - 3] {
        c.receive(now, d);
    }
    let mut want = vec![Event::Linked];
    want.extend(captured_frames().into_iter().map(Event::Frame));
    want.push(Event::End {
        stream_id: 0x1234,
        timed_out: false,
    });
    assert_eq!(events(&mut c), want);
    assert_eq!(c.dropped(), Default::default());
}

#[test]
fn encodes_frames_like_another_implementation() {
    let theirs: Vec<_> = capture()
        .into_iter()
        .filter(|d| d.starts_with(b"M17 "))
        .collect();
    let ours: Vec<_> = captured_frames()
        .iter()
        .map(|f| f.to_bytes().to_vec())
        .collect();
    assert_eq!(ours, theirs);
}

#[test]
fn encodes_packets_like_another_implementation() {
    let ours: Vec<_> = sent_packets()
        .iter()
        .map(PacketDatagram::to_bytes)
        .collect();
    assert_eq!(ours, packets("sent"));
}

/// Also in the middle of a stream, which goes on as if nothing had been.
#[test]
fn receives_packets_from_a_real_reflector() {
    let now = Instant::now();
    let mut c = linked(now);
    c.receive(now, &frame(1, 0).to_bytes());
    for d in packets("received").iter().chain(&packets("returned")) {
        c.receive(now, d);
    }
    c.receive(now, &frame(1, 1 | LAST_FRAME).to_bytes());
    // The reflector changed the second and the last destination.
    let mut want = sent_packets();
    want[1] = packet("@ALL", want[1].packet());
    want[4] = packet("@ALL", want[4].packet());
    let mut want: Vec<_> = want.into_iter().map(Event::Packet).collect();
    want.insert(0, Event::Frame(frame(1, 0)));
    want.push(Event::Frame(frame(1, 1 | LAST_FRAME)));
    want.push(Event::End {
        stream_id: 1,
        timed_out: false,
    });
    assert_eq!(events(&mut c), want);
    assert_eq!(c.dropped(), Default::default());

    // What the parrot says about a damaged one.
    c.receive(now, &packets("parrot, bad crc")[0]);
    let Some(Event::Packet(p)) = c.event() else {
        panic!("no answer")
    };
    let text = m17_sys::packet::text(p.packet()).unwrap();
    assert!(text.contains("The LSF CRC was wrong"), "{text}");
}

/// The real reflector passed all of the recorded ones on.
#[test]
fn bad_packets_are_dropped() {
    let now = Instant::now();
    let good = &packets("received")[0];
    let recorded = [
        "bad data crc",
        "bad lsf crc",
        "encrypted, bad lsf crc",
        "860 bytes",
    ];
    let mut bad: Vec<_> = recorded.iter().flat_map(|mark| packets(mark)).collect();
    bad.extend((0..good.len()).map(|n| good[..n].to_vec()));
    // Now with everything else right.
    let build = |kind, packet: &[u8]| {
        let lsf = Lsf::new("N0CALL", "@ALL", kind).unwrap();
        let sum = m17_sys::crc(packet).to_be_bytes();
        [b"M17P", &lsf.0[..], packet, &sum].concat()
    };
    let text = b"\x05Hello\0";
    bad.extend((1..4).map(|encryption| build(encryption << 3, text)));
    bad.push(build(TYPE_VOICE_STREAM, text));
    bad.push(build(0, b""));
    bad.push(build(0, b"\x05"));
    bad.push(build(0, b"\xC2\x80"));
    bad.push(build(0, b"\xFFHello"));
    bad.push(build(0, b"\xC0\x85Hello"));
    bad.push(build(0, &[5; 824]));
    let mut c = linked(now);
    for d in &bad {
        c.receive(now, d);
        assert_eq!(events(&mut c), [], "{d:02x?}");
    }
    assert_eq!(c.dropped().invalid, bad.len() as u64);
    for right in [build(0, text), build(0, b"\x05H"), build(0, &[5; 823])] {
        c.receive(now, &right);
        assert_eq!(events(&mut c).len(), 1);
    }
    assert_eq!(TYPE_ENCRYPTION, 3 << 3);

    // Nor is there any from a reflector that we are not linked to.
    let mut c = client(now);
    c.poll(now);
    c.receive(now, good);
    assert_eq!((events(&mut c), c.dropped().invalid), (vec![], 1));
}

#[test]
fn a_packet_keeps_the_link() {
    let now = Instant::now();
    let mut c = linked(now);
    c.receive(now + 20 * SECOND, &packets("received")[0]);
    c.poll(now + 40 * SECOND);
    assert!(c.is_linked());
    c.poll(now + 50 * SECOND);
    assert!(!c.is_linked());
}

/// The simulator is only worth testing against if it acts like the real one.
#[test]
fn simulator_answers_like_the_real_reflector() {
    let now = Instant::now();
    let (us, them) = (station(1), station(2));
    let me = m17_sys::address("W1AW").unwrap();
    let mut r = Reflector::new("M17-TST", "ABC", now).unwrap();
    r.receive(now, them, &packet::conn(&me, b'A', false));
    r.transmit().unwrap();

    r.receive(now, us, &packet::conn(&me, b'A', false));
    r.poll(now + 3 * SECOND);
    for f in captured_frames() {
        r.receive(now + 3 * SECOND, them, &f.to_bytes());
    }
    r.receive(now + 3 * SECOND, us, &packet::conn(&me, b'A', false));
    r.receive(now + 3 * SECOND, us, &packet::disc(&me));
    r.receive(now + 3 * SECOND, us, &packet::conn(&me, b'Z', false));

    let ours: Vec<_> = std::iter::from_fn(|| r.transmit())
        .filter(|(to, _)| *to == us)
        .map(|(_, d)| d)
        .collect();
    // The number of PINGs and their place depend on the time only.
    let is_ping = |d: &Vec<u8>| d.starts_with(b"PING");
    let real = capture();
    assert_eq!(
        ours.iter().find(|d| is_ping(d)),
        real.iter().find(|d| is_ping(d))
    );
    let without_pings = |v: Vec<Vec<u8>>| v.into_iter().filter(|d| !is_ping(d)).collect::<Vec<_>>();
    assert_eq!(without_pings(ours), without_pings(real));
}

#[test]
fn retries_with_growing_gaps() {
    let start = Instant::now();
    let mut c = client(start);
    let mut at = Vec::new();
    for s in 0..=200 {
        c.poll(start + s * SECOND);
        for d in sent(&mut c) {
            assert_eq!(
                d,
                packet::conn(&m17_sys::address("W1AW").unwrap(), b'A', false)
            );
            at.push(s);
        }
    }
    assert_eq!(at, [0, 5, 15, 35, 75, 135, 195]);
}

#[test]
fn silence_is_reported_once_per_outage() {
    let start = Instant::now();
    let mut c = client(start);
    let mut seen = Vec::new();
    let mut run = |c: &mut Client, from: u32, to: u32| {
        for s in from..to {
            c.poll(start + s * SECOND);
            seen.extend(events(c).into_iter().map(|e| (s, e)));
        }
        std::mem::take(&mut seen)
    };
    assert_eq!(run(&mut c, 0, 200), [(15, Event::Unanswered)]);
    c.receive(start + 200 * SECOND, ACKN);
    let lost = (230, Event::Lost(Lost::Timeout));
    let expected = [(200, Event::Linked), lost, (246, Event::Unanswered)];
    assert_eq!(run(&mut c, 200, 400), expected);
}

#[test]
fn a_ping_replaces_a_lost_ackn() {
    let now = Instant::now();
    let mut c = client(now);
    c.poll(now);
    sent(&mut c);
    c.receive(now + 3 * SECOND, &from_reflector(b"PING"));
    assert_eq!(events(&mut c), [Event::Linked]);
    assert_eq!(
        sent(&mut c),
        [packet::pong(&m17_sys::address("W1AW").unwrap())]
    );
}

/// Lets time pass until `end`, with a reflector that gives this answer to every
/// CONN. Returns when each CONN went out, and the events.
fn answered(c: &mut Client, end: Instant, answer: &[u8]) -> (Vec<Instant>, Vec<Event>) {
    let (mut conns, mut seen) = (Vec::new(), Vec::new());
    while let Some(at) = c.next_timeout().filter(|at| *at < end) {
        c.poll(at);
        for d in sent(c) {
            if d.starts_with(b"CONN") {
                conns.push(at);
                c.receive(at, answer);
            }
        }
        seen.extend(events(c));
        if c.is_linked() {
            break;
        }
    }
    (conns, seen)
}

fn rejected(wait: Duration) -> Event {
    Event::Rejected { wait }
}

#[test]
fn a_refusal_counts_the_second_time() {
    let now = Instant::now();
    let mut c = client(now);
    c.poll(now);
    c.receive(now, NACK);
    assert_eq!(events(&mut c), []);
    c.poll(now + SECOND);
    let kinds: Vec<_> = sent(&mut c).iter().map(|d| d[..4].to_vec()).collect();
    assert_eq!(kinds, [b"CONN", b"DISC", b"CONN"]);
    c.receive(now + SECOND, NACK);
    assert_eq!(events(&mut c), [rejected(FIRST_REFUSED)]);
}

#[test]
fn a_reflector_that_refuses_for_weeks_is_asked_less_and_less_often() {
    let start = Instant::now();
    let mut c = client(start);
    let end = start + 28 * 24 * 60 * MINUTE;
    let (conns, seen) = answered(&mut c, end, NACK);
    let waits: Vec<_> = conns.windows(2).map(|w| w[1] - w[0]).collect();
    assert_eq!(waits[0], SECOND);
    assert_eq!(waits[1..7], [1, 2, 4, 8, 16, 32].map(|m| m * MINUTE));
    assert!(waits[7..].iter().all(|w| *w == MAX_REFUSED));
    // 24 a day, and a few more at first.
    assert_eq!(conns.len(), 28 * 24 + 6);
    // Each refusal is told, with the time to the next try.
    let told: Vec<_> = waits[1..].iter().map(|w| rejected(*w)).collect();
    assert_eq!(seen[..told.len()], told);
    assert_eq!(seen.len(), told.len() + 1);

    // Somebody has changed a setting there.
    let (conns, seen) = answered(&mut c, end + MAX_REFUSED, ACKN);
    assert_eq!((conns.len(), seen), (1, vec![Event::Linked]));
}

#[test]
fn a_refusal_after_a_link_starts_from_the_beginning() {
    let start = Instant::now();
    let mut c = client(start);
    answered(&mut c, start + 600 * MINUTE, NACK);
    let (conns, _) = answered(&mut c, start + 700 * MINUTE, ACKN);
    let linked = conns[0];
    c.receive(linked + SECOND, &from_reflector(b"DISC"));
    assert_eq!(events(&mut c), [Event::Lost(Lost::Dropped)]);
    let (conns, seen) = answered(&mut c, linked + 2 * MINUTE, NACK);
    let again = linked + SECOND + FIRST_RETRY;
    let expected = [again, again + SECOND, again + SECOND + FIRST_REFUSED];
    assert_eq!(conns, expected);
    assert_eq!(seen, [rejected(FIRST_REFUSED), rejected(2 * FIRST_REFUSED)]);
}

#[test]
fn nothing_that_arrives_changes_the_wait() {
    let start = Instant::now();
    let mut c = client(start);
    let (_, seen) = answered(&mut c, start + 2 * SECOND, NACK);
    assert_eq!(seen, [rejected(FIRST_REFUSED)]);
    let next = c.next_timeout();
    assert_eq!(next, Some(start + SECOND + FIRST_REFUSED));
    for s in 2..FIRST_REFUSED.as_secs() as u32 {
        let disc = from_reflector(b"DISC");
        for d in [b"DISC", NACK, ACKN, &disc, &from_reflector(b"PING")] {
            c.receive(start + s * SECOND, d);
        }
        c.receive(start + s * SECOND, &frame(1, 0).to_bytes());
    }
    assert!(!c.is_linked());
    assert_eq!((events(&mut c), sent(&mut c)), (vec![], vec![]));
    assert_eq!(c.next_timeout(), next);
}

#[test]
fn a_silent_reflector_is_lost_and_a_ping_keeps_it() {
    let start = Instant::now();
    let mut c = linked(start);
    c.receive(start + 29 * SECOND, &from_reflector(b"PING"));
    c.poll(start + 58 * SECOND);
    assert!(c.is_linked());
    c.poll(start + 29 * SECOND + LINK_TIMEOUT);
    assert_eq!(events(&mut c), [Event::Lost(Lost::Timeout)]);
}

#[test]
fn a_dropped_link_waits_before_it_returns() {
    let start = Instant::now();
    let mut c = linked(start);
    c.receive(start, &from_reflector(b"DISC"));
    assert_eq!(events(&mut c), [Event::Lost(Lost::Dropped)]);
    c.poll(start + FIRST_RETRY - MS);
    assert!(sent(&mut c).is_empty());
    c.poll(start + FIRST_RETRY);
    assert_eq!(sent(&mut c).len(), 1);
    c.receive(start + FIRST_RETRY, ACKN);
    assert_eq!(events(&mut c), [Event::Linked]);
}

#[test]
fn nothing_counts_before_we_ask() {
    let now = Instant::now();
    let mut c = Client::new(&config('A'), now + SECOND).unwrap();
    for d in [ACKN.to_vec(), NACK.to_vec(), from_reflector(b"PING")] {
        c.receive(now, &d);
    }
    c.receive(now, &frame(1, 0).to_bytes());
    assert!(!c.is_linked());
    assert_eq!(events(&mut c), []);
    assert!(sent(&mut c).is_empty());
}

#[test]
fn duplicates_and_stragglers_are_dropped() {
    let now = Instant::now();
    let mut c = linked(now);
    for n in [0, 2, 1, 2, 1, 4 | LAST_FRAME, 3] {
        c.receive(now, &frame(7, n).to_bytes());
    }
    let numbers: Vec<_> = events(&mut c)
        .iter()
        .map(|e| match e {
            Event::Frame(f) => i32::from(f.frame_number & !LAST_FRAME),
            _ => -1,
        })
        .collect();
    assert_eq!(numbers, [0, 2, 1, 4, -1]);
    assert_eq!(c.dropped().frames, 3);
}

#[test]
fn frame_numbers_wrap() {
    let now = Instant::now();
    let mut c = linked(now);
    for n in [0x7FFE, 0x7FFF, 0, 1] {
        c.receive(now, &frame(7, n).to_bytes());
    }
    assert_eq!(events(&mut c).len(), 4);
}

/// Seen on M17-M17: the numbers start over for the last packet.
#[test]
fn an_end_numbered_zero_ends_the_stream() {
    let now = Instant::now();
    // Long, short, joined late, and a single frame.
    for (first, last) in [(0, 57), (0, 5), (2, 19), (0, 0)] {
        let mut c = linked(now);
        let mut want = Vec::new();
        for n in first..=last {
            c.receive(now, &frame(7, n).to_bytes());
            want.push(Event::Frame(frame(7, n)));
        }
        c.receive(now, &frame(7, LAST_FRAME).to_bytes());
        want.push(Event::End {
            stream_id: 7,
            timed_out: false,
        });
        assert_eq!(events(&mut c), want, "{first} to {last}");
    }
}

#[test]
fn one_stream_at_a_time() {
    let start = Instant::now();
    let mut c = linked(start);
    c.receive(start, &frame(1, 0).to_bytes());
    c.receive(start, &frame(2, 0).to_bytes());
    assert_eq!(events(&mut c), [Event::Frame(frame(1, 0))]);
    // Stream 1 went quiet without an end marker.
    c.receive(start + TAKEOVER, &frame(2, 5).to_bytes());
    let end = |stream_id| Event::End {
        stream_id,
        timed_out: true,
    };
    assert_eq!(events(&mut c), [end(1), Event::Frame(frame(2, 5))]);
    c.poll(start + TAKEOVER + STREAM_TIMEOUT);
    assert_eq!(events(&mut c), [end(2)]);
}

#[test]
fn sends_only_when_it_may() {
    let now = Instant::now();
    let f = frame(1, 0);
    let mut c = client(now);
    let p = packet("@ALL", b"\x05Hi\0");
    let send = |c: &mut Client| {
        let result = c.send_frame(1, &f.lsf, 0, &f.payload);
        assert_eq!(c.send_packet(&p), result);
        result
    };
    assert_eq!(send(&mut c), Err(SendError::NotLinked));
    let mut c = linked(now);
    assert_eq!(send(&mut c), Ok(()));
    assert_eq!(sent(&mut c), [f.to_bytes().to_vec(), p.to_bytes()]);
    c.close(now);
    assert_eq!(send(&mut c), Err(SendError::NotLinked));
    let quiet = Config {
        listen_only: true,
        ..config('A')
    };
    let mut c = Client::new(&quiet, now).unwrap();
    c.poll(now);
    assert_eq!(&sent(&mut c)[0][..4], b"LSTN");
    c.receive(now, ACKN);
    assert_eq!(send(&mut c), Err(SendError::ListenOnly));
}

#[test]
fn bad_settings_are_errors() {
    let now = Instant::now();
    for module in ['a', '1', ' ', 'É'] {
        assert_eq!(
            Client::new(&config(module), now).err(),
            Some(ConfigError::Module)
        );
    }
    for callsign in ["", "@ALL", "TOOLONGCALL", "A_B"] {
        let bad = Config {
            callsign: callsign.into(),
            ..config('A')
        };
        assert_eq!(Client::new(&bad, now).err(), Some(ConfigError::Callsign));
    }
    // mrefd's rule for listen-only links: ^[0-9]?[A-Z][A-Z0-9]{2,8}$
    for (callsign, fine) in [
        ("W1AW", true),
        ("9A1AA", true),
        ("SWL12345", true),
        ("W1AW L", false),
        ("W1AW-1", false),
        ("W1AW/P", false),
        ("W1", false),
        ("99AB", false),
    ] {
        let mut settings = Config {
            callsign: callsign.into(),
            ..config('A')
        };
        assert!(Client::new(&settings, now).is_ok(), "{callsign}");
        settings.listen_only = true;
        let error = Client::new(&settings, now).err();
        let expected = (!fine).then_some(ConfigError::ListenCallsign);
        assert_eq!(error, expected, "{callsign}");
    }
}

struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }

    fn below(&mut self, n: u64) -> u64 {
        self.next() % n
    }
}

#[test]
fn hostile_datagrams_do_no_harm() {
    let mut now = Instant::now();
    let mut c = linked(now);
    let mut rng = Rng(1);
    let seeds: Vec<Vec<u8>> = capture()
        .into_iter()
        .chain(packets("received"))
        .chain([from_reflector(b"DISC"), from_reflector(b"PONG"), vec![]])
        .collect();
    for _ in 0..300_000 {
        let mut d = seeds[rng.below(seeds.len() as u64) as usize].clone();
        match rng.below(4) {
            0 => d.truncate(rng.below(60) as usize),
            1 => d.extend((0..rng.below(1500)).map(|i| i as u8)),
            2 => d = (0..rng.below(80)).map(|_| rng.next() as u8).collect(),
            _ => {}
        }
        for _ in 0..rng.below(3) {
            if !d.is_empty() {
                let i = rng.below(d.len() as u64) as usize;
                d[i] = rng.next() as u8;
            }
        }
        // Half of the damaged frames get a good CRC, to reach what is behind it.
        if d.len() == packet::STREAM_BYTES && rng.below(2) == 0 {
            let sum = m17_sys::crc(&d[..52]);
            d[52..].copy_from_slice(&sum.to_be_bytes());
        }
        let _ = FromReflector::parse(&d);
        now += Duration::from_millis(rng.below(50));
        c.receive(now, &d);
        // Mostly do not collect, so the queues have to look after themselves.
        if rng.below(2000) == 0 {
            assert!(events(&mut c).len() <= 256);
            assert!(sent(&mut c).len() <= 256);
        }
        if c.next_timeout().is_none() {
            c = linked(now);
        }
    }
    assert!(c.dropped().invalid > 0);
}

fn station(n: u16) -> SocketAddr {
    ([127, 0, 0, 1], n).into()
}

/// A reflector and clients on a network that loses, repeats and delays
/// datagrams, in simulated time.
struct Network {
    now: Instant,
    reflector: Reflector,
    clients: Vec<Client>,
    /// Arrival time, client, towards the reflector, datagram.
    flying: Vec<(Instant, usize, bool, Vec<u8>)>,
    rng: Rng,
    loss_percent: u64,
    repeat_percent: u64,
    jitter_ms: u64,
}

impl Network {
    fn new(clients: usize) -> Self {
        let now = Instant::now();
        Network {
            now,
            reflector: Reflector::new("M17-TST", "ABC", now).unwrap(),
            clients: (0..clients).map(|_| client(now)).collect(),
            flying: Vec::new(),
            rng: Rng(42),
            loss_percent: 0,
            repeat_percent: 0,
            jitter_ms: 0,
        }
    }

    fn put(&mut self, client: usize, up: bool, datagram: Vec<u8>) {
        if self.rng.below(100) < self.loss_percent {
            return;
        }
        let copies = 1 + usize::from(self.rng.below(100) < self.repeat_percent);
        for _ in 0..copies {
            let delay = 20 + self.rng.below(self.jitter_ms + 1);
            let at = self.now + Duration::from_millis(delay);
            self.flying.push((at, client, up, datagram.clone()));
        }
    }

    /// One millisecond.
    fn step(&mut self) {
        self.now += MS;
        let now = self.now;
        let (due, later) = std::mem::take(&mut self.flying)
            .into_iter()
            .partition(|f| f.0 <= now);
        self.flying = later;
        let due: Vec<_> = due;
        for (_, i, up, datagram) in due {
            if up {
                self.reflector.receive(now, station(i as u16), &datagram);
            } else {
                self.clients[i].receive(now, &datagram);
            }
        }
        self.reflector.poll(now);
        while let Some((to, datagram)) = self.reflector.transmit() {
            self.put(to.port().into(), false, datagram);
        }
        for i in 0..self.clients.len() {
            self.clients[i].poll(now);
            while let Some(datagram) = self.clients[i].transmit() {
                self.put(i, true, datagram);
            }
        }
    }

    fn run(&mut self, time: Duration) {
        for _ in 0..time.as_millis() {
            self.step();
        }
    }

    fn talk(&mut self, from: usize, to: &str, stream_id: u16, frames: u16) {
        let lsf = Lsf::new("W1AW", to, TYPE_VOICE_STREAM).unwrap();
        for n in 0..frames {
            let last = if n + 1 == frames { LAST_FRAME } else { 0 };
            let _ = self.clients[from].send_frame(stream_id, &lsf, n | last, &payload(n));
            self.run(40 * MS);
        }
    }
}

#[test]
fn parrot_returns_every_frame() {
    for name in ["PARROT", "#PARROT"] {
        returns_every_frame(name);
    }
}

fn returns_every_frame(name: &str) {
    let mut net = Network::new(2);
    net.run(SECOND);
    net.talk(0, name, 9, 50);
    net.run(3 * SECOND);
    let got = events(&mut net.clients[0]);
    assert_eq!(got.len(), 52);
    for (n, e) in got[1..51].iter().enumerate() {
        let Event::Frame(f) = e else { panic!("{e:?}") };
        let last = if n == 49 { LAST_FRAME } else { 0 };
        assert_eq!(f.frame_number, n as u16 | last);
        assert_eq!(f.payload, payload(n as u16));
        assert_eq!(
            (f.lsf.src().as_str(), f.lsf.dst().as_str()),
            ("W1AW", "@ALL")
        );
        assert_ne!(f.stream_id, 9);
    }
    assert!(matches!(
        got[51],
        Event::End {
            timed_out: false,
            ..
        }
    ));
    assert_eq!(events(&mut net.clients[1]), [Event::Linked]);
}

#[test]
fn the_simulator_treats_packets_like_the_real_reflector() {
    let now = Instant::now();
    let mut r = Reflector::new("M17-TST", "ABC", now).unwrap();
    let modules = [
        (1, b'A', false),
        (2, b'A', false),
        (3, b'B', false),
        (4, b'A', true),
    ];
    for (n, module, listen_only) in modules {
        let address = m17_sys::address(["", "N0CALL", "W1AW", "K1ABC", "W1AW"][n]).unwrap();
        r.receive(
            now,
            station(n as u16),
            &packet::conn(&address, module, listen_only),
        );
    }
    while r.transmit().is_some() {}
    let mut get = |from, datagram: &[u8]| -> Vec<_> {
        r.receive(now, station(from), datagram);
        r.poll(now);
        let mut got: Vec<_> = std::iter::from_fn(|| r.transmit()).collect();
        assert!(got.is_empty() || r.clients() == 4);
        got.sort();
        got
    };
    let (sent, received) = (packets("sent"), packets("received"));
    for (from, to) in sent[..4].iter().zip(&received) {
        assert_eq!(
            get(1, from),
            [(station(2), to.clone()), (station(4), to.clone())]
        );
        assert_eq!(get(4, from), [], "from one that only listens");
        assert_eq!(get(9, from), [], "from a stranger");
    }
    for mark in [
        "bad data crc",
        "bad lsf crc",
        "encrypted, bad lsf crc",
        "860 bytes",
    ] {
        let bad = &packets(mark)[0];
        assert_eq!(get(1, bad).len(), 2, "{mark}");
    }
    let hello = &sent[0];
    let short = [&hello[..35], &hello[41..]].concat();
    let mut stream = hello.clone();
    stream[17] |= 1;
    assert_eq!((get(1, &short), get(1, &stream)), (vec![], vec![]));
    // The parrot takes its time.
    assert_eq!(get(1, &sent[4]), []);
    r.poll(now + 99 * MS);
    assert_eq!(r.transmit(), None);
    r.poll(now + 100 * MS);
    let returned = packets("returned")[0].clone();
    assert_eq!(r.transmit(), Some((station(1), returned)));
    assert_eq!(r.transmit(), None);
}

/// mrefd means to call only `#PARROT` that in future.
#[test]
fn both_parrots_return_packets() {
    let mut net = Network::new(2);
    net.run(SECOND);
    net.clients.iter_mut().for_each(|c| drop(events(c)));
    for name in ["PARROT", "#PARROT"] {
        let text = text_message(name).unwrap();
        net.clients[0].send_packet(&packet(name, &text)).unwrap();
        net.run(SECOND);
        let back = Event::Packet(packet("@ALL", &text));
        assert_eq!(events(&mut net.clients[0]), [back]);
        assert_eq!(events(&mut net.clients[1]), []);
    }
}

#[test]
fn a_bad_network_loses_frames_but_not_the_link() {
    let mut net = Network::new(2);
    (net.loss_percent, net.repeat_percent, net.jitter_ms) = (10, 10, 70);
    net.run(60 * SECOND);
    assert!(net.clients.iter().all(Client::is_linked));
    events(&mut net.clients[1]);
    let (mut frames, mut ends) = (0, 0);
    for id in 1..=60 {
        net.talk(0, "@ALL", id, 100);
        net.run(2 * SECOND);
        let mut seen = HashSet::new();
        for e in events(&mut net.clients[1]) {
            match e {
                Event::Frame(f) => {
                    assert_eq!(f.stream_id, id);
                    assert_eq!(f.payload, payload(f.frame_number & !LAST_FRAME));
                    assert!(seen.insert(f.frame_number), "repeated {f:?}");
                }
                Event::End { stream_id, .. } => {
                    assert_eq!(stream_id, id);
                    ends += 1;
                }
                other => panic!("{other:?}"),
            }
        }
        frames += seen.len();
    }
    assert_eq!(ends, 60);
    // Two hops at 10% loss leave 81%.
    assert!((4700..=5000).contains(&frames), "{frames} of 6000");
}

#[test]
fn links_again_after_an_outage_and_a_shutdown() {
    let mut net = Network::new(1);
    net.run(SECOND);
    net.loss_percent = 100;
    net.run(100 * SECOND);
    assert_eq!(
        events(&mut net.clients[0]),
        [Event::Linked, Event::Lost(Lost::Timeout), Event::Unanswered]
    );
    assert_eq!(net.reflector.clients(), 0);
    net.loss_percent = 0;
    net.run(61 * SECOND);
    net.reflector.disconnect_all();
    net.run(10 * SECOND);
    assert_eq!(
        events(&mut net.clients[0]),
        [Event::Linked, Event::Lost(Lost::Dropped), Event::Linked]
    );
    assert_eq!(net.reflector.clients(), 1);
}

/// With the ACKN and all PINGs lost, the second CONN gets a NACK, because the
/// reflector has us linked already.
#[test]
fn recovers_when_the_reflector_thinks_we_are_linked() {
    let now = Instant::now();
    let mut r = Reflector::new("M17-TST", "ABC", now).unwrap();
    let mut c = client(now);
    let mut answers = Vec::new();
    for s in 0..8 {
        let at = now + s * SECOND;
        c.poll(at);
        for d in sent(&mut c) {
            r.receive(at, station(0), &d);
        }
        while let Some((_, d)) = r.transmit() {
            answers.push(d.clone());
            if s >= FIRST_RETRY.as_secs() as u32 {
                c.receive(at, &d);
            }
        }
    }
    assert_eq!(answers, [ACKN, NACK, b"DISC", ACKN]);
    assert_eq!(events(&mut c), [Event::Linked]);
}

#[test]
fn a_signature_is_no_voice_but_ends_the_stream() {
    let now = Instant::now();
    let mut c = linked(now);
    let mut signed = frame(7, 0);
    signed.lsf = Lsf::new("N0CALL", "@ALL", TYPE_VOICE_STREAM | 1 << 11).unwrap();
    for n in [0, 1, 2, 0x7FFB, 0x7FFC, 0x7FFD, 0x7FFE, 0xFFFF] {
        signed.frame_number = n;
        c.receive(now, &signed.to_bytes());
    }
    let got = events(&mut c);
    assert_eq!(got.len(), 4);
    let end = Event::End {
        stream_id: 7,
        timed_out: false,
    };
    assert_eq!(got[3], end);
    assert_eq!(c.dropped().frames, 0);
    // By itself it does not start a stream.
    let mut c = linked(now);
    c.receive(now, &signed.to_bytes());
    signed.frame_number = 0x7FFB;
    c.receive(now, &signed.to_bytes());
    assert_eq!(events(&mut c), []);
}

/// mrefd: "Incoming stream has zero streamID".
#[test]
fn the_simulator_refuses_stream_id_0_too() {
    let now = Instant::now();
    let mut r = Reflector::new("M17-TST", "A", now).unwrap();
    for (n, callsign) in [(1, "W1AW"), (2, "N0CALL")] {
        let address = m17_sys::address(callsign).unwrap();
        r.receive(now, station(n), &packet::conn(&address, b'A', false));
    }
    while r.transmit().is_some() {}
    r.receive(now, station(1), &frame(0, 0).to_bytes());
    assert_eq!(r.transmit(), None);
    r.receive(now, station(1), &frame(1, 0).to_bytes());
    assert!(r.transmit().is_some());
}
