//! The client's side of a reflector link, without I/O.
//!
//! Feed it datagrams with `receive` and the time with `poll`, then send what
//! `transmit` returns and act on what `event` returns.

use crate::packet::{self, FromReflector, LAST_FRAME, PacketDatagram, StreamPacket};
use m17_sys::Lsf;
use std::{
    collections::VecDeque,
    time::{Duration, Instant},
};

/// Wait before the second CONN. It doubles up to `MAX_RETRY`.
pub const FIRST_RETRY: Duration = Duration::from_secs(5);
pub const MAX_RETRY: Duration = Duration::from_secs(60);
/// Reflectors send a PING about every 3 s, and drop a silent client after 30 s.
pub const LINK_TIMEOUT: Duration = Duration::from_secs(30);
/// Same as mrefd's.
pub const STREAM_TIMEOUT: Duration = Duration::from_millis(1600);
/// After this much silence another stream may take over: the reflector allows
/// one at a time, so we missed the end of the old one.
pub const TAKEOVER: Duration = Duration::from_millis(240);
/// Say so when this many CONNs in a row got no answer.
pub const UNANSWERED: u32 = 2;
/// After the first refusal, which may be a misunderstanding.
const NACK_RETRY: Duration = Duration::from_secs(1);
/// Wait after a refusal that counts. A reflector that still has an old link of
/// ours forgets it within `LINK_TIMEOUT`, so the first wait is longer than that.
/// The refusals that <https://github.com/M17-Project/M17_inet> lists (no such
/// module, a blocked callsign) stand until somebody changes a setting, so the
/// wait doubles, up to `MAX_REFUSED`.
pub const FIRST_REFUSED: Duration = Duration::from_secs(60);
/// One small datagram an hour, and a line or two in the reflector's log, bother
/// nobody.
pub const MAX_REFUSED: Duration = Duration::from_secs(3600);
/// How far a frame number may run ahead of, or lag behind, the newest one.
const MAX_AHEAD: u16 = 250;
const MAX_LATE: u16 = 32;
/// Datagrams and events the caller has not collected. Beyond this the oldest
/// go, so a stuck caller cannot use up the memory.
const MAX_QUEUE: usize = 256;

#[derive(Debug, Clone)]
pub struct Config {
    pub callsign: String,
    /// 'A' to 'Z'.
    pub module: char,
    /// Ask for a link that cannot send.
    pub listen_only: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConfigError {
    Callsign,
    /// Good enough for a normal link, but not to listen only.
    ListenCallsign,
    Module,
}

impl std::fmt::Display for ConfigError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            ConfigError::Callsign => "callsign cannot be encoded",
            ConfigError::ListenCallsign => {
                "a listen-only link needs a plain callsign: 3 to 9 letters and digits, \
                 without spaces or a suffix. Reflectors ignore others"
            }
            ConfigError::Module => "module must be a letter from A to Z",
        })
    }
}

impl std::error::Error for ConfigError {}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Event {
    Linked,
    /// Nothing came back for a while. The client keeps trying, and says this
    /// once until it has been linked again. Reflectors do not answer when they
    /// dislike a callsign, so that looks the same as no reflector at all.
    Unanswered,
    /// The link went down. The client keeps trying to restore it.
    Lost(Lost),
    /// The reflector refuses us. Comes again each time it does, and the client
    /// asks again after `wait`.
    Rejected {
        wait: Duration,
    },
    /// A frame of the stream being received. Duplicates are removed, but frames
    /// can be missing or out of order.
    Frame(StreamPacket),
    /// The stream ended. `timed_out` means its last frame never came.
    End {
        stream_id: u16,
        timed_out: bool,
    },
    /// A packet. It has nothing to do with the stream being received, if any.
    Packet(PacketDatagram),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Lost {
    /// Nothing heard for `LINK_TIMEOUT`.
    Timeout,
    /// The reflector sent DISC.
    Dropped,
}

/// Why a frame or a packet was not sent.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SendError {
    /// Or the network would not take it.
    NotLinked,
    ListenOnly,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum State {
    /// Waiting for an answer to CONN, or for the time to send one.
    Linking {
        next_conn: Instant,
        gap: Duration,
        /// Once refused: how long to wait after the next refusal.
        refused: Option<Duration>,
    },
    Linked {
        last_heard: Instant,
    },
    Closed,
}

#[derive(Debug, Clone, Copy)]
struct Incoming {
    stream_id: u16,
    last_heard: Instant,
    /// Highest frame number so far, and which of the ones before it came in:
    /// bit n is frame `newest - n`.
    newest: u16,
    seen: u32,
}

/// Counts of what was dropped, for the log.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Dropped {
    /// Malformed, damaged or unexpected datagrams.
    pub invalid: u64,
    /// Frames that were duplicates, too late, or of a second stream.
    pub frames: u64,
    /// Datagrams or events the caller did not collect in time.
    pub overflow: u64,
}

