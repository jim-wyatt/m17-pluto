//! What the web page shows. `run` reports, and the web thread adds it up, so
//! the real-time loop takes no lock and never waits.

use crate::{json, relay::is_packet};
use m17_net::client::Dropped;
use m17_sys::{
    Lsf,
    meta::{self, Position},
    packet::{MAX_BYTES, TEXT as TEXT_MESSAGE, kind, split},
};
use std::{
    collections::VecDeque,
    mem::discriminant,
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicU64, Ordering::Relaxed},
        mpsc::{Receiver, SyncSender, TrySendError, sync_channel},
    },
    time::{Duration, Instant},
};

/// Reports waiting for the web thread. Several seconds' worth.
const QUEUE: usize = 1024;
/// Transmissions remembered.
const HEARD: usize = 20;
/// Log lines remembered.
const LINES: usize = 100;
/// Longest text kept, in characters. The longest refusals to transmit have about 310, and
/// their ends matter.
const TEXT: usize = 320;
/// Longest callsign kept. Real ones have 9 characters at most.
const CALLSIGN: usize = 16;
/// Longest reflector address kept: a host name, a colon and a port.
const TARGET: usize = 260;

#[derive(Debug, Clone, PartialEq)]
pub enum RadioState {
    Up(String),
    Down(String),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LinkState {
    Linking,
    Linked,
    Unanswered,
    Lost,
    /// The next try is this long after the report.
    Rejected {
        wait: Duration,
    },
}

/// Fixed at start.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TxMode {
    Off,
    File,
    Radio,
}

/// What is shown of a packet.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Packet {
    pub bytes: usize,
    pub kind: String,
    /// Of a text message.
    pub text: Option<String>,
}

impl Packet {
    pub fn new(packet: &[u8]) -> Self {
        Packet {
            bytes: packet.len(),
            kind: kind(packet),
            text: match split(packet) {
                Some((TEXT_MESSAGE, contents)) => Some(readable(contents)),
                _ => None,
            },
        }
    }
}

/// The text up to the zero that ends it, on one line, and without the characters
/// that would change the direction of what is around it. It comes from a stranger.
fn readable(text: &[u8]) -> String {
    let text = text.split(|b| *b == 0).next().unwrap_or_default();
    let hidden = |c: char| {
        c.is_control()
            || matches!(c, '\u{200E}' | '\u{200F}' | '\u{2028}'..='\u{202E}' | '\u{2066}'..='\u{2069}')
    };
    let text = String::from_utf8_lossy(text).replace(hidden, " ");
    clip(&text, MAX_BYTES)
}

#[derive(Debug, Clone, PartialEq)]
pub enum Report {
    Radio(RadioState),
    Overrun,
    Link(LinkState),
    RfStart {
        lsf: Lsf,
        fate: &'static str,
    },
    /// The present transmission has other metadata now.
    RfMeta(Lsf),
    /// Its relaying stopped before its end, for this reason.
    RfCut(&'static str),
    /// The packet of the present transmission. `None` if it was damaged.
    RfPacket {
        packet: Option<Packet>,
        fate: &'static str,
    },
    RfFrame {
        synced: bool,
        signal: m17_phy::rx::Signal,
    },
    RfEnd {
        totals: crate::relay::Totals,
        unsent: u32,
    },
    NetStart(Lsf),
    NetMeta(Lsf),
    NetFrame {
        missing: bool,
    },
    NetEnd,
    NetPacket {
        lsf: Lsf,
        packet: Packet,
        /// What becomes of it, if there is a transmitter.
        fate: Option<&'static str>,
        /// If that is not known yet: how `NetPacketFate` will call it.
        number: Option<u32>,
    },
    NetPacketFate {
        number: u32,
        fate: &'static str,
    },
    Tx {
        on: bool,
        who: String,
    },
    Dropped(Dropped),
    /// What a board's own transmit guard has to complain about.
    Guard(Option<String>),
    Log(String),
}

/// The sending end. Without a web page it does nothing.
#[derive(Debug, Clone, Default)]
pub struct Reporter {
    send: Option<SyncSender<Report>>,
    dropped: Arc<AtomicU64>,
    /// A report of it can be lost, and this may not be wrong.
    on_air: Arc<AtomicBool>,
    refused: Arc<AtomicBool>,
    resting: Arc<AtomicBool>,
    /// Passes of the main loop.
    passes: Arc<AtomicU64>,
}

impl Reporter {
    pub fn none() -> Self {
        Self::default()
    }

