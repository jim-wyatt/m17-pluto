//! Packets from the reflector on the air: when one may start, what is sent, and that
//! no flood of them holds the transmitter on. The time is made up.

use hotspot::{
    air::{Air, ECHO_DELAY, FREE, MAX_ON_AIR, Order, TURNAROUND, WINDOW},
    packets::{
        Fate, MINUTE, PACKET_AGE, PACKET_GAP, PACKET_QUEUE, PACKET_TIME, PACKETS_PER_MINUTE,
        PacketRefusal, SLOT,
    },
    playout::{Playout, Step},
};
use m17_net::{
    client::{Client, Config, Event},
    packet::{LAST_FRAME, PacketDatagram, StreamPacket},
};
use m17_phy::{
    rx::{Event as Heard, Receiver},
    tx::Modulator,
};
use m17_sys::{Frame, Lsf, TYPE_META_CALLSIGNS, TYPE_VOICE_STREAM as VOICE, packet::MAX_BYTES};
use std::time::{Duration, Instant};

const MS: Duration = Duration::from_millis(1);
/// What a Pluto needs to stop, with the proof that its watchdog works.
const TAIL: Duration = Duration::from_millis(1100);
const TICK: Duration = Duration::from_millis(5);
const END: Heard = Heard::End { timed_out: false };

fn lsf(kind: u16) -> Lsf {
    Lsf::new("N0CALL", "K1ABC", kind).unwrap()
}

fn packet(contents: &[u8]) -> PacketDatagram {
    PacketDatagram::new(lsf(0), contents.to_vec()).unwrap()
}

fn text() -> PacketDatagram {
    packet(b"\x05Hi\0")
}

#[derive(Default)]
struct Transmission {
    from: Duration,
    to: Option<Duration>,
    /// With when each was sent.
    symbols: Vec<(Duration, Frame)>,
    unkeyed: bool,
    /// Whether the first frame has the sync word of a packet.
    packet: bool,
}

/// The hotspot between the reflector's datagrams and the transmitter's orders, as `run`
/// connects it.
struct World {
    start: Instant,
    now: Instant,
    client: Client,
    playout: Playout,
    air: Air,
    tail: Duration,
    stops: Option<Instant>,
    /// Somebody talks on the radio.
    talking: bool,
    sent: Vec<Transmission>,
    fates: Vec<Fate>,
    notes: Vec<String>,
}

impl World {
    fn new(seed: u64) -> Self {
        Self::with(Air::new("W1AW", Some("M17-TST A"), 3).unwrap(), Some(seed))
    }

    fn with(air: Air, seed: Option<u64>) -> Self {
        let now = Instant::now();
        let config = Config {
            callsign: "W1AW    H".into(),
            module: 'A',
            listen_only: false,
        };
        let mut client = Client::new(&config, now).unwrap();
        client.poll(now);
        client.receive(now, b"ACKN");
        World {
            start: now,
            now,
            client,
            playout: Playout::new(200 * MS),
            air: match seed {
                Some(seed) => air.with_packets(&[5, 2], seed),
                None => air,
            },
            tail: TAIL,
            stops: None,
            talking: false,
            sent: Vec::new(),
            fates: Vec::new(),
            notes: Vec::new(),
        }
    }

    fn time(&self) -> Duration {
        self.now - self.start
    }

    /// From the reflector, whatever becomes of it.
    fn receive(&mut self, datagram: &[u8]) -> Option<Result<u32, PacketRefusal>> {
        self.client.receive(self.now, datagram);
        self.events()
    }

    fn events(&mut self) -> Option<Result<u32, PacketRefusal>> {
        let mut verdict = None;
        while self.client.transmit().is_some() {}
        while let Some(event) = self.client.event() {
            match event {
                Event::Frame(frame) => self.playout.push(self.now, frame),
                Event::End { stream_id, .. } => self.playout.close(stream_id),
                Event::Packet(p) => verdict = Some(self.air.packet(self.now, &p)),
                _ => {}
            }
        }
        verdict
    }

    fn packet(&mut self, p: &PacketDatagram) -> Result<u32, PacketRefusal> {
        self.receive(&p.to_bytes()).unwrap()
    }

