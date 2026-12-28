//! A reflector for tests, without I/O. It copies what mrefd 1.1.6 does for
//! simple clients: linking, keep-alives, one stream per module, packets, and the
//! parrot. It has no interlinks, or black and white lists. It can also behave like those
//! before mrefd 1.0, and urfd.

use crate::{
    client::may_listen,
    packet::{LAST_FRAME, StreamPacket, with_address},
};
use m17_sys::{Lsf, callsign, crc};
use std::{
    collections::VecDeque,
    net::SocketAddr,
    time::{Duration, Instant},
};

const PING_PERIOD: Duration = Duration::from_secs(3);
const CLIENT_TIMEOUT: Duration = Duration::from_secs(30);
const STREAM_TIMEOUT: Duration = Duration::from_millis(1600);
const FRAME_PERIOD: Duration = Duration::from_millis(40);
const MAX_PARROT_FRAMES: usize = 500;
const PACKET_DELAY: Duration = Duration::from_millis(100);
/// Of a datagram with a packet. It takes one byte more than there can be.
const PACKET_BYTES: std::ops::RangeInclusive<usize> = 38..=860;

struct Station {
    from: SocketAddr,
    module: u8,
    listen_only: bool,
    last_heard: Instant,
    address: [u8; 6],
    parrot: Option<Parrot>,
    /// A packet for the parrot, and when it goes back.
    packet: Option<(Instant, Vec<u8>)>,
}

struct Parrot {
    frames: VecDeque<StreamPacket>,
    last_heard: Instant,
    /// Set once it plays back: when the next frame goes out, and its number.
    playing: Option<(Instant, u16)>,
}

struct Stream {
    module: u8,
    stream_id: u16,
    last_heard: Instant,
}

pub struct Reflector {
    address: [u8; 6],
    modules: Vec<u8>,
    legacy: bool,
    stations: Vec<Station>,
    streams: Vec<Stream>,
    next_ping: Instant,
    next_stream_id: u16,
    out: VecDeque<(SocketAddr, Vec<u8>)>,
}

impl Reflector {
    /// `name` is like "M17-TST" and `modules` like "ABC".
    pub fn new(name: &str, modules: &str, now: Instant) -> Result<Self, m17_sys::Error> {
        Ok(Reflector {
            address: m17_sys::address(name)?,
            modules: modules.bytes().collect(),
            legacy: false,
            stations: Vec::new(),
            streams: Vec::new(),
            next_ping: now + PING_PERIOD,
            next_stream_id: 1,
            out: VecDeque::new(),
        })
    }

    /// Passes on only streams, and of these only what is addressed to the module, such as
    /// "M17-TST A". Whoever gets one finds their own callsign as its destination.
    pub fn legacy(self) -> Self {
        Reflector {
            legacy: true,
            ..self
        }
    }

    pub fn transmit(&mut self) -> Option<(SocketAddr, Vec<u8>)> {
        self.out.pop_front()
    }

    pub fn clients(&self) -> usize {
        self.stations.len()
    }

    /// Drop every client, as when the reflector shuts down.
    pub fn disconnect_all(&mut self) {
        let address = self.address;
        for station in std::mem::take(&mut self.stations) {
            self.send(station.from, &with_address(b"DISC", &address));
        }
    }

    pub fn receive(&mut self, now: Instant, from: SocketAddr, datagram: &[u8]) {
        let known = self.stations.iter().position(|s| s.from == from);
        match (datagram.get(..4), datagram.len()) {
            (Some(magic @ (b"CONN" | b"LSTN")), 11) => {
                let address = datagram[4..10].try_into().unwrap_or_default();
                if magic == b"LSTN" && !may_listen(&address) {
                    return;
                }
                let module = datagram[10];
                if known.is_some() || !self.modules.contains(&module) {
                    self.send(from, b"NACK");
                    return;
                }
                self.stations.push(Station {
                    from,
                    module,
                    listen_only: magic == b"LSTN",
                    last_heard: now,
                    address,
                    parrot: None,
                    packet: None,
                });
                self.send(from, b"ACKN");
            }
            (Some(b"PING" | b"PONG"), 10) => {
                if let Some(i) = known {
                    self.stations[i].last_heard = now;
                }
            }
            (Some(b"DISC"), 10) => {
                if let Some(i) = known {
                    self.stations.remove(i);
                    self.send(from, b"DISC");
                }
            }
            (Some(b"M17 "), _) => {
                if let (Some(i), Some(frame)) = (known, StreamPacket::parse(datagram)) {
                    self.stream(now, i, frame);
                }
            }
            (Some(b"M17P"), size) if PACKET_BYTES.contains(&size) => {
                // A set bit here means a stream.
                if let Some(i) = known.filter(|_| datagram[17] & 1 == 0) {
                    self.packet(now, i, datagram.to_vec());
                }
            }
            _ => {}
        }
    }

    pub fn poll(&mut self, now: Instant) {
        self.streams.retain(|s| now < s.last_heard + STREAM_TIMEOUT);
        if now >= self.next_ping {
            self.next_ping = now + PING_PERIOD;
            let (stay, gone): (Vec<_>, Vec<_>) = std::mem::take(&mut self.stations)
                .into_iter()
                .partition(|s| now < s.last_heard + CLIENT_TIMEOUT);
            self.stations = stay;
            let (ping, disc) = (
                with_address(b"PING", &self.address),
                with_address(b"DISC", &self.address),
            );
            let live: Vec<_> = self.stations.iter().map(|s| s.from).collect();
            live.into_iter().for_each(|to| self.send(to, &ping));
            gone.iter().for_each(|s| self.send(s.from, &disc));
        }
        for i in 0..self.stations.len() {
            self.play(now, i);
            let station = &mut self.stations[i];
            if let Some((_, packet)) = station.packet.take_if(|(at, _)| now >= *at) {
                let to = station.from;
                self.send(to, &packet);
            }
        }
    }

