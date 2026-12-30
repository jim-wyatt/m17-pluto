//! A hostile reflector: its datagrams go through the client, the playout buffer
//! and the rules for what is transmitted, connected as in `hotspot::run`.
#![no_main]

use arbitrary::Arbitrary;
use hotspot::{
    air::{Air, MAX_FRAMES, Order},
    playout::{Playout, Step},
};
use libfuzzer_sys::fuzz_target;
use m17_net::{
    client::{Client, Config, Event},
    packet::{PacketDatagram, StreamPacket},
};
use m17_phy::rx;
use m17_sys::{Frame, Lsf, crc, packet::frames, packet_sync};
use std::{
    collections::VecDeque,
    time::{Duration, Instant},
};

/// The transmitter stops by itself after this long without a frame.
const STARVED: Duration = Duration::from_millis(200);
/// How long it needs to stop, with the proof that the watchdog works, and how often
/// the main loop looks at the clock.
const TAIL: Duration = Duration::from_millis(1100);
const TICK: Duration = Duration::from_millis(20);
/// The types that may go on the air here: a text message and APRS.
const TYPES: [u8; 2] = [5, 2];
const MINUTE: Duration = Duration::from_secs(60);
/// Longer than a packet waits and takes to send.
const KEPT: Duration = Duration::from_secs(35);

#[derive(Arbitrary, Debug)]
enum Op {
    Raw(Vec<u8>),
    Control(u8),
    /// Undamaged stream frames, `step` apart in number and `gap_ms` in time.
    Stream {
        id: u8,
        voice: bool,
        lsd: [u8; 28],
        number: u16,
        step: u8,
        count: u16,
        gap_ms: u8,
        last: bool,
    },
    /// A packet with right CRCs, unless it is damaged after that.
    Packet {
        lsd: [u8; 28],
        plain: bool,
        packet: Vec<u8>,
        damage: Option<(u16, u8)>,
    },
    /// An undamaged packet from a callsign.
    Message {
        kind: u8,
        /// A stream begins right after it.
        voice: bool,
        contents: Vec<u8>,
        /// How often it comes again, 3 s apart: enough to reach the limit per minute.
        again: u8,
    },
    Wait(u16),
    /// Somebody talks on the radio, or stops.
    Heard(bool),
    TransmitterStopped,
    /// It stopped for want of frames.
    TransmitterStarved,
    /// The watchdog has gone, or is back.
    Refused(bool),
}

struct World {
    now: Instant,
    client: Client,
    playout: Playout,
    air: Air,
    keyed: bool,
    refused: bool,
    unkeyed: bool,
    symbols: u32,
    /// The frames of a packet that is on the air.
    packet: Option<Vec<Frame>>,
    /// Packets that may go on the air, and when they came.
    allowed: VecDeque<(Instant, Vec<u8>)>,
    /// When packets started.
    started: VecDeque<Instant>,
    /// When the transmitter was off after the last one.
    packet_ended: Option<Instant>,
    /// Since when somebody talks on the radio.
    heard: Option<Instant>,
    /// When somebody stopped.
    released: Option<Instant>,
    last_order: Instant,
    /// Missing frames in a row.
    silence: u32,
}

impl World {
    fn receive(&mut self, datagram: &[u8]) {
        if may_be_sent(datagram) {
            let packet = datagram[34..datagram.len() - 2].to_vec();
            self.allowed.push_back((self.now, packet));
        }
        self.client.receive(self.now, datagram);
        // No more goes out than came in, give or take a timer.
        let answers = std::iter::from_fn(|| self.client.transmit()).count();
        assert!(answers <= 2, "{answers} answers to one datagram");
        self.settle();
    }