    fn voice(&mut self, stream_id: u16, frame_number: u16) {
        let frame = StreamPacket {
            stream_id,
            lsf: Lsf::new("N0CALL", "@ALL", VOICE).unwrap(),
            frame_number,
            payload: [7; 16],
        };
        self.receive(&frame.to_bytes());
    }

    fn hear(&mut self, talking: bool) {
        self.talking = talking;
        let event = if talking { Heard::Lsf(lsf(VOICE)) } else { END };
        self.air.heard(self.now, &event);
    }

    fn tick(&mut self) {
        self.now += TICK;
        self.client.poll(self.now);
        self.events();
        if self.talking && !self.air.deaf(self.now) {
            self.air.heard(self.now, &Heard::Lsf(lsf(VOICE)));
        }
        let (mut steps, mut orders) = (Vec::new(), Vec::new());
        if self.air.busy(self.now) {
            self.playout.hold(self.now);
        }
        self.playout.poll(self.now, &mut steps);
        for step in &steps {
            self.air.step(self.now, step, &mut orders);
        }
        self.air.set_voice_waits(self.playout.next_due().is_some());
        self.air.poll(self.now, &mut orders);
        self.fates.extend(self.air.fates());
        let time = self.time();
        for order in orders {
            match order {
                Order::Key => {
                    assert!(!self.talking || self.air.deaf(self.now), "talked over");
                    assert!(self.sent.last().is_none_or(|t| t.to.is_some()));
                    self.sent.push(Transmission {
                        from: time,
                        packet: self.air.packet_from().is_some(),
                        ..Transmission::default()
                    });
                }
                Order::Symbols(s) => self.last().symbols.push((time, s)),
                Order::Unkey => {
                    self.last().unkeyed = true;
                    self.stops = Some(self.now + self.tail);
                }
                Order::Note(text) => self.notes.push(text),
                Order::Check | Order::Recheck => unreachable!(),
            }
        }
        if self.stops.is_some_and(|t| self.now >= t) {
            self.stopped();
        }
    }

    /// The transmitter is off.
    fn stopped(&mut self) {
        self.stops = None;
        self.last().to = Some(self.time());
        self.air.completed(self.now);
        self.fates.extend(self.air.fates());
    }

    fn last(&mut self) -> &mut Transmission {
        let last = self.sent.last_mut().expect("not keyed");
        assert!(last.to.is_none(), "not keyed");
        last
    }

    fn wait(&mut self, time: Duration) {
        let until = self.now + time;
        while self.now < until {
            self.tick();
        }
    }

    /// Until so many transmissions have started. Says how long it took.
    fn until(&mut self, count: usize) -> Duration {
        let before = self.now;
        while self.sent.len() < count {
            self.tick();
            assert!(self.now < before + 100_000 * MS, "nothing is sent");
        }
        self.now - before
    }

    fn packets(&self) -> Vec<&Transmission> {
        self.sent.iter().filter(|t| t.packet).collect()
    }
}

/// Through the modulator and the receiver.
fn received(t: &Transmission) -> Vec<Heard> {
    let (mut iq, mut modulator) = (Vec::new(), Modulator::default());
    for (_, symbols) in &t.symbols {
        modulator.modulate(symbols, &mut iq);
    }
    modulator.flush(&mut iq);
    let mut events = Vec::new();
    Receiver::default().process(&iq, &mut events);
    events
}

