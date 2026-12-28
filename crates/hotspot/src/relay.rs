//! Radio to reflector: which transmissions go out, and as what frames.

use m17_net::packet::{LAST_FRAME, StreamPacket};
use m17_phy::rx::Event;
use m17_sys::Lsf;

/// 180 s. A transmitter stuck on must not hold the reflector for ever.
pub const MAX_FRAMES: u32 = 180 * 25;

/// Why a transmission is not relayed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Refusal {
    Callsign,
    Encrypted,
    /// Data without voice.
    NotVoice,
    TooLong,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Action {
    /// A transmission starts. `Err` says why it stays off the reflector.
    Start(Lsf, Result<(), Refusal>),
    Send(StreamPacket),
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
    /// Of the current transmission, once known.
    lsf: Option<Lsf>,
    relaying: bool,
    stream_id: u16,
    /// Number of the next frame, once one has been received.
    number: Option<u16>,
    totals: Totals,
}

impl Relay {
    /// `first_id` should differ from run to run.
    pub fn new(allowed: &[String], first_id: u16) -> Self {
        Relay {
            allowed: allowed.iter().map(|c| base(c).to_uppercase()).collect(),
            lsf: None,
            relaying: false,
            stream_id: first_id,
            number: None,
            totals: Totals::default(),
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
                let last = cut || frame.frame_number == number | LAST_FRAME;
                out.push(Action::Send(StreamPacket {
                    stream_id: self.stream_id,
                    lsf,
                    frame_number: number | if last { LAST_FRAME } else { 0 },
                    payload: frame.payload,
                }));
                if cut {
                    self.relaying = false;
                    out.push(Action::Cut(Refusal::TooLong));
                }
            }
            Event::End { timed_out } => {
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
        // Within a transmission only the metadata may change.
        let same = self.lsf.is_some_and(|old| old.0[..14] == lsf.0[..14]);
        self.lsf = Some(lsf);
        if same {
            return;
        }
        let verdict = self.verdict(&lsf);
        self.relaying = verdict.is_ok() && self.totals.frames < MAX_FRAMES;
        self.stream_id = self.stream_id.wrapping_add(1);
        out.push(Action::Start(lsf, verdict));
    }

    fn verdict(&self, lsf: &Lsf) -> Result<(), Refusal> {
        let kind = lsf.type_field();
        // Bit 0 stream, bits 1-2 data type, bits 3-4 encryption. The spec does
        // not allow the reserved bits 12-15 to be a reason to discard it.
        if kind & 0b101 != 0b101 {
            Err(Refusal::NotVoice)
        } else if kind & 0b11000 != 0 {
            Err(Refusal::Encrypted)
        } else if !self.allowed.iter().any(|c| c == base(&lsf.src())) {
            Err(Refusal::Callsign)
        } else {
            Ok(())
        }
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