    pub fn channel() -> (Self, Receiver<Report>) {
        let (send, receive) = sync_channel(QUEUE);
        let reporter = Reporter {
            send: Some(send),
            ..Self::default()
        };
        (reporter, receive)
    }

    /// Never waits: a report that finds the queue full is counted and lost.
    pub fn report(&self, r: Report) {
        if let Report::Tx { on, .. } = r {
            self.on_air.store(on, Relaxed);
        }
        if let Some(send) = &self.send
            && let Err(TrySendError::Full(_)) = send.try_send(r)
        {
            self.dropped.fetch_add(1, Relaxed);
        }
    }

    /// For reports that cost something to make: not without a web page.
    pub(crate) fn report_with(&self, make: impl FnOnce() -> Report) {
        if self.send.is_some() {
            self.report(make());
        }
    }

    pub fn log(&self, text: &str) {
        self.report_with(|| Report::Log(text.into()));
    }

    pub fn on_air(&self) -> bool {
        self.on_air.load(Relaxed)
    }

    /// Whether the transmitter refuses to start.
    pub fn set_refused(&self, refused: bool) {
        self.refused.store(refused, Relaxed);
    }

    pub fn refused(&self) -> bool {
        self.refused.load(Relaxed)
    }

    /// Whether the transmitter was on too much lately, and is left off for a while.
    pub fn set_resting(&self, resting: bool) {
        self.resting.store(resting, Relaxed);
    }

    pub fn resting(&self) -> bool {
        self.resting.load(Relaxed)
    }

    pub fn dropped(&self) -> u64 {
        self.dropped.load(Relaxed)
    }

    /// The main loop has come round once more.
    pub fn pass(&self) {
        self.passes.fetch_add(1, Relaxed);
    }

    pub fn passes(&self) -> u64 {
        self.passes.load(Relaxed)
    }
}

/// What does not change while the hotspot runs.
#[derive(Debug, Clone)]
pub struct Fixed {
    pub version: &'static str,
    pub callsign: String,
    pub frequency_hz: u64,
    /// Host and port, module, and whether the link is listen-only.
    pub reflector: Option<(String, char, bool)>,
    pub tx: TxMode,
}

#[derive(Debug, Clone, Default)]
pub struct Load {
    pub cpu_percent: Option<f32>,
    pub system_percent: Option<f32>,
    pub load1: Option<f32>,
    pub mem_free_kb: Option<u64>,
}

/// Frames of one transmission.
#[derive(Default)]
struct Tally {
    start_ms: u64,
    frames: u64,
    lost: u64,
    /// Sums over the `signals` frames that were measured.
    offset_hz: f64,
    deviation_hz: f64,
    signals: u32,
}

impl Tally {
    fn new(start_ms: u64) -> Self {
        Tally {
            start_ms,
            ..Self::default()
        }
    }

    fn add(&mut self, lost: bool) {
        self.frames += 1;
        self.lost += u64::from(lost);
    }

    fn measure(&mut self, signal: m17_phy::rx::Signal) {
        if signal.offset_hz.is_finite() && signal.deviation_hz.is_finite() {
            self.offset_hz += f64::from(signal.offset_hz);
            self.deviation_hz += f64::from(signal.deviation_hz);
            self.signals += 1;
        }
    }

    fn mean(&self, sum: f64) -> Option<f64> {
        (self.signals > 0).then(|| sum / f64::from(self.signals))
    }
}

/// A transmission from the radio or the reflector.
struct Talk {
    src: String,
    dst: String,
    can: u8,
    kind: String,
    /// The latest whole text, and the pieces of it.
    text: Option<String>,
    pieces: meta::Text,
    /// The latest one.
    position: Option<Position>,
    /// For the radio, and for packets.
    fate: Option<&'static str>,
    tally: Tally,
    /// For a packet, and what was in it once that is known.
    packet: Option<Option<Packet>>,
    /// Of a packet from the reflector that waits for the transmitter.
    number: Option<u32>,
}

impl Talk {
    fn new(lsf: &Lsf, fate: Option<&'static str>, tally: Tally) -> Self {
        let mut talk = Talk {
            src: lsf.src(),
            dst: lsf.dst(),
            can: lsf.can(),
            kind: lsf.kind(),
            text: None,
            pieces: meta::Text::default(),
            position: None,
            fate,
            tally,
            packet: is_packet(lsf).then_some(None),
            number: None,
        };
        talk.meta(lsf);
        talk
    }