    fn settle(&mut self) {
        self.client.poll(self.now);
        while self.client.transmit().is_some() {}
        while let Some(event) = self.client.event() {
            match event {
                Event::Frame(packet) => {
                    assert_eq!(StreamPacket::parse(&packet.to_bytes()), Some(packet));
                    self.playout.push(self.now, packet);
                }
                Event::End { stream_id, .. } => self.playout.close(stream_id),
                Event::Packet(packet) => {
                    // A packet, and not encrypted.
                    assert_eq!(packet.lsf().type_field() & 0x19, 0);
                    assert!((2..=823).contains(&packet.packet().len()));
                    let bytes = packet.to_bytes();
                    if self.air.packet(self.now, &packet).is_ok() {
                        assert!(may_be_sent(&bytes) && !self.refused);
                    }
                    assert_eq!(PacketDatagram::parse(&bytes), Some(packet));
                }
                _ => {}
            }
        }
        let (mut steps, mut orders) = (Vec::new(), Vec::new());
        if self.air.busy(self.now) {
            self.playout.hold(self.now);
        }
        self.playout.poll(self.now, &mut steps);
        for step in &steps {
            match step {
                Step::Frame(None) => self.silence += 1,
                _ => self.silence = 0,
            }
            self.air.step(self.now, step, &mut orders);
        }
        let voice = self.playout.next_due().is_some();
        self.air.set_voice_waits(voice);
        self.air.poll(self.now, &mut orders);
        self.air.fates();
        let is_packet = |frame: Option<&Order>| matches!(frame, Some(Order::Symbols(s)) if s[..8] == packet_sync());
        // What follows the preamble and the link setup says what it is.
        let first = orders.iter().position(|o| *o == Order::Key);
        let packet = first.is_some_and(|key| is_packet(orders.get(key + 3)));
        for order in orders {
            if !matches!(order, Order::Note(_)) {
                self.last_order = self.now;
            }
            match order {
                Order::Key => {
                    assert!(!self.keyed && !self.refused);
                    (self.keyed, self.unkeyed, self.symbols) = (true, false, 0);
                    let stale = |t: Instant| self.now >= t + Duration::from_secs(1);
                    assert!(self.heard.is_none_or(stale), "talked over somebody");
                    if packet {
                        assert!(!voice, "a packet before voice");
                        self.start_packet();
                    }
                }
                Order::Symbols(symbols) => {
                    assert!(self.keyed && !self.unkeyed);
                    assert!(symbols.iter().all(|s| [-3, -1, 1, 3].contains(s)));
                    self.symbols += 1;
                    if let Some(packet) = &mut self.packet {
                        packet.push(symbols);
                    }
                    assert!(self.symbols <= MAX_FRAMES, "longer than 180 s");
                }
                Order::Unkey => {
                    assert!(self.keyed && !self.unkeyed);
                    self.unkeyed = true;
                    if let Some(sent) = &self.packet {
                        let [_, _, sent @ .., _] = &sent[..] else {
                            panic!("a packet without frames")
                        };
                        assert!((1..=33).contains(&sent.len()));
                        let mut allowed = self.allowed.iter();
                        assert!(allowed.any(|(_, p)| frames(p).unwrap() == sent));
                    }
                }
                Order::Check | Order::Recheck => unreachable!("only `run` asks for that"),
                Order::Note(text) => assert!(text.len() < 200 && !text.contains('\n')),
            }
        }
    }

    fn start_packet(&mut self) {
        let now = self.now;
        self.packet = Some(Vec::new());
        self.allowed.retain(|(came, _)| now < *came + KEPT);
        self.started.retain(|t| now < *t + MINUTE);
        self.started.push_back(now);
        assert!(self.started.len() <= 6, "too many packets");
        let gap = Duration::from_secs(3);
        assert!(self.packet_ended.is_none_or(|t| now >= t + gap));
        let ready = Duration::from_millis(500);
        assert!(self.released.is_none_or(|t| now >= t + ready), "too early");
    }

    /// The transmitter is off.
    fn off(&mut self) {
        self.keyed = false;
        if self.packet.take().is_some() {
            self.packet_ended = Some(self.now);
        }
    }

    /// The transmitter as it is, in small steps.
    fn wait(&mut self, time: Duration) {
        let until = self.now + time;
        while self.now < until {
            self.now = until.min(self.now + TICK);
            self.settle();
            if !self.keyed {
                continue;
            }
            if self.unkeyed {
                if self.now >= self.last_order + TAIL {
                    self.off();
                    self.air.completed(self.now);
                }
            } else {
                assert!(
                    self.now < self.last_order + STARVED,
                    "left the transmitter waiting"
                );
                assert!(
                    self.packet.is_some() || self.silence <= 25,
                    "on the air for nothing but silence"
                );
            }
        }
    }
}

fn packet_datagram(lsf: &Lsf, packet: &[u8]) -> Vec<u8> {
    let sum = crc(packet).to_be_bytes();
    [b"M17P", &lsf.0[..], packet, &sum].concat()
}

/// By the M17 specification, and not with the code that is tested: a datagram with a
/// packet whose link setup and contents are undamaged, that is not encrypted, whose
/// source is a callsign and whose type is one of `TYPES`.
fn may_be_sent(d: &[u8]) -> bool {
    (38..=859).contains(&d.len())
        && &d[..4] == b"M17P"
        && crc(&d[4..34]) == 0
        && crc(&d[34..]) == 0
        && d[17] & 0b1_1001 == 0
        && (1..=0xEE6B_27FF_FFFF).contains(&d[10..16].iter().fold(0, |n, b| n << 8 | u64::from(*b)))
        && TYPES.contains(&d[34])
}