#[test]
fn a_packet_goes_out_whole_under_our_callsign() {
    let longest: Vec<u8> = (0..MAX_BYTES).map(|i| i as u8 | 1).collect();
    let longest = [b"\x02", &longest[1..]].concat();
    for (contents, frames) in [(&b"\x05Hi\0"[..], 1), (&[2; 24], 2), (&longest, 33)] {
        let mut world = World::new(1);
        // The sender's own link data has a text, and bits that are reserved.
        let mut lsd: [u8; 28] = lsf(0xF806 | 9 << 7).0[..28].try_into().unwrap();
        lsd[14..].fill(0x55);
        let lsf = Lsf::from_lsd(&lsd);
        world
            .packet(&PacketDatagram::new(lsf, contents.into()).unwrap())
            .unwrap();
        world.until(1);
        assert!(world.air.deaf(world.now));
        assert_eq!(world.air.packet_from(), Some("N0CALL"));
        world.wait(5000 * MS);
        assert_eq!(world.sent.len(), 1);
        let sent = &world.sent[0];
        let events = received(sent);
        let Heard::Lsf(lsf) = &events[0] else {
            panic!("{events:?}")
        };
        assert_eq!((lsf.src().as_str(), lsf.dst().as_str()), ("W1AW", "K1ABC"));
        // CAN 3, and nothing of the sender's TYPE.
        assert_eq!(lsf.type_field(), TYPE_META_CALLSIGNS | 3 << 7);
        let meta = |at: usize| m17_sys::callsign(lsf.0[at..at + 6].try_into().unwrap());
        assert_eq!((meta(14), meta(20)), ("N0CALL".into(), "M17-TST A".into()));
        assert_eq!(lsf.0[26..28], [0, 0]);
        assert!(events.contains(&Heard::Packet(contents.to_vec())));
        assert_eq!(events.last(), Some(&END));

        // Preamble, link setup and the first frame at once, then one every 40 ms.
        assert_eq!(sent.symbols.len(), frames + 3);
        assert!(sent.symbols.len() as u32 * 40 * MS <= PACKET_TIME);
        assert!(sent.unkeyed);
        let times: Vec<_> = sent.symbols.iter().map(|(t, _)| *t - sent.from).collect();
        let paced = [0, 0].into_iter().chain(0..frames as u32);
        let expected = paced.chain([frames as u32 - 1]).map(|n| n * 40 * MS);
        assert_eq!(times, expected.collect::<Vec<_>>());
        let seconds = (frames + 3) as f64 * 0.04;
        assert_eq!(world.notes[1], format!("TX: end, {seconds:.1} s"));
        let [fate] = &world.fates[..] else {
            panic!("{:?}", world.fates)
        };
        assert!(fate.sent && fate.number == 1 && fate.text == "transmitted");
    }
}

#[test]
fn only_what_is_allowed_gets_to_wait() {
    // Off unless switched on.
    let air = Air::new("W1AW", None, 0).unwrap();
    let mut world = World::with(air, None);
    assert_eq!(world.packet(&text()), Err(PacketRefusal::Off));
    world.wait(5000 * MS);
    assert!(world.sent.is_empty() && world.air.idle());

    // Text messages and APRS are listed here, and nothing else, whatever it says.
    let mut world = World::new(1);
    for contents in [b"\x00Hi", b"\x01Hi", b"\x04Hi", b"\x06Hi", b"\x7FHi"] {
        let refused = world.packet(&packet(contents));
        assert_eq!(refused, Err(PacketRefusal::Type), "{contents:?}");
    }
    let long = packet(b"\xF7\xBF\xBF\xBFHi");
    assert_eq!(world.packet(&long), Err(PacketRefusal::Type));

    // A source that is not a callsign: reserved, a hash address, everybody.
    for source in [0, 0xEE6B_2800_0000, 0xEE6B_2800_0001, (1u64 << 48) - 1] {
        let mut lsd: [u8; 28] = lsf(0).0[..28].try_into().unwrap();
        lsd[6..12].copy_from_slice(&source.to_be_bytes()[2..]);
        let from = PacketDatagram::new(Lsf::from_lsd(&lsd), b"\x05Hi\0".to_vec()).unwrap();
        let refused = world.packet(&from);
        assert_eq!(refused, Err(PacketRefusal::Source), "{source:x}");
    }

    // Damaged on the way, in every place, or encrypted: it does not even get here.
    let whole = text().to_bytes();
    for at in 0..whole.len() {
        let mut damaged = whole.clone();
        damaged[at] ^= 1;
        assert_eq!(world.receive(&damaged), None, "{at}");
    }
    for encryption in [1, 2, 3] {
        let lsf = lsf(encryption << 3);
        let encrypted = [b"M17P", &lsf.0[..], &whole[34..]].concat();
        assert_eq!(world.receive(&encrypted), None);
    }
    world.wait(5000 * MS);
    assert!(world.sent.is_empty() && world.air.idle());
    // Both of the listed ones go out, and this shows that the others could have.
    world.packet(&text()).unwrap();
    world.packet(&packet(b"\x02Hi")).unwrap();
    world.until(2);
}