    /// Text and position may take turns, so each stays until there is a new one.
    fn meta(&mut self, lsf: &Lsf) {
        if let Some(text) = self.pieces.push(lsf) {
            let text = readable(&text);
            self.text = Some(text.trim().into()).filter(|t: &String| !t.is_empty());
        }
        self.position = lsf.position().or(self.position);
    }

    /// `ended` adds what is only known then.
    fn write_json(&self, ended: Option<Origin>, out: &mut String) {
        let tally = &self.tally;
        out.push('{');
        if let Some(origin) = ended {
            out.push_str("\"origin\":");
            json::string(
                out,
                match origin {
                    Origin::Rf => "rf",
                    Origin::Net => "net",
                },
            );
            out.push(',');
        }
        out.push_str("\"src\":");
        json::string(out, &self.src);
        out.push_str(",\"dst\":");
        json::string(out, &self.dst);
        out.push_str(",\"can\":");
        json::integer(out, Some(self.can.into()));
        out.push_str(",\"kind\":");
        json::string(out, &self.kind);
        out.push_str(",\"text\":");
        json::text(out, self.text.as_deref());
        out.push_str(",\"position\":");
        write_position(self.position, out);
        out.push_str(",\"fate\":");
        json::text(out, self.fate);
        out.push_str(",\"start_ms\":");
        json::integer(out, Some(tally.start_ms));
        if ended.is_some() {
            out.push_str(",\"duration_ms\":");
            json::integer(out, Some(tally.frames * 40));
        }
        out.push_str(",\"frames\":");
        json::integer(out, Some(tally.frames));
        out.push_str(",\"lost\":");
        json::integer(out, Some(tally.lost));
        out.push_str(",\"offset_hz\":");
        json::number(out, tally.mean(tally.offset_hz), 1);
        out.push_str(",\"deviation_hz\":");
        json::number(out, tally.mean(tally.deviation_hz), 1);
        out.push_str(",\"packet\":");
        match &self.packet {
            Some(packet) => {
                let packet = packet.as_ref();
                out.push_str("{\"kind\":");
                json::text(out, packet.map(|p| p.kind.as_str()));
                out.push_str(",\"bytes\":");
                json::integer(out, packet.map(|p| p.bytes as u64));
                out.push_str(",\"text\":");
                json::text(out, packet.and_then(|p| p.text.as_deref()));
                out.push('}');
            }
            None => out.push_str("null"),
        }
        out.push('}');
    }
}

fn write_position(position: Option<Position>, out: &mut String) {
    let Some(p) = position else {
        out.push_str("null");
        return;
    };
    // The fourth decimal is 11 m or less.
    out.push_str("{\"latitude\":");
    json::number(out, Some(p.latitude.into()), 4);
    out.push_str(",\"longitude\":");
    json::number(out, Some(p.longitude.into()), 4);
    out.push_str(",\"altitude_m\":");
    json::number(out, p.altitude.map(f64::from), 0);
    out.push_str(",\"speed_kmh\":");
    json::number(out, p.velocity.map(|(speed, _)| speed.into()), 0);
    out.push_str(",\"bearing\":");
    json::integer(out, p.velocity.map(|(_, bearing)| bearing.into()));
    out.push('}');
}

#[derive(Clone, Copy)]
enum Origin {
    Rf,
    Net,
}

struct Line {
    at_ms: u64,
    text: String,
}

/// Everything reported so far, in a fixed amount of memory.
pub struct Status {
    fixed: Fixed,
    start: Instant,
    /// Passes of the main loop, and when their number was last seen to change.
    passes: (u64, u64),
    radio: RadioState,
    overruns: u64,
    /// Since when, too.
    link: (LinkState, u64),
    /// When a reflector that refused the link is asked again.
    next_try: Option<u64>,
    dropped: Dropped,
    /// Who is on the air, and since when.
    tx: Option<(String, u64)>,
    refused: bool,
    resting: bool,
    guard: Option<String>,
    rf: Option<Talk>,
    /// Frames that came before it was known whose they are.
    early: Option<Tally>,
    /// Frames, and lost ones, that the radio's next totals include but that
    /// belong to somebody whose end was not reported.
    before: (u64, u64),
    net: Option<Talk>,
    /// Newest first.
    heard: VecDeque<(Origin, Talk)>,
    lines: VecDeque<Line>,
    /// Number of the next log line.
    next_line: u64,
}

impl Status {
    pub fn new(fixed: Fixed, now: Instant) -> Self {
        Status {
            fixed: Fixed {
                callsign: clip(&fixed.callsign, CALLSIGN),
                reflector: fixed
                    .reflector
                    .map(|(target, module, listen)| (clip(&target, TARGET), module, listen)),
                ..fixed
            },
            start: now,
            passes: (0, 0),
            radio: RadioState::Down("not connected yet".into()),
            overruns: 0,
            link: (LinkState::Linking, 0),
            next_try: None,
            dropped: Dropped::default(),
            tx: None,
            refused: false,
            resting: false,
            guard: None,
            rf: None,
            early: None,
            before: (0, 0),
            net: None,
            heard: VecDeque::with_capacity(HEARD),
            lines: VecDeque::with_capacity(LINES),
            next_line: 0,
        }
    }

