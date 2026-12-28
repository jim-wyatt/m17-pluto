//! Radio to reflector: which transmissions go out, and as what frames.

use crate::air::SILENCE;
use m17_net::packet::{LAST_FRAME, PacketDatagram, StreamPacket, is_signature};
use m17_phy::rx::Event;
use m17_sys::{Lsf, TYPE_DATA, TYPE_ENCRYPTION, TYPE_META, TYPE_STREAM, TYPE_VOICE};

/// 180 s. A transmitter stuck on must not hold the reflector for ever.
pub const MAX_FRAMES: u32 = 180 * 25;

/// Frames that may be missing in a row. The receiver gives up before that.
const MAX_GAP: usize = 6;

/// Why a transmission is not relayed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Refusal {
    Callsign,
    Encrypted,
    /// Sent by another hotspot or a repeater. Passing it on would bring back what came
    /// from a reflector, and two hotspots on one channel would do so for ever.
    Gateway,
    /// For another channel access number than the one in the configuration.
    Can,
    /// A stream of the kind that is reserved.
    Unknown,
    /// A packet without contents, or with a type that is none.
    NoType,
    TooLong,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Action {
    /// A transmission starts. `Err` says why it stays off the reflector.
    Start(Lsf, Result<(), Refusal>),
    /// The same transmission has other metadata now.
    Meta(Lsf),
    Send(StreamPacket),
    /// A packet: its type and contents. `Err` says why it stays off the reflector.
    Packet(Vec<u8>, Result<PacketDatagram, Refusal>),
    /// The end of a packet that could not be put together. Nobody got anything.
    Damaged,
    /// Relaying stopped in the middle of a transmission.
    Cut(Refusal),
    End(Totals),
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Totals {
    pub frames: u32,
    /// Frames of these without a sync word, which are not relayed.
    pub lost: u32,
    /// No end marker was received.
    pub timed_out: bool,
}

pub struct Relay {
    allowed: Vec<String>,
    can: Option<u8>,
    /// Where streams go instead of where they were sent to.
    destination: Option<[u8; 6]>,
    /// Of the current transmission, once known.
    lsf: Option<Lsf>,
    relaying: bool,
    stream_id: u16,
    /// Frames went out under this ID, but not yet the last one.
    open: bool,
    /// The latest frame with data in it, which waits for the next one: nothing can be
    /// made up in place of data, so if there is no next one, this becomes the last.
    held: Option<StreamPacket>,
    /// Number of the next frame, once one has been received.
    number: Option<u16>,
    totals: Totals,
    /// A whole packet came since the link setup.
    packet: bool,
}

impl Relay {
    /// `first_id` should differ from run to run.
    pub fn new(allowed: &[String], first_id: u16) -> Self {
        Relay {
            allowed: allowed.iter().map(|c| base(c).to_uppercase()).collect(),
            can: None,
            destination: None,
            lsf: None,
            relaying: false,
            stream_id: first_id,
            open: false,
            held: None,
            number: None,
            totals: Totals::default(),
            packet: false,
        }
    }

    /// Relays only what has this channel access number. Everything if `None`.
    pub fn only_can(self, can: Option<u8>) -> Self {
        Relay { can, ..self }
    }

    /// Streams go to this address, but for those that ask for an answer of their own:
    /// see `addressed`.
    pub fn to(self, destination: Option<[u8; 6]>) -> Self {
        Relay {
            destination,
            ..self
        }
    }

    pub fn process(&mut self, event: &Event, out: &mut Vec<Action>) {
        match event {
            Event::Lsf(lsf) => self.lsf(*lsf, out),
            Event::Frame { frame, synced, .. } => {
                // The receiver delivers one frame every 40 ms, so counting is
                // more reliable than the number in a damaged frame.
                let number = match self.number {
                    Some(n) => n,
                    // Right after an LSF, whatever a damaged frame says.
                    None if self.lsf.is_some() => 0,
                    None => frame.frame_number & !LAST_FRAME,
                };
                self.number = Some((number + 1) & !LAST_FRAME);
                self.totals.frames += 1;
                if !synced {
                    // Nothing was received, and a relay must not pass off
                    // anything else as a received frame. Listeners see a gap.
                    self.totals.lost += 1;
                    return;
                }
                let Some(lsf) = self.lsf.filter(|_| self.relaying) else {
                    return;
                };
                let cut = self.totals.frames >= MAX_FRAMES;
                // The frames that carry a signature have numbers of their own,
                // and are useless without them.
                let number = if is_signature(&lsf, frame.frame_number) {
                    frame.frame_number & !LAST_FRAME
                } else {
                    number
                };
                let last = cut || frame.frame_number == number | LAST_FRAME;
                let packet = StreamPacket {
                    stream_id: self.stream_id,
                    lsf: self.addressed(lsf),
                    frame_number: number | if last { LAST_FRAME } else { 0 },
                    payload: frame.payload,
                };
                out.extend(self.held.take().map(Action::Send));
                if lsf.type_field() & TYPE_DATA == 0 || last {
                    out.push(Action::Send(packet));
                } else {
                    self.held = Some(packet);
                }
                self.open = !last;
                // The reflector has closed this stream ID.
                self.relaying = !last;
                if cut {
                    out.push(Action::Cut(Refusal::TooLong));
                }
            }
            Event::PacketFrame { synced, .. } => {
                self.totals.frames += 1;
                self.totals.lost += u32::from(!synced);
            }
            // Without a link setup it is our own, or nobody's.
            Event::Packet(packet) => {
                if let Some(lsf) = self.lsf.filter(is_packet) {
                    let datagram = self.verdict(&lsf).and_then(|()| {
                        PacketDatagram::new(lsf, packet.clone()).ok_or(Refusal::NoType)
                    });
                    out.push(Action::Packet(packet.clone(), datagram));
                    self.packet = true;
                }
            }
            Event::End { timed_out } => {
                self.close(out);
                let plain = |l: &Lsf| is_packet(l) && l.type_field() & TYPE_ENCRYPTION == 0;
                if self.lsf.as_ref().is_some_and(plain) && !self.packet {
                    out.push(Action::Damaged);
                }
                self.packet = false;
                if self.totals.frames > 0 || self.lsf.is_some() {
                    out.push(Action::End(Totals {
                        timed_out: *timed_out,
                        ..self.totals
                    }));
                }
                self.lsf = None;
                self.relaying = false;
                self.number = None;
                self.totals = Totals::default();
            }
        }
    }

    fn lsf(&mut self, lsf: Lsf, out: &mut Vec<Action>) {
        // Within a transmission only the metadata may change, and what kind it is.
        let same = self.lsf.is_some_and(|old| {
            let both = old.type_field() | lsf.type_field();
            let may_change = if both & TYPE_ENCRYPTION == 0 {
                TYPE_META
            } else {
                0
            };
            let changed = old.type_field() ^ lsf.type_field();
            old.0[..12] == lsf.0[..12] && changed & !may_change == 0
        });
        if same {
            if self.relaying && lsf.from_gateway() {
                self.close(out);
                self.relaying = false;
                out.push(Action::Cut(Refusal::Gateway));
            }
            self.lsf = Some(lsf);
            out.push(Action::Meta(lsf));
            return;
        }
        self.close(out);
        let verdict = self.verdict(&lsf);
        self.relaying = verdict.is_ok() && !is_packet(&lsf) && self.totals.frames < MAX_FRAMES;
        self.lsf = Some(lsf);
        // Reflectors refuse 0.
        self.stream_id = self.stream_id.wrapping_add(1).max(1);
        out.push(Action::Start(lsf, verdict));
    }

    /// The last frame was not received. Without one the reflector would refuse
    /// everybody for 1.6 s, us included, so carry the flag in one more.
    fn close(&mut self, out: &mut Vec<Action>) {
        let open = std::mem::take(&mut self.open);
        if let Some(mut packet) = self.held.take() {
            packet.frame_number |= LAST_FRAME;
            out.push(Action::Send(packet));
        } else if open && let (Some(lsf), Some(number)) = (self.lsf, self.number) {
            out.push(Action::Send(StreamPacket {
                stream_id: self.stream_id,
                lsf: self.addressed(lsf),
                frame_number: number | LAST_FRAME,
                payload: SILENCE,
            }));
        }
    }

    fn verdict(&self, lsf: &Lsf) -> Result<(), Refusal> {
        let kind = lsf.type_field();
        // The spec does not allow the reserved bits 12-15 to be a reason to discard it.
        if !is_packet(lsf) && kind & (TYPE_VOICE | TYPE_DATA) == 0 {
            Err(Refusal::Unknown)
        } else if kind & TYPE_ENCRYPTION != 0 {
            Err(Refusal::Encrypted)
        } else if lsf.from_gateway() {
            Err(Refusal::Gateway)
        } else if self.can.is_some_and(|can| can != lsf.can()) {
            Err(Refusal::Can)
        } else if !self.allowed.iter().any(|c| c == base(&lsf.src())) {
            Err(Refusal::Callsign)
        } else {
            Ok(())
        }
    }

    /// Reflectors before mrefd 1.0 want their own name there. Their parrot and our own
    /// echo go by name.
    fn addressed(&self, lsf: Lsf) -> Lsf {
        match self.destination {
            Some(to) if !["ECHO", "PARROT", "#PARROT"].contains(&lsf.dst().as_str()) => {
                lsf.with_dst(&to)
            }
            _ => lsf,
        }
    }
}

pub fn is_packet(lsf: &Lsf) -> bool {
    lsf.type_field() & TYPE_STREAM == 0
}

/// Holds a transmission to be echoed.
#[derive(Default)]
pub struct Recorder {
    lsf: Option<Lsf>,
    first: u16,
    payloads: Vec<Option<[u8; 16]>>,
}

impl Recorder {
    /// Only takes what `Relay` sends.
    pub fn push(&mut self, packet: &StreamPacket) {
        // It is no voice, and its number is far from the one before.
        if is_signature(&packet.lsf, packet.frame_number) {
            return;
        }
        let number = packet.frame_number & !LAST_FRAME;
        if self.lsf.is_none() {
            *self = Recorder {
                lsf: Some(packet.lsf),
                first: number,
                payloads: Vec::new(),
            };
        }
        let index = usize::from(number.wrapping_sub(self.first) & !LAST_FRAME);
        // The gap goes on the air as silence, so do not believe a long one.
        if (self.payloads.len()..=self.payloads.len() + MAX_GAP).contains(&index) {
            self.payloads.resize(index, None);
            self.payloads.push(Some(packet.payload));
        }
    }

    pub fn take(&mut self) -> Option<(Lsf, Vec<Option<[u8; 16]>>)> {
        let recorded = std::mem::take(self);
        Some((recorded.lsf?, recorded.payloads))
    }
}

/// A callsign without a suffix such as " H", "-7" or "/P", or a country prefix
/// such as "EA8/".
fn base(callsign: &str) -> &str {
    let mut parts = callsign.split([' ', '-', '/', '.']);
    let first = parts.next().unwrap_or("");
    match parts.next() {
        Some(second) if callsign[first.len()..].starts_with('/') && !is_whole(first) => second,
        _ => first,
    }
}

/// Whether letters follow the digits, as in "W1AW" but not in "EA8" or "F".
fn is_whole(callsign: &str) -> bool {
    let after_prefix = callsign
        .trim_start_matches(|c: char| c.is_ascii_digit())
        .trim_start_matches(|c: char| c.is_ascii_uppercase());
    after_prefix.ends_with(|c: char| c.is_ascii_uppercase())
}