#[test]
fn four_wait_and_no_more() {
    let mut world = World::new(1);
    world.hear(true);
    for n in 1..=PACKET_QUEUE as u32 {
        assert_eq!(world.packet(&text()), Ok(n));
    }
    for _ in 0..100 {
        assert_eq!(world.packet(&text()), Err(PacketRefusal::Full));
    }
    assert!(!world.air.idle());
    world.hear(false);
    world.until(PACKET_QUEUE);
    world.wait(5000 * MS);
    // In the order in which they came.
    let numbers: Vec<_> = world.fates.iter().map(|f| (f.number, f.sent)).collect();
    assert_eq!(numbers, [(1, true), (2, true), (3, true), (4, true)]);
    assert!(world.air.idle());
}

#[test]
fn half_a_minute_is_too_long_to_wait() {
    let mut world = World::new(1);
    world.hear(true);
    world.packet(&text()).unwrap();
    world.wait(10_000 * MS);
    world.packet(&packet(b"\x02Hi")).unwrap();
    world.wait(PACKET_AGE - 10_000 * MS - TICK);
    assert!(world.fates.is_empty());
    world.wait(TICK);
    let [fate] = &world.fates[..] else {
        panic!("{:?}", world.fates)
    };
    assert!(!fate.sent && fate.number == 1 && fate.text.contains("waited for 30 s"));
    // The other one is still good.
    world.hear(false);
    world.until(1);
    world.wait(5000 * MS);
    assert_eq!((world.fates[1].number, world.fates[1].sent), (2, true));
}

/// Nobody is talked over, and a packet does not start before the radio of whoever talked
/// is back in receive.
#[test]
fn a_packet_waits_for_a_clear_channel() {
    for seed in 0..50 {
        let mut world = World::new(seed);
        world.hear(true);
        world.packet(&text()).unwrap();
        world.wait(3000 * MS);
        assert!(world.sent.is_empty());
        world.hear(false);
        let end = world.time();
        world.until(1);
        assert!(world.sent[0].from >= end + ECHO_DELAY);
    }
}

/// A chance of one in four, once in 40 ms, however often it is asked.
#[test]
fn two_hotspots_rarely_start_together() {
    let count = 10_000;
    let mut starts = [0; 4];
    for seed in 0..count {
        let mut world = World::new(seed);
        world.packet(&text()).unwrap();
        let slot = (world.until(1) - TICK).as_millis() / SLOT.as_millis();
        if let Some(n) = starts.get_mut(slot as usize) {
            *n += 1;
        }
        assert!((world.sent[0].from - TICK).as_millis().is_multiple_of(40));
    }
    let mut left = count as f64;
    for n in starts {
        assert!((n as f64 / left - 0.25).abs() < 0.03, "{starts:?}");
        left -= n as f64;
    }
}

#[test]
fn between_packets_a_user_can_break_in() {
    let mut world = World::new(3);
    for _ in 0..3 {
        world.packet(&text()).unwrap();
    }
    world.until(3);
    for pair in world.sent.windows(2) {
        // From when the transmitter is off, not from the last frame.
        assert!(pair[1].from >= pair[0].to.unwrap() + PACKET_GAP);
    }
    // Whoever talks in the gap is heard, and is not talked over.
    let mut world = World::new(3);
    world.packet(&text()).unwrap();
    world.packet(&text()).unwrap();
    world.until(1);
    world.wait(TAIL + 200 * MS);
    assert!(!world.air.deaf(world.now));
    world.hear(true);
    world.wait(8000 * MS);
    assert_eq!(world.sent.len(), 1);
}

#[test]
fn six_a_minute_are_the_most() {
    let mut world = World::new(5);
    while world.time() < 10 * MINUTE {
        let _ = world.packet(&text());
        world.wait(200 * MS);
    }
    let starts: Vec<_> = world.sent.iter().map(|t| t.from).collect();
    for group in starts.windows(PACKETS_PER_MINUTE + 1) {
        assert!(group[PACKETS_PER_MINUTE] - group[0] >= MINUTE);
    }
    // And no fewer, if so many come.
    assert!(starts.len() >= 58, "{}", starts.len());
}