    fn ms(&self, now: Instant) -> u64 {
        now.saturating_duration_since(self.start).as_millis() as u64
    }

    pub fn apply(&mut self, now: Instant, report: Report) {
        let now = self.ms(now);
        match report {
            Report::Radio(state) => {
                self.radio = match state {
                    RadioState::Up(detail) => RadioState::Up(clip(&detail, TEXT)),
                    RadioState::Down(why) => {
                        // Nobody is left to report its end.
                        self.cut_rf();
                        self.early = None;
                        self.before = (0, 0);
                        RadioState::Down(clip(&why, TEXT))
                    }
                };
            }
            Report::Overrun => self.overruns += 1,
            Report::Link(state) => {
                self.next_try = match state {
                    LinkState::Rejected { wait } => Some(now + wait.as_millis() as u64),
                    _ => None,
                };
                // Refused again is still refused.
                if discriminant(&state) != discriminant(&self.link.0) {
                    self.link = (state, now);
                }
            }
            Report::RfStart { lsf, fate } => {
                self.cut_rf();
                let tally = self.early.take().unwrap_or(Tally::new(now));
                self.rf = Some(Talk::new(&lsf, Some(fate), tally));
            }
            Report::RfMeta(lsf) => {
                if let Some(talk) = &mut self.rf {
                    talk.meta(&lsf);
                }
            }
            Report::RfCut(why) => {
                if let Some(talk) = &mut self.rf {
                    talk.fate = Some(why);
                }
            }
            Report::RfPacket { packet, fate } => {
                if let Some(talk) = &mut self.rf {
                    talk.packet = Some(packet);
                    talk.fate = Some(fate);
                }
            }
            Report::RfFrame { synced, signal } => {
                let tally = match &mut self.rf {
                    Some(talk) => &mut talk.tally,
                    None => self.early.get_or_insert(Tally::new(now)),
                };
                tally.add(!synced);
                // Otherwise it was measured on whatever was there instead.
                if synced {
                    tally.measure(signal);
                }
            }
            Report::RfEnd { totals, unsent } => {
                let before = std::mem::take(&mut self.before);
                self.early = None;
                if let Some(mut talk) = self.rf.take() {
                    // The totals are right even if reports were dropped.
                    let tally = &mut talk.tally;
                    let frames = u64::from(totals.frames).saturating_sub(before.0);
                    let lost = u64::from(totals.lost).saturating_sub(before.1);
                    tally.frames = tally.frames.max(frames);
                    tally.lost = tally.lost.max(lost);
                    if unsent > 0 {
                        talk.fate = Some("not all relayed: no link");
                    }
                    self.remember(Origin::Rf, talk);
                }
            }
            Report::NetStart(lsf) => {
                self.end_net();
                self.net = Some(Talk::new(&lsf, None, Tally::new(now)));
            }
            Report::NetMeta(lsf) => {
                if let Some(talk) = &mut self.net {
                    talk.meta(&lsf);
                }
            }
            Report::NetFrame { missing } => {
                if let Some(talk) = &mut self.net {
                    talk.tally.add(missing);
                }
            }
            Report::NetEnd => self.end_net(),
            Report::NetPacket {
                lsf,
                packet,
                fate,
                number,
            } => {
                let talk = Talk {
                    packet: Some(Some(packet)),
                    number,
                    ..Talk::new(&lsf, fate, Tally::new(now))
                };
                self.remember(Origin::Net, talk);
            }
            Report::NetPacketFate { number, fate } => {
                let mut heard = self.heard.iter_mut().map(|(_, talk)| talk);
                if let Some(talk) = heard.find(|talk| talk.number == Some(number)) {
                    talk.fate = Some(fate);
                }
            }
            Report::Tx { on, who } => self.tx = on.then(|| (clip(&who, CALLSIGN), now)),
            Report::Dropped(dropped) => self.dropped = dropped,
            Report::Guard(text) => self.guard = text.map(|text| clip(&text, TEXT)),
            Report::Log(text) => {
                if self.lines.len() == LINES {
                    self.lines.pop_front();
                }
                self.lines.push_back(Line {
                    at_ms: now,
                    text: clip(&text, TEXT),
                });
                self.next_line += 1;
            }
        }
    }

