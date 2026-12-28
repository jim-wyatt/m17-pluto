//! What goes on the air and when. No I/O: it turns reflector streams and echoes
//! into orders for the transmitter.
//!
//! The channel is simplex. Nothing starts while somebody is heard, shortly
//! after that, or while the previous transmission is still going out.

use crate::playout::{FRAME_PERIOD, Step};
use m17_net::packet::LAST_FRAME;
use m17_phy::rx::Event;
use m17_sys::{
    Error, Frame, Lsf, TYPE_DATA, TYPE_ENCRYPTION, TYPE_META_CALLSIGNS, TYPE_VOICE_STREAM,
};
use std::time::{Duration, Instant};

/// Codec2 3200 silence, twice. An encoder fed with zeros settles on it: `c2enc
/// 3200` of <https://github.com/drowe67/codec2> at commit e39d3f9 repeats it from
/// the third 20 ms on. mrefd has the same bytes, `quiet` in `packet.cpp` of
/// <https://github.com/n7tae/mrefd>.
pub const SILENCE: [u8; 16] = [
    0x01, 0x00, 0x09, 0x43, 0x9C, 0xE4, 0x21, 0x08, 0x01, 0x00, 0x09, 0x43, 0x9C, 0xE4, 0x21, 0x08,
];
/// Frames in a transmission, preamble and end marker included. Just under 180 s.
pub const MAX_FRAMES: u32 = 180 * 25 - 1;
/// Between hearing somebody, or transmitting, and transmitting again.
pub const TURNAROUND: Duration = Duration::from_millis(200);
/// Time for the user's radio to return to receive before an echo.
pub const ECHO_DELAY: Duration = Duration::from_millis(500);
/// The receiver still delivers our own signal for a moment after it ended.
const DEAF_AFTER: Duration = Duration::from_millis(100);
/// The receiver reports something every 40 ms while it hears somebody. If it
/// stops without an end, it has failed.
const STALE: Duration = Duration::from_secs(1);
/// How often one stream may go on after an interruption. A computer that needs
/// more is too slow, and would send little but starts and ends.
const MAX_INTERRUPTIONS: u32 = 3;

/// Missing frames in a row before the transmission ends. A stream that hardly
/// arrives would keep the transmitter on for nothing but silence.
const MAX_SILENCE: u32 = 25;
/// Pause after a transmission that was cut off at the time limit.
const REST: Duration = Duration::from_secs(10);

#[derive(Debug, Clone, PartialEq)]
pub enum Order {
    /// Start transmitting.
    Key,
    Symbols(Frame),
    /// Stop after what has been sent so far.
    Unkey,
    /// Something for the log.
    Note(String),
    /// See whether transmitting is possible again. Only `run` asks for that.
    Check,
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum Origin {
    Net,
    Echo,
}

struct Sending {
    origin: Origin,
    lsf: Lsf,
    frames: u32,
    /// Of the next stream frame, without the end flag.
    number: u16,
    lich: u8,
    substituted: u32,
    /// Missing frames in a row.
    silence: u32,
}

/// The reflector stream that is playing.
struct Net {
    /// As it goes on the air. `None` if it does not.
    lsf: Option<Lsf>,
    /// Sent before an interruption. The time limit covers all of it.
    frames: u32,
    interruptions: u32,
}

struct Echo {
    lsf: Lsf,
    payloads: Vec<Option<[u8; 16]>>,
    next: usize,
    due: Instant,
}

pub struct Air {
    callsign: [u8; 6],
    reflector: Option<[u8; 6]>,
    can: u16,
    /// When somebody was last heard, if they have not finished.
    heard: Option<Instant>,
    clear_at: Option<Instant>,
    deaf_until: Option<Instant>,
    /// From `Key` until `finished`.
    on_air: bool,
    /// The transmitter would refuse to start.
    refused: bool,
    /// The transmission was cut off at the time limit.
    cut: bool,
    /// What was sent last, to know it when we hear it.
    sent: Option<Lsf>,
    sending: Option<Sending>,
    net: Option<Net>,
    echo: Option<Echo>,
}

impl Air {
    /// `reflector` is the name to show with its traffic.
    pub fn new(callsign: &str, reflector: Option<&str>, can: u8) -> Result<Self, Error> {
        Ok(Air {
            callsign: m17_sys::address(callsign)?,
            reflector: reflector.map(m17_sys::address).transpose()?,
            can: u16::from(can & 0xF),
            heard: None,
            clear_at: None,
            deaf_until: None,
            on_air: false,
            refused: false,
            cut: false,
            sent: None,
            sending: None,
            net: None,
            echo: None,
        })
    }

    /// Whether to ignore the receiver, which hears our own signal.
    pub fn deaf(&self, now: Instant) -> bool {
        self.on_air || self.deaf_until.is_some_and(|t| now < t)
    }

    /// Nothing on the air, and nothing waiting for it.
    pub fn idle(&self) -> bool {
        !self.on_air && self.echo.is_none()
    }