/// Neither in the middle of one, nor while one is in the buffer or in the queue.
#[test]
fn voice_goes_first() {
    for seed in 0..50 {
        let mut world = World::new(seed);
        world.packet(&text()).unwrap();
        // At the same moment, so it has not started to play.
        world.voice(1, 0);
        for n in 1..100 {
            world.wait(40 * MS);
            world.voice(1, n | if n == 99 { LAST_FRAME } else { 0 });
        }
        world.until(2);
        assert!(!world.sent[0].packet && world.sent[1].packet);
        // A hundred frames, all of them, and at their time.
        let voice = &world.sent[0].symbols;
        assert_eq!(voice.len(), 103);
        for (n, pair) in voice[2..102].windows(2).enumerate() {
            assert_eq!(pair[1].0 - pair[0].0, 40 * MS, "{n}");
        }
    }
}

/// The buffer is not all that says so: `step` alone is enough.
#[test]
fn a_stream_that_plays_unheard_keeps_packets_off() {
    let mut air = Air::new("W1AW", None, 0).unwrap().with_packets(&[5], 1);
    let (start, mut orders) = (Instant::now(), Vec::new());
    // Of data, so that it does not go on the air itself.
    air.step(start, &Step::Start(lsf(3)), &mut orders);
    air.packet(start, &text()).unwrap();
    for n in 0..200 {
        air.poll(start + n * TICK, &mut orders);
    }
    assert!(!orders.contains(&Order::Key));
    air.step(start + 1000 * MS, &Step::End, &mut orders);
    for n in 200..1000 {
        air.poll(start + n * TICK, &mut orders);
    }
    assert!(orders.contains(&Order::Key));
}

#[test]
fn an_echo_goes_first() {
    for seed in 0..50 {
        let mut world = World::new(seed);
        world.packet(&text()).unwrap();
        world
            .air
            .echo(world.now, &lsf(VOICE), vec![Some([7; 16]); 5]);
        world.until(2);
        assert!(!world.sent[0].packet && world.sent[1].packet);
    }
}

/// Its checksum would fail, and the time on the air be wasted.
#[test]
fn a_packet_is_not_cut_off_for_voice() {
    let longest = packet(&[2; MAX_BYTES]);
    let mut world = World::new(1);
    world.packet(&longest).unwrap();
    world.until(1);
    for n in 0..200 {
        world.voice(1, n | if n == 199 { LAST_FRAME } else { 0 });
        world.wait(40 * MS);
    }
    world.wait(5000 * MS);
    let [packet, voice] = &world.sent[..] else {
        panic!("{}", world.sent.len())
    };
    assert!(received(packet).contains(&Heard::Packet(vec![2; MAX_BYTES])));
    assert!(world.fates[0].sent);
    // The voice waited for up to 2 s, so of its 8 s it loses little.
    assert!(!voice.packet && voice.from <= packet.to.unwrap() + TURNAROUND + 40 * MS);
    let lost = 200 - (voice.symbols.len() - 3);
    assert!(lost < 25, "{lost}");
}

/// An echo that is due meanwhile waits for its end.
#[test]
fn a_packet_is_not_held_up_by_an_echo() {
    let mut world = World::new(1);
    world.packet(&packet(&[2; MAX_BYTES])).unwrap();
    world.until(1);
    world
        .air
        .echo(world.now, &lsf(VOICE), vec![Some([7; 16]); 5]);
    world.until(2);
    assert!(received(&world.sent[0]).contains(&Heard::Packet(vec![2; MAX_BYTES])));
    assert!(world.sent[0].packet && !world.sent[1].packet);
}

/// The transmitter stops in the middle. It needs a second until it is off, and as long
/// as it has not said so, the rest is ordered for nothing.
#[test]
fn a_packet_that_was_interrupted_is_over() {
    for (starved, late) in [(false, false), (true, false), (false, true), (true, true)] {
        let mut world = World::new(1);
        // Longer than this test.
        world.tail = 10 * MINUTE;
        world.packet(&packet(&[2; 200])).unwrap();
        world.until(1);
        world.wait(80 * MS);
        assert_eq!(world.sent[0].symbols.len(), 5);
        if late {
            world.wait(TAIL);
        }
        assert_eq!(world.sent[0].unkeyed, late);
        assert!(world.fates.is_empty());
        (world.stops, world.tail) = (None, TAIL);
        world.sent[0].to = Some(world.time());
        if starved {
            world.air.interrupted(world.now);
        } else {
            world.air.finished(world.now);
        }
        world.wait(10_000 * MS);
        assert_eq!(world.sent.len(), 1);
        assert_eq!(world.sent[0].unkeyed, late);
        assert!(world.air.idle());
        let [fate] = &world.fates[..] else {
            panic!("{:?}", world.fates)
        };
        assert!(!fate.sent && fate.text.contains("the transmitter stopped"));
        // The next one still keeps its distance.
        world.packet(&text()).unwrap();
        world.until(2);
    }
}