    /// The transmission is over although nobody said so.
    fn cut_rf(&mut self) {
        if let Some(talk) = self.rf.take() {
            self.before.0 += talk.tally.frames;
            self.before.1 += talk.tally.lost;
            self.remember(Origin::Rf, talk);
        }
    }

    fn end_net(&mut self) {
        if let Some(talk) = self.net.take() {
            self.remember(Origin::Net, talk);
        }
    }

    fn remember(&mut self, origin: Origin, talk: Talk) {
        self.heard.truncate(HEARD - 1);
        self.heard.push_front((origin, talk));
    }

    /// How often the main loop has come round, to tell how long ago it last did.
    pub fn set_passes(&mut self, now: Instant, passes: u64) {
        if passes != self.passes.0 {
            self.passes = (passes, self.ms(now));
        }
    }

    /// For when the report was lost. Who it is is then unknown.
    pub fn set_on_air(&mut self, now: Instant, on: bool) {
        if !on {
            self.tx = None;
        } else if self.tx.is_none() {
            self.tx = Some((String::new(), self.ms(now)));
        }
    }

    pub fn set_refused(&mut self, refused: bool) {
        self.refused = refused;
    }

    pub fn set_resting(&mut self, resting: bool) {
        self.resting = resting;
    }

    /// Appends to `out`. Log lines from number `since` on are included, or all
    /// if there is no such number yet: it is from before a restart.
    pub fn write_json(
        &self,
        now: Instant,
        since: u64,
        load: &Load,
        dropped: u64,
        out: &mut String,
    ) {
        out.push_str("{\"v\":1,\"version\":");
        json::string(out, self.fixed.version);
        out.push_str(",\"callsign\":");
        json::string(out, &self.fixed.callsign);
        out.push_str(",\"uptime_ms\":");
        json::integer(out, Some(self.ms(now)));
        out.push_str(",\"loop_age_ms\":");
        json::integer(out, Some(self.ms(now).saturating_sub(self.passes.1)));
        out.push_str(",\"reports_dropped\":");
        json::integer(out, Some(dropped));

        let (state, detail) = match &self.radio {
            RadioState::Up(detail) => ("up", detail),
            RadioState::Down(why) => ("down", why),
        };
        out.push_str(",\"radio\":{\"state\":");
        json::string(out, state);
        out.push_str(",\"detail\":");
        json::string(out, detail);
        out.push_str(",\"frequency_hz\":");
        json::integer(out, Some(self.fixed.frequency_hz));
        out.push_str(",\"overruns\":");
        json::integer(out, Some(self.overruns));

        out.push_str("},\"tx\":{\"mode\":");
        json::string(
            out,
            match self.fixed.tx {
                TxMode::Off => "off",
                TxMode::File => "file",
                TxMode::Radio => "radio",
            },
        );
        out.push_str(",\"on_air\":");
        json::boolean(out, self.tx.is_some());
        out.push_str(",\"who\":");
        json::text(out, self.tx.as_ref().map(|(who, _)| who.as_str()));
        out.push_str(",\"since_ms\":");
        json::integer(out, self.tx.as_ref().map(|(_, since)| *since));
        out.push_str(",\"refused\":");
        json::boolean(out, self.refused);
        out.push_str(",\"resting\":");
        json::boolean(out, self.resting);
        out.push_str(",\"guard\":");
        json::text(out, self.guard.as_deref());

        out.push_str("},\"link\":");
        self.write_link(out);
        for (key, talk) in [(",\"rf\":", &self.rf), (",\"net\":", &self.net)] {
            out.push_str(key);
            match talk {
                Some(talk) => talk.write_json(None, out),
                None => out.push_str("null"),
            }
        }
        out.push_str(",\"heard\":[");
        for (i, (origin, talk)) in self.heard.iter().enumerate() {
            if i > 0 {
                out.push(',');
            }
            talk.write_json(Some(*origin), out);
        }

        out.push_str("],\"load\":{\"cpu_percent\":");
        json::number(out, load.cpu_percent.map(f64::from), 1);
        out.push_str(",\"system_percent\":");
        json::number(out, load.system_percent.map(f64::from), 1);
        out.push_str(",\"load1\":");
        json::number(out, load.load1.map(f64::from), 2);
        out.push_str(",\"mem_free_kb\":");
        json::integer(out, load.mem_free_kb);

        out.push_str("},\"log\":{\"next\":");
        json::integer(out, Some(self.next_line));
        out.push_str(",\"lines\":[");
        let since = if since > self.next_line { 0 } else { since };
        let first = self.next_line - self.lines.len() as u64;
        let new = (first..).zip(&self.lines).filter(|(n, _)| *n >= since);
        for (i, (n, line)) in new.enumerate() {
            out.push_str(if i > 0 { ",{\"n\":" } else { "{\"n\":" });
            json::integer(out, Some(n));
            out.push_str(",\"t_ms\":");
            json::integer(out, Some(line.at_ms));
            out.push_str(",\"text\":");
            json::string(out, &line.text);
            out.push('}');
        }
        out.push_str("]}}");
    }