/// Whether mrefd takes this callsign for a listen-only link. It silently ignores
/// the others.
pub fn may_listen(address: &[u8; 6]) -> bool {
    let callsign = m17_sys::callsign(address);
    let rest = callsign.strip_prefix(|c: char| c.is_ascii_digit());
    let rest = rest.unwrap_or(&callsign);
    rest.starts_with(|c: char| c.is_ascii_uppercase())
        && (3..=9).contains(&rest.len())
        && rest
            .chars()
            .all(|c| c.is_ascii_uppercase() || c.is_ascii_digit())
}

pub struct Client {
    address: [u8; 6],
    module: u8,
    listen_only: bool,
    state: State,
    attempts: u32,
    incoming: Option<Incoming>,
    /// The last stream that ended, so its stragglers do not start it again.
    ended: Option<(u16, Instant)>,
    out: VecDeque<Vec<u8>>,
    events: VecDeque<Event>,
    dropped: Dropped,
}

impl Client {
    pub fn new(config: &Config, now: Instant) -> Result<Self, ConfigError> {
        if !config.module.is_ascii_uppercase() {
            return Err(ConfigError::Module);
        }
        let address = m17_sys::address(&config.callsign).map_err(|_| ConfigError::Callsign)?;
        if config.listen_only && !may_listen(&address) {
            return Err(ConfigError::ListenCallsign);
        }
        Ok(Client {
            address,
            module: config.module as u8,
            listen_only: config.listen_only,
            state: State::Linking {
                next_conn: now,
                gap: FIRST_RETRY,
                refused: None,
            },
            attempts: 0,
            incoming: None,
            ended: None,
            out: VecDeque::new(),
            events: VecDeque::new(),
            dropped: Dropped::default(),
        })
    }

    pub fn is_linked(&self) -> bool {
        matches!(self.state, State::Linked { .. })
    }

    /// CONNs sent since the reflector last answered.
    pub fn attempts(&self) -> u32 {
        self.attempts
    }

    pub fn dropped(&self) -> Dropped {
        self.dropped
    }

    pub fn transmit(&mut self) -> Option<Vec<u8>> {
        self.out.pop_front()
    }

    pub fn event(&mut self) -> Option<Event> {
        self.events.pop_front()
    }

    /// When `poll` next has something to do, if nothing arrives before.
    pub fn next_timeout(&self) -> Option<Instant> {
        let link = match self.state {
            State::Linking { next_conn, .. } => Some(next_conn),
            State::Linked { last_heard } => Some(last_heard + LINK_TIMEOUT),
            State::Closed => None,
        };
        let stream = self.incoming.map(|s| s.last_heard + STREAM_TIMEOUT);
        [link, stream].into_iter().flatten().min()
    }

    pub fn poll(&mut self, now: Instant) {
        if self
            .incoming
            .is_some_and(|s| now >= s.last_heard + STREAM_TIMEOUT)
        {
            self.end_stream(now, true);
        }
        match self.state {
            State::Linking {
                next_conn,
                gap,
                refused,
            } if now >= next_conn => {
                if self.attempts == UNANSWERED {
                    self.push(Event::Unanswered);
                }
                self.send(&packet::conn(&self.address, self.module, self.listen_only));
                self.attempts = self.attempts.saturating_add(1);
                self.state = State::Linking {
                    next_conn: now + gap,
                    gap: (gap * 2).min(MAX_RETRY),
                    refused,
                };
            }
            State::Linked { last_heard } if now >= last_heard + LINK_TIMEOUT => {
                self.lose(now, Lost::Timeout, now);
            }
            _ => {}
        }
    }

    pub fn receive(&mut self, now: Instant, datagram: &[u8]) {
        // Timers first: what arrives after a timeout belongs to what follows it.
        self.poll(now);
        if self.state == State::Closed {
            return;
        }
        let Some(message) = FromReflector::parse(datagram) else {
            self.dropped.invalid += 1;
            return;
        };
        let ping = message == FromReflector::Ping;
        match (message, self.state) {
            // A reflector only sends PINGs to clients it has linked, so one of
            // them stands in for an ACKN that got lost.
            (FromReflector::Ackn | FromReflector::Ping, State::Linking { .. })
                if self.attempts > 0 =>
            {
                self.state = State::Linked { last_heard: now };
                self.attempts = 0;
                self.push(Event::Linked);
            }
            (FromReflector::Nack, State::Linking { refused, .. }) if self.attempts > 0 => {
                let (wait, next) = match refused {
                    // mrefd also refuses a client it has linked already, which
                    // happens when its ACKN got lost. Leave and ask again, once.
                    None => {
                        self.send(&packet::disc(&self.address));
                        (NACK_RETRY, FIRST_REFUSED)
                    }
                    Some(wait) => {
                        self.push(Event::Rejected { wait });
                        (wait, (wait * 2).min(MAX_REFUSED))
                    }
                };
                self.attempts = 0;
                self.state = State::Linking {
                    next_conn: now + wait,
                    gap: FIRST_RETRY,
                    refused: Some(next),
                };
            }
            (FromReflector::Disc, State::Linked { .. }) => {
                self.lose(now, Lost::Dropped, now + FIRST_RETRY);
            }
            (FromReflector::Stream(frame), State::Linked { .. }) => {
                self.state = State::Linked { last_heard: now };
                self.stream(now, frame);
            }
            (FromReflector::Packet(packet), State::Linked { .. }) => {
                self.state = State::Linked { last_heard: now };
                self.push(Event::Packet(packet));
            }
            (FromReflector::Ackn | FromReflector::Ping, State::Linked { .. }) => {
                self.state = State::Linked { last_heard: now };
            }
            // Late answers to something already settled.
            (FromReflector::DiscAck | FromReflector::Nack | FromReflector::Disc, _) => {}
            _ => self.dropped.invalid += 1,
        }
        if ping && self.is_linked() {
            self.send(&packet::pong(&self.address));
        }
    }