fuzz_target!(|input: (u8, Vec<Op>)| {
    let (seed, ops) = input;
    let now = Instant::now();
    let config = Config {
        callsign: "W1AW    H".into(),
        module: 'A',
        listen_only: false,
    };
    let mut world = World {
        now,
        client: Client::new(&config, now).unwrap(),
        playout: Playout::new(Duration::from_millis(200)),
        air: Air::new("W1AW", Some("M17-ABC A"), 0)
            .unwrap()
            .with_packets(&TYPES.map(u32::from), seed.into()),
        keyed: false,
        refused: false,
        unkeyed: false,
        symbols: 0,
        packet: None,
        allowed: VecDeque::new(),
        started: VecDeque::new(),
        packet_ended: None,
        heard: None,
        released: None,
        last_order: now,
        silence: 0,
    };
    world.settle();
    // Little happens without a link, so start with one. `Control` can end it.
    world.receive(b"ACKN");
    let mut left = 6000u16;
    for op in ops {
        match op {
            Op::Raw(bytes) => world.receive(&bytes),
            Op::Control(n) => {
                let messages: [&[u8]; 6] = [
                    b"ACKN",
                    b"PING\0\0\0\0\0\x01",
                    b"NACK",
                    b"DISC\0\0\0\0\0\x01",
                    b"DISC",
                    b"PONG\0\0\0\0\0\x01",
                ];
                world.receive(messages[usize::from(n) % messages.len()]);
            }
            Op::Stream {
                id,
                voice,
                mut lsd,
                number,
                step,
                count,
                gap_ms,
                last,
            } => {
                if voice {
                    lsd[12..14].copy_from_slice(&[0, 5]);
                }
                let count = count.min(left);
                left -= count;
                for i in 0..count {
                    let end = if last && i + 1 == count { 0x8000 } else { 0 };
                    let number = number.wrapping_add(i.wrapping_mul(step.into())) & 0x7FFF;
                    let packet = StreamPacket {
                        stream_id: id.into(),
                        lsf: Lsf::from_lsd(&lsd),
                        frame_number: number | end,
                        payload: [i as u8; 16],
                    };
                    world.receive(&packet.to_bytes());
                    world.wait(Duration::from_millis(gap_ms.into()));
                }
            }
            Op::Packet {
                mut lsd,
                plain,
                packet,
                damage,
            } => {
                if plain {
                    lsd[13] &= 0xE6;
                }
                let mut datagram = packet_datagram(&Lsf::from_lsd(&lsd), &packet);
                if let Some((at, bits)) = damage {
                    let at = usize::from(at) % datagram.len();
                    datagram[at] ^= bits;
                }
                world.receive(&datagram);
            }
            Op::Message {
                kind,
                voice,
                mut contents,
                again,
            } => {
                contents.truncate(822);
                // Half of them may go on the air. 4 is IPv4.
                let kind = TYPES.get(usize::from(kind % 4)).copied();
                contents.insert(0, kind.unwrap_or(4));
                let lsf = Lsf::new("AB1CD", "N0CALL", 0).unwrap();
                let datagram = packet_datagram(&lsf, &contents);
                world.receive(&datagram);
                if voice {
                    let first = StreamPacket {
                        stream_id: again.into(),
                        lsf: Lsf::new("AB1CD", "N0CALL", 5).unwrap(),
                        frame_number: 0,
                        payload: [0; 16],
                    };
                    world.receive(&first.to_bytes());
                }
                for _ in 0..again % 16 {
                    // As long as this many frames of a stream, in steps of the clock.
                    let Some(rest) = left.checked_sub(150) else {
                        break;
                    };
                    left = rest;
                    world.wait(Duration::from_secs(3));
                    world.receive(&datagram);
                }
            }
            Op::Wait(ms) => world.wait(Duration::from_millis(ms.into())),
            Op::Heard(true) => {
                let lsf = Lsf::from_lsd(&[1; 28]);
                world.air.heard(world.now, &rx::Event::Lsf(lsf));
                world.heard = Some(world.now);
            }
            Op::Heard(false) => {
                let end = rx::Event::End { timed_out: false };
                world.air.heard(world.now, &end);
                world.heard = None;
                world.released = Some(world.now);
            }
            Op::TransmitterStopped => {
                if world.keyed {
                    world.off();
                    world.air.finished(world.now);
                }
            }
            Op::TransmitterStarved => {
                if world.keyed {
                    world.off();
                    world.air.interrupted(world.now);
                }
            }
            // It turns out at the end of a transmission, or between two.
            Op::Refused(refused) => {
                if !world.keyed {
                    world.refused = refused;
                    world.air.set_refused(refused);
                }
            }
        }
    }
    // Once the reflector is silent, what it sent is soon over. A packet may have waited
    // for 30 s before it starts.
    for _ in 0..700 {
        if world.playout.next_due().is_none() && !world.keyed && world.air.idle() {
            break;
        }
        world.wait(Duration::from_millis(50));
    }
    assert_eq!(world.playout.next_due(), None, "still playing after 35 s");
    assert!(
        !world.keyed && world.air.idle(),
        "still on the air after 35 s"
    );
});