    fn write_link(&self, out: &mut String) {
        let Some((target, module, listen_only)) = &self.fixed.reflector else {
            out.push_str("null");
            return;
        };
        let (state, since_ms) = self.link;
        out.push_str("{\"state\":");
        json::string(
            out,
            match state {
                LinkState::Linking => "linking",
                LinkState::Linked => "linked",
                LinkState::Unanswered => "unanswered",
                LinkState::Lost => "lost",
                LinkState::Rejected { .. } => "rejected",
            },
        );
        out.push_str(",\"target\":");
        json::string(out, target);
        out.push_str(",\"module\":");
        json::string(out, module.encode_utf8(&mut [0; 4]));
        out.push_str(",\"listen_only\":");
        json::boolean(out, *listen_only);
        out.push_str(",\"since_ms\":");
        json::integer(out, Some(since_ms));
        out.push_str(",\"next_try_ms\":");
        json::integer(out, self.next_try);
        out.push_str(",\"dropped\":{\"invalid\":");
        json::integer(out, Some(self.dropped.invalid));
        out.push_str(",\"frames\":");
        json::integer(out, Some(self.dropped.frames));
        out.push_str(",\"overflow\":");
        json::integer(out, Some(self.dropped.overflow));
        out.push_str("}}");
    }
}

/// At most `max` characters, and twice as many bytes, in a string of its own:
/// the one it comes from may have reserved more.
fn clip(text: &str, max: usize) -> String {
    let fits = |max: usize| {
        let mut ends = text.char_indices().map(|(i, c)| i + c.len_utf8()).take(max);
        let mut end = 0;
        while let Some(next) = ends.next().filter(|&next| next <= 2 * max) {
            end = next;
        }
        end
    };
    if fits(max) == text.len() {
        return text.into();
    }
    // Room for the mark, which has 3 bytes.
    let kept = &text[..fits(max - 2)];
    let mut clipped = String::with_capacity(kept.len() + 3);
    clipped.push_str(kept);
    clipped.push('…');
    clipped
}
