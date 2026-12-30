//! Packets from the reflector that wait to be transmitted, and how often one may be.
//! When the channel is free for them is up to `air`. No I/O.
//!
//! Anybody can send packets to a reflector, so whatever comes, few are kept, and few
//! go out.

use crate::playout::FRAME_PERIOD;
use m17_net::packet::PacketDatagram;
use m17_sys::packet::{MAX_FRAMES, split};
use std::{
    collections::VecDeque,
    time::{Duration, Instant},
};

/// Packets that may wait.
pub const PACKET_QUEUE: usize = 4;
/// How long one may wait. After that nobody expects it any more.
pub const PACKET_AGE: Duration = Duration::from_secs(30);
/// Between two of them, so that a user can break in. It counts from when the
/// transmitter is off and the receiver listens again.
pub const PACKET_GAP: Duration = Duration::from_secs(3);
/// So many start in any `MINUTE` at most.
pub const PACKETS_PER_MINUTE: usize = 6;
pub const MINUTE: Duration = Duration::from_secs(60);
/// While the channel is clear, a packet starts with a chance of one in four, once in
/// this time. So two hotspots that wait for the same end do not start together. See
/// "Carrier-sense Multiple Access" in M17_spec 2.2.0.
pub const SLOT: Duration = Duration::from_millis(40);
/// The longest one: preamble, link setup, its frames and the end marker.
pub const PACKET_TIME: Duration = FRAME_PERIOD.saturating_mul(MAX_FRAMES as u32 + 3);

/// Why a packet does not get to wait for the transmitter.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PacketRefusal {
    /// Not switched on.
    Off,
    /// Its type is not listed.
    Type,
    /// Its source is not a callsign.
    Source,
    /// The transmitter would refuse to start.
    Watchdog,
    /// The transmitter was on too much lately.
    Resting,
    /// Too many wait already.
    Full,
}

impl PacketRefusal {
    pub fn text(self) -> &'static str {
        match self {
            Self::Off => "not transmitted: transmit.packets is off",
            Self::Type => "not transmitted: its type is not in transmit.packet_types",
            Self::Source => "not transmitted: no callsign as its source",
            Self::Watchdog => "not transmitted: transmitting is refused",
            Self::Resting => "not transmitted: the transmitter rests",
            Self::Full => "not transmitted: too many are waiting",
        }
    }
}

/// What became of a packet that waited.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Fate {
    /// The number it got when it came.
    pub number: u32,
    pub from: String,
    pub sent: bool,
    pub text: &'static str,
}

pub struct Waiting {
    pub number: u32,
    pub datagram: PacketDatagram,
    since: Instant,
}

/// By default nothing gets in.
#[derive(Default)]
pub struct Packets {
    /// Types that may be sent. `None` if none may.
    types: Option<Vec<u32>>,
    waiting: VecDeque<Waiting>,
    /// When the latest ones started, `PACKETS_PER_MINUTE` at most.
    started: VecDeque<Instant>,
    /// When the one before is long enough ago.
    gap_until: Option<Instant>,
    /// When to draw again.
    next_slot: Option<Instant>,
    random: u64,
    number: u32,
    fates: Vec<Fate>,
}

impl Packets {
    pub fn new(types: &[u32], seed: u64) -> Self {
        Packets {
            types: Some(types.to_vec()),
            random: seed,
            ..Self::default()
        }
    }

    pub fn is_empty(&self) -> bool {
        self.waiting.is_empty()
    }

    /// Whether this one may ever be sent. That it is whole and not encrypted is
    /// certain, or it would not be a `PacketDatagram`.
    pub fn check(&self, datagram: &PacketDatagram) -> Result<(), PacketRefusal> {
        let types = self.types.as_ref().ok_or(PacketRefusal::Off)?;
        if !split(datagram.packet()).is_some_and(|(kind, _)| types.contains(&kind)) {
            Err(PacketRefusal::Type)
        } else if !datagram.lsf().source_is_station() {
            // Nobody could tell who sent it.
            Err(PacketRefusal::Source)
        } else {
            Ok(())
        }
    }

    /// Its number, by which `fates` calls it.
    pub fn push(&mut self, now: Instant, datagram: &PacketDatagram) -> Result<u32, PacketRefusal> {
        if self.waiting.len() >= PACKET_QUEUE {
            return Err(PacketRefusal::Full);
        }
        self.number = self.number.wrapping_add(1);
        self.waiting.push_back(Waiting {
            number: self.number,
            datagram: datagram.clone(),
            since: now,
        });
        Ok(self.number)
    }

    /// Drops those that have waited too long.
    pub fn expire(&mut self, now: Instant) {
        while let Some(old) = self.waiting.pop_front_if(|w| now >= w.since + PACKET_AGE) {
            self.drop_one(old, "not transmitted: it waited for 30 s");
        }
    }

    pub fn clear(&mut self, why: PacketRefusal) {
        while let Some(packet) = self.waiting.pop_front() {
            self.drop_one(packet, why.text());
        }
    }

    fn drop_one(&mut self, packet: Waiting, text: &'static str) {
        self.fates.push(Fate {
            number: packet.number,
            from: packet.datagram.lsf().src(),
            sent: false,
            text,
        });
    }

    /// The one that starts now, if one does. Only ask while the channel is clear.
    pub fn start(&mut self, now: Instant) -> Option<Waiting> {
        let gap = self.gap_until.is_some_and(|t| now < t);
        if self.waiting.is_empty() || gap || self.next_slot.is_some_and(|t| now < t) {
            return None;
        }
        self.started.retain(|t| now < *t + MINUTE);
        if self.started.len() >= PACKETS_PER_MINUTE {
            return None;
        }
        self.next_slot = Some(now + SLOT);
        if self.draw() >> 62 != 0 {
            return None;
        }
        self.started.push_back(now);
        self.waiting.pop_front()
    }

    /// The transmitter is off again.
    pub fn ended(&mut self, now: Instant, fate: Fate) {
        self.gap_until = Some(now + PACKET_GAP);
        self.fates.push(fate);
    }

    /// What became of packets since the last time.
    pub fn fates(&mut self) -> Vec<Fate> {
        std::mem::take(&mut self.fates)
    }

    /// SplitMix64, <https://prng.di.unimi.it/splitmix64.c>.
    fn draw(&mut self) -> u64 {
        self.random = self.random.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let z = (self.random ^ self.random >> 30).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        let z = (z ^ z >> 27).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ z >> 31
    }
}