/// The watchdog did not pass its check.
#[test]
fn a_transmitter_that_refuses_gets_no_packets() {
    let mut world = World::new(1);
    world.hear(true);
    world.packet(&text()).unwrap();
    world.packet(&text()).unwrap();
    world.air.set_refused(true);
    world.hear(false);
    assert!(world.air.idle());
    assert_eq!(world.packet(&text()), Err(PacketRefusal::Watchdog));
    world.wait(5000 * MS);
    assert!(world.sent.is_empty());
    assert_eq!(world.fates.len(), 2);
    let text_ = "not transmitted: transmitting is refused";
    assert!(world.fates.iter().all(|f| !f.sent && f.text == text_));
    // They are not made up for.
    world.air.set_refused(false);
    world.wait(5000 * MS);
    assert!(world.sent.is_empty());
    world.packet(&text()).unwrap();
    world.until(1);
}

/// Fills the 10 minutes with voice, but for `left`.
fn worn(left: Duration) -> World {
    let mut world = World::new(1);
    world.tail = Duration::ZERO;
    let mut to_send = MAX_ON_AIR - left;
    let mut id = 0;
    while !to_send.is_zero() {
        id += 1;
        let over = to_send.min(150_000 * MS);
        to_send -= over;
        // The transmission is on from the first frame to the one that ends it.
        let count = (over.as_millis() / 40) as u16 + 1;
        for n in 0..count {
            let last = if n + 1 == count { LAST_FRAME } else { 0 };
            world.voice(id, n | last);
            world.wait(40 * MS);
        }
        world.wait(1000 * MS);
    }
    world
}

/// Voice and packets share the 10 minutes in 15, and a packet is never cut off, so it
/// starts only if all of it fits.
#[test]
fn the_limit_of_10_minutes_is_for_packets_too() {
    let longest = packet(&[2; MAX_BYTES]);
    let run_out = 2000 * MS;
    // It fits just so.
    let mut world = worn(PACKET_TIME + run_out + 40 * MS);
    let before = world.sent.len();
    assert!(!world.air.resting());
    world.packet(&longest).unwrap();
    world.until(before + 1);
    assert!(world.sent[before].packet);

    // It does not, but the hotspot does not rest either.
    let mut world = worn(PACKET_TIME + run_out - 40 * MS);
    let before = world.sent.len();
    world.packet(&longest).unwrap();
    world.wait(PACKET_AGE - 100 * MS);
    assert!(!world.air.resting());
    assert_eq!((world.sent.len(), world.fates.len()), (before, 0));

    // Whoever waits when the rest begins is not kept for minutes, and nobody new is
    // taken before its end.
    let mut world = worn(run_out + 1000 * MS);
    world.packet(&text()).unwrap();
    for n in 0..50 {
        world.voice(99, n);
        world.wait(40 * MS);
    }
    world.wait(500 * MS);
    assert!(world.air.resting());
    let text_ = "not transmitted: the transmitter rests";
    assert!(world.fates.iter().any(|f| f.text == text_));
    assert_eq!(world.packet(&text()), Err(PacketRefusal::Resting));
    let before = world.sent.len();
    while world.air.resting() {
        let _ = world.packet(&text());
        world.wait(1000 * MS);
        assert!(world.time() < 2 * WINDOW);
    }
    assert_eq!(world.sent.len(), before);
    world.packet(&text()).unwrap();
    world.until(before + 1);
}

/// Packets alone cannot use up the 10 minutes, but what they use counts.
#[test]
fn packets_count_for_the_limit() {
    let mut world = worn(FREE);
    let (longest, before) = (packet(&[2; MAX_BYTES]), world.sent.len());
    world.tail = TAIL;
    while world.time() < WINDOW - FREE {
        let _ = world.packet(&longest);
        world.wait(200 * MS);
    }
    let on: Duration = world.sent.iter().filter_map(|t| Some(t.to? - t.from)).sum();
    assert!(on <= MAX_ON_AIR, "{on:?}");
    assert!(on > MAX_ON_AIR - 6000 * MS, "{on:?}");
    assert!(world.sent.len() > before + 15);
}