    /// Whether the transmitter refuses to start. What was to be sent meanwhile is
    /// not kept, but for the rest of a stream that still goes on afterwards.
    pub fn set_refused(&mut self, refused: bool) {
        self.refused = refused;
        if refused {
            self.echo = None;
        }
    }

    /// Whether a reflector stream that starts now would have to wait.
    pub fn busy(&self, now: Instant) -> bool {
        self.echo.is_some() || !self.clear(now)
    }

    /// Whether this is our own last transmission. The receiver may deliver the
    /// end of it late, and it must not go to the reflector as the user's.
    pub fn is_own(&self, lsf: &Lsf) -> bool {
        self.sent.as_ref() == Some(lsf)
    }

    /// Something from the radio.
    pub fn heard(&mut self, now: Instant, event: &Event) {
        match event {
            Event::Lsf(_) | Event::Frame { .. } | Event::PacketFrame { .. } | Event::Packet(_) => {
                self.heard = Some(now)
            }
            Event::End { .. } => {
                self.heard = None;
                // Not sooner than after our own transmission.
                self.clear_at = self.clear_at.max(Some(now + TURNAROUND));
            }
        }
    }

    /// The transmitter has stopped, as ordered or because it failed.
    pub fn finished(&mut self, now: Instant) {
        self.on_air = false;
        let pause = if std::mem::take(&mut self.cut) {
            REST
        } else {
            TURNAROUND
        };
        self.clear_at = Some(now + pause);
        self.deaf_until = Some(now + DEAF_AFTER);
        if let Some(sending) = self.sending.take() {
            self.give_up(sending.origin);
        }
    }

    /// The transmitter has stopped because we did not keep up. Unlike after a
    /// fault, the rest of a reflector stream may still go out.
    pub fn interrupted(&mut self, now: Instant) {
        if let Some(sending) = self.sending.take_if(|s| s.origin == Origin::Net) {
            self.pause(sending.frames);
        }
        self.finished(now);
    }

    /// The reflector stream may go on later, in another transmission.
    fn pause(&mut self, frames: u32) {
        if let Some(net) = &mut self.net {
            net.frames = frames;
            net.interruptions += 1;
            if net.interruptions > MAX_INTERRUPTIONS {
                net.lsf = None;
            }
        }
    }

    /// Reflector traffic, at the time it is to play.
    pub fn step(&mut self, now: Instant, step: &Step, out: &mut Vec<Order>) {
        match step {
            Step::Start(lsf) => {
                let refusal = unfit(lsf);
                if let Some(why) = refusal {
                    out.push(Order::Note(format!("TX: {} stays off: {why}", lsf.src())));
                }
                let lsf = refusal
                    .is_none()
                    .then(|| self.on_air_lsf(&[0xFF; 6], lsf, self.reflector));
                self.net = Some(Net {
                    lsf,
                    frames: 0,
                    interruptions: 0,
                });
            }
            Step::Frame(packet) => {
                if self.sending.is_none()
                    && !self.refused
                    && let Some(packet) = packet
                    && let Some(Net {
                        lsf: Some(lsf),
                        frames,
                        ..
                    }) = self.net
                    && self.echo.is_none()
                    && self.clear(now)
                {
                    // Perhaps in the middle, if the channel was busy before.
                    self.begin(Origin::Net, lsf, packet.frame_number, frames, out);
                }
                if self.sending_from(Origin::Net) {
                    let last = packet.is_some_and(|p| p.is_last());
                    self.frame(packet.map(|p| p.payload), last, out);
                }
            }
            Step::End => {
                if self.sending_from(Origin::Net) {
                    // The end marker was lost. The frame before is gone, so
                    // carry the flag in one more.
                    self.frame(None, true, out);
                }
                self.net = None;
            }
        }
    }

    /// Send somebody's own transmission back to them. `None` for frames that
    /// were not received.
    pub fn echo(&mut self, now: Instant, heard: &Lsf, payloads: Vec<Option<[u8; 16]>>) {
        if self.refused || payloads.is_empty() || unfit(heard).is_some() {
            return;
        }
        let from = heard.0[6..12].try_into().unwrap();
        self.echo = Some(Echo {
            lsf: self.on_air_lsf(&from, heard, None),
            payloads,
            next: 0,
            due: now + ECHO_DELAY,
        });
    }

    /// Call it every few milliseconds.
    pub fn poll(&mut self, now: Instant, out: &mut Vec<Order>) {
        while let Some(echo) = &self.echo
            && echo.due <= now
        {
            if !self.sending_from(Origin::Echo) {
                if !self.clear(now) {
                    return;
                }
                let lsf = echo.lsf;
                self.begin(Origin::Echo, lsf, 0, 0, out);
                self.echo.as_mut().unwrap().due = now;
            }
            let echo = self.echo.as_mut().unwrap();
            let payload = echo.payloads[echo.next];
            echo.next += 1;
            echo.due += FRAME_PERIOD;
            let last = echo.next == echo.payloads.len();
            self.frame(payload, last, out);
            if last {
                self.echo = None;
            }
        }
    }