    fn stream(&mut self, now: Instant, i: usize, mut frame: StreamPacket) {
        if self.stations[i].listen_only {
            return;
        }
        self.stations[i].last_heard = now;
        let destination = callsign(frame.lsf.0[..6].try_into().unwrap());
        if destination.contains("PARROT") {
            self.record(now, i, frame);
            return;
        }
        let (from, module) = (self.stations[i].from, self.stations[i].module);
        if self.legacy {
            let wanted = format!("{:8}{}", callsign(&self.address), char::from(module));
            if destination != wanted {
                return;
            }
        } else if destination.starts_with("M17-") {
            frame.lsf.0[..6].fill(0xFF);
        }
        match self.streams.iter_mut().find(|s| s.module == module) {
            Some(s) if s.stream_id != frame.stream_id => return,
            None if frame.stream_id == 0 => return,
            Some(s) => s.last_heard = now,
            None => self.streams.push(Stream {
                module,
                stream_id: frame.stream_id,
                last_heard: now,
            }),
        }
        let others: Vec<_> = self
            .stations
            .iter()
            .filter(|s| s.module == module && s.from != from && s.parrot.is_none())
            .map(|s| (s.from, s.address))
            .collect();
        for (to, address) in others {
            if self.legacy {
                frame.lsf = frame.lsf.with_dst(&address);
            }
            self.send(to, &frame.to_bytes());
        }
        if frame.is_last() {
            self.streams.retain(|s| s.module != module);
        }
    }

    /// It goes to the others as it came, damaged, encrypted or not.
    fn packet(&mut self, now: Instant, i: usize, mut datagram: Vec<u8>) {
        if self.stations[i].listen_only || self.legacy {
            return;
        }
        self.stations[i].last_heard = now;
        let destination = callsign(datagram[4..10].try_into().unwrap());
        let parrot = destination.contains("PARROT");
        if parrot && (crc(&datagram[4..34]) != 0 || crc(&datagram[34..]) != 0) {
            // The real one sends a text message about it.
            return;
        }
        if parrot || destination.starts_with("M17-") {
            datagram[4..10].fill(0xFF);
            let lsf = Lsf::from_lsd(datagram[4..32].try_into().unwrap());
            datagram[4..34].copy_from_slice(&lsf.0);
        }
        if parrot {
            // One at a time.
            let packet = &mut self.stations[i].packet;
            packet.get_or_insert((now + PACKET_DELAY, datagram));
            return;
        }
        let (from, module) = (self.stations[i].from, self.stations[i].module);
        let others = self.stations.iter().filter(|s| s.module == module);
        let others: Vec<_> = others.map(|s| s.from).filter(|to| *to != from).collect();
        others.into_iter().for_each(|to| self.send(to, &datagram));
    }

    fn record(&mut self, now: Instant, i: usize, frame: StreamPacket) {
        let station = &mut self.stations[i];
        if station.parrot.is_none() && frame.is_last() {
            return;
        }
        let parrot = station.parrot.get_or_insert(Parrot {
            frames: VecDeque::new(),
            last_heard: now,
            playing: None,
        });
        if parrot.playing.is_some() {
            return;
        }
        parrot.last_heard = now;
        if parrot.frames.len() < MAX_PARROT_FRAMES {
            parrot.frames.push_back(frame);
        }
        if frame.is_last() {
            parrot.playing = Some((now + FRAME_PERIOD, 0));
        }
    }

    fn play(&mut self, now: Instant, i: usize) {
        let station = &mut self.stations[i];
        let Some(parrot) = &mut station.parrot else {
            return;
        };
        if parrot.playing.is_none() && now >= parrot.last_heard + STREAM_TIMEOUT {
            parrot.playing = Some((now + FRAME_PERIOD, 0));
        }
        let mut due = Vec::new();
        while let Some((at, number)) = parrot.playing
            && now >= at
            && let Some(mut frame) = parrot.frames.pop_front()
        {
            // A new stream ID, to everyone, with empty metadata.
            frame.stream_id = self.next_stream_id;
            let mut lsd: [u8; 28] = frame.lsf.0[..28].try_into().unwrap();
            lsd[..6].fill(0xFF);
            lsd[14..].fill(0);
            frame.lsf = m17_sys::Lsf::from_lsd(&lsd);
            let last = parrot.frames.is_empty();
            frame.frame_number = number | if last { LAST_FRAME } else { 0 };
            parrot.playing = Some((at + FRAME_PERIOD, number.wrapping_add(1)));
            due.push(frame.to_bytes());
        }
        if parrot.playing.is_some() && parrot.frames.is_empty() {
            station.parrot = None;
            self.next_stream_id = self.next_stream_id.wrapping_add(1);
        }
        let to = station.from;
        due.iter().for_each(|bytes| self.send(to, bytes));
    }

    fn send(&mut self, to: SocketAddr, datagram: &[u8]) {
        self.out.push_back((to, datagram.to_vec()));
    }
}