/// The pause after a transmission that was cut off at 180 s.
#[test]
fn a_packet_waits_for_the_end_of_the_rest_after_a_cut() {
    let mut world = World::new(1);
    let mut n = 0;
    while world.sent.is_empty() || world.sent[0].to.is_none() {
        world.voice(1, n);
        n += 1;
        world.wait(40 * MS);
    }
    world.voice(1, n | LAST_FRAME);
    assert!(world.notes[1].contains("cut off at 180 s"));
    world.packet(&text()).unwrap();
    world.until(2);
    assert!(world.sent[1].from >= world.sent[0].to.unwrap() + 10_000 * MS);
}

/// 10,000 of the longest datagrams in a minute, while `each` is called every 5 ms.
fn flood(world: &mut World, mut each: impl FnMut(&mut World, u32)) {
    let datagram = packet(&[2; MAX_BYTES]).to_bytes();
    assert_eq!(datagram.len(), 859);
    let start = world.now;
    for n in 0..10_000u32 {
        while world.now < start + n * MINUTE / 10_000 {
            world.tick();
            let tick = (world.now - start).as_millis() / TICK.as_millis();
            each(world, tick as u32);
        }
        world.receive(&datagram);
    }
    world.wait(MINUTE);

    let packets = world.packets();
    for group in packets.windows(PACKETS_PER_MINUTE + 1) {
        assert!(group[PACKETS_PER_MINUTE].from - group[0].from >= MINUTE);
    }
    for pair in packets.windows(2) {
        assert!(pair[1].from >= pair[0].to.unwrap() + PACKET_GAP);
    }
    for packet in &packets {
        assert!(packet.unkeyed && packet.symbols.len() <= 36);
        assert!(packet.to.unwrap() - packet.from <= PACKET_TIME + TAIL);
    }
    let flooded = packets.iter().filter(|p| p.from < MINUTE).count();
    assert!(flooded <= PACKETS_PER_MINUTE, "{flooded}");
    assert!(world.air.idle());
}

#[test]
fn a_flood_does_not_hold_the_transmitter() {
    let mut world = World::new(1);
    flood(&mut world, |_, _| ());
    // The six, and what was left in the queue.
    let count = world.sent.len();
    assert!((6..=10).contains(&count), "{count}");
}

/// A stream plays that began before: not one packet, and not a frame of it is lost.
#[test]
fn a_flood_does_not_disturb_a_stream() {
    let mut world = World::new(2);
    world.voice(1, 0);
    world.wait(40 * MS);
    flood(&mut world, |world, tick| {
        if tick % 8 == 0 && tick <= 10_000 {
            let last = if tick == 10_000 { LAST_FRAME } else { 0 };
            world.voice(1, (tick / 8) as u16 | last);
        }
    });
    let stream = &world.sent[0];
    assert!(!stream.packet);
    assert_eq!(stream.symbols.len(), 1251 + 3);
    let after = stream.to.unwrap();
    assert!(world.packets().iter().all(|p| p.from >= after));
    assert!(!world.packets().is_empty());
}

/// Overs of 4 s with 6 s between them. A packet may be on the air when one begins,
/// which costs it a second at most.
#[test]
fn a_flood_leaves_room_for_overs() {
    let mut world = World::new(3);
    flood(&mut world, |world, tick| {
        let (over, tick) = (tick / 2000, tick % 2000);
        if tick % 8 == 0 && tick < 800 {
            let last = if tick == 792 { LAST_FRAME } else { 0 };
            world.voice(over as u16 + 1, (tick / 8) as u16 | last);
        }
    });
    let voices: Vec<_> = world.sent.iter().filter(|t| !t.packet).collect();
    assert_eq!(voices.len(), 6);
    assert!(voices.iter().all(|v| v.symbols.len() >= 100 + 3 - 25));
    assert!(world.packets().len() >= 3);
}

/// A user who talks now and then: `tick` sees that nobody is talked over.
#[test]
fn a_flood_does_not_talk_over_a_user() {
    let mut world = World::new(4);
    flood(&mut world, |world, tick| {
        if tick % 1500 == 0 {
            world.hear(tick % 3000 == 0);
        }
    });
    assert!(world.packets().len() >= 3);
}