    fn clear(&self, now: Instant) -> bool {
        !self.on_air
            && self.heard.is_none_or(|t| now >= t + STALE)
            && self.clear_at.is_none_or(|t| now >= t)
    }

    fn sending_from(&self, origin: Origin) -> bool {
        self.sending.as_ref().is_some_and(|s| s.origin == origin)
    }

    /// The source of a transmission is the station that transmits, which is the
    /// hotspot. The originator goes into META. See "Address fields" and
    /// "Extended Callsign Data" in M17_spec 2.2.0.
    fn on_air_lsf(&self, dst: &[u8; 6], original: &Lsf, reflector: Option<[u8; 6]>) -> Lsf {
        // Not signed, even if the original was: a signature covers the frames as
        // they were sent, and we fill gaps.
        let kind = TYPE_VOICE_STREAM | TYPE_META_CALLSIGNS | self.can << 7;
        let mut lsd = [0; 28];
        lsd[..6].copy_from_slice(dst);
        lsd[6..12].copy_from_slice(&self.callsign);
        lsd[12..14].copy_from_slice(&kind.to_be_bytes());
        lsd[14..20].copy_from_slice(&original.0[6..12]);
        lsd[20..26].copy_from_slice(&reflector.unwrap_or_default());
        Lsf::from_lsd(&lsd)
    }

    fn begin(&mut self, origin: Origin, lsf: Lsf, number: u16, before: u32, out: &mut Vec<Order>) {
        self.on_air = true;
        self.sent = Some(lsf);
        self.sending = Some(Sending {
            origin,
            lsf,
            frames: before + 2,
            number: number & !LAST_FRAME,
            lich: 0,
            substituted: 0,
            silence: 0,
        });
        let original = m17_sys::callsign(lsf.0[14..20].try_into().unwrap());
        let what = match origin {
            Origin::Net => "from the reflector",
            Origin::Echo => "echo",
        };
        out.push(Order::Note(format!("TX: {original}, {what}")));
        out.push(Order::Key);
        out.push(Order::Symbols(m17_sys::preamble()));
        out.push(Order::Symbols(m17_sys::lsf_frame(&lsf)));
    }

    /// Send one stream frame, and the end marker after the last one.
    fn frame(&mut self, payload: Option<[u8; 16]>, last: bool, out: &mut Vec<Order>) {
        let Some(s) = &mut self.sending else {
            return;
        };
        // This frame and the end marker have to fit.
        let cut = !last && s.frames + 2 >= MAX_FRAMES;
        s.substituted += u32::from(payload.is_none());
        s.silence = payload.map_or(s.silence + 1, |_| 0);
        // An echo has short gaps only, and ends by itself.
        let quiet = !last && !cut && s.origin == Origin::Net && s.silence >= MAX_SILENCE;
        let flag = if last || cut || quiet { LAST_FRAME } else { 0 };
        let payload = payload.unwrap_or(SILENCE);
        let symbols = m17_sys::stream_frame(&payload, &s.lsf, s.lich, s.number | flag)
            .expect("the LICH counter is below 6");
        out.push(Order::Symbols(symbols));
        s.frames += 1;
        s.number = (s.number + 1) & !LAST_FRAME;
        s.lich = (s.lich + 1) % 6;
        if flag == 0 {
            return;
        }
        out.push(Order::Symbols(m17_sys::eot()));
        out.push(Order::Unkey);
        out.push(Order::Note(format!(
            "TX: end, {:.1} s, {} frames replaced by silence{}",
            f64::from(s.frames + 1) * 0.04,
            s.substituted,
            if cut {
                ", cut off at 180 s"
            } else if quiet {
                ", nothing arrives any more"
            } else {
                ""
            }
        )));
        let (origin, frames) = (s.origin, s.frames);
        self.sending = None;
        if cut {
            self.cut = true;
            self.give_up(origin);
        } else if quiet {
            self.pause(frames);
        }
    }

    /// Do not start on the rest of it.
    fn give_up(&mut self, origin: Origin) {
        match origin {
            Origin::Net => self.net = None,
            Origin::Echo => self.echo = None,
        }
    }
}

/// Why this may not be transmitted.
fn unfit(lsf: &Lsf) -> Option<&'static str> {
    let kind = lsf.type_field();
    if kind & TYPE_ENCRYPTION != 0 {
        // Amateur stations may not send messages encoded to hide their meaning.
        Some("encrypted")
    } else if kind & (TYPE_VOICE_STREAM | TYPE_DATA) != TYPE_VOICE_STREAM {
        // Voice with data would need silence for one half of a lost frame, and
        // there is nothing to put in the other.
        Some("not a plain voice stream")
    } else if !lsf.source_is_station() {
        // Nobody could tell who is talking.
        Some("no callsign as its source")
    } else {
        None
    }
}