    /// Send a frame of our own. The caller picks a new `stream_id` for each
    /// transmission and paces the frames.
    pub fn send_frame(
        &mut self,
        stream_id: u16,
        lsf: &Lsf,
        frame_number: u16,
        payload: &[u8; 16],
    ) -> Result<(), SendError> {
        self.may_send()?;
        let packet = StreamPacket {
            stream_id,
            lsf: *lsf,
            frame_number,
            payload: *payload,
        };
        self.send(&packet.to_bytes());
        Ok(())
    }

    pub fn send_packet(&mut self, packet: &PacketDatagram) -> Result<(), SendError> {
        self.may_send()?;
        self.send(&packet.to_bytes());
        Ok(())
    }

    fn may_send(&self) -> Result<(), SendError> {
        if self.listen_only {
            Err(SendError::ListenOnly)
        } else if !self.is_linked() {
            Err(SendError::NotLinked)
        } else {
            Ok(())
        }
    }

    /// Unlink. Send what `transmit` returns after this before going away.
    pub fn close(&mut self, now: Instant) {
        if self.incoming.is_some() {
            self.end_stream(now, true);
        }
        if self.is_linked() || self.attempts > 0 {
            self.send(&packet::disc(&self.address));
        }
        self.state = State::Closed;
    }

    fn lose(&mut self, now: Instant, why: Lost, next_conn: Instant) {
        if self.incoming.is_some() {
            self.end_stream(now, true);
        }
        self.state = State::Linking {
            next_conn,
            gap: FIRST_RETRY,
            refused: None,
        };
        self.push(Event::Lost(why));
    }

    fn stream(&mut self, now: Instant, frame: StreamPacket) {
        let id = frame.stream_id;
        if self
            .incoming
            .is_some_and(|s| s.stream_id != id && now >= s.last_heard + TAKEOVER)
        {
            self.end_stream(now, true);
        }
        let number = frame.frame_number & !LAST_FRAME;
        match &mut self.incoming {
            Some(s) if s.stream_id != id => {
                self.dropped.frames += 1;
                return;
            }
            Some(s) => {
                // Frame numbers are 15 bits and wrap.
                let ahead = number.wrapping_sub(s.newest) & !LAST_FRAME;
                let late = s.newest.wrapping_sub(number) & !LAST_FRAME;
                if (1..=MAX_AHEAD).contains(&ahead) {
                    s.seen = s.seen.checked_shl(ahead.into()).unwrap_or(0) | 1;
                    s.newest = number;
                } else if packet::is_signature(&frame.lsf, frame.frame_number) {
                    // Not voice, and numbered far ahead of it. There are only a
                    // few, so they do not keep the stream open.
                    if frame.is_last() {
                        self.end_stream(now, false);
                    }
                    return;
                } else if frame.frame_number == LAST_FRAME {
                    // Some hotspots end with a filler numbered 0, whatever came
                    // before. It ends the stream, but is no frame of it.
                    self.end_stream(now, false);
                    return;
                } else if late < MAX_LATE && s.seen & (1 << late) == 0 {
                    s.seen |= 1 << late;
                } else {
                    self.dropped.frames += 1;
                    return;
                }
                s.last_heard = now;
            }
            None => {
                if self
                    .ended
                    .is_some_and(|(old, at)| old == id && now < at + STREAM_TIMEOUT)
                {
                    self.dropped.frames += 1;
                    return;
                }
                if packet::is_signature(&frame.lsf, frame.frame_number) {
                    // We missed the voice.
                    return;
                }
                self.incoming = Some(Incoming {
                    stream_id: id,
                    last_heard: now,
                    newest: number,
                    seen: 1,
                });
            }
        }
        self.push(Event::Frame(frame));
        if frame.is_last() {
            self.end_stream(now, false);
        }
    }

    fn end_stream(&mut self, now: Instant, timed_out: bool) {
        if let Some(s) = self.incoming.take() {
            self.ended = Some((s.stream_id, now));
            self.push(Event::End {
                stream_id: s.stream_id,
                timed_out,
            });
        }
    }

    fn send(&mut self, datagram: &[u8]) {
        if self.out.len() == MAX_QUEUE {
            self.out.pop_front();
            self.dropped.overflow += 1;
        }
        self.out.push_back(datagram.to_vec());
    }

    fn push(&mut self, event: Event) {
        if self.events.len() == MAX_QUEUE {
            self.events.pop_front();
            self.dropped.overflow += 1;
        }
        self.events.push_back(event);
    }
}
