//! Receiver: IQ to frames.
//!
//! IQ -> channel filter and /8 -> FM discriminator -> RRC -> sync search ->
//! symbol normalisation -> libm17 soft decoder.
//!
//! Noise alone produces sync patterns all the time, so nothing is reported
//! until a transmission is confirmed: either by an LSF with a valid CRC and a
//! plausible Viterbi metric, or by two stream frames in a row whose frame
//! numbers follow on from each other, at least one of them with a plausible
//! Viterbi metric. A packet needs its LSF: without it nobody knows whose it is.

use crate::filter::{ChannelFilter, Fir};
use crate::{BASEBAND_RATE, HZ_PER_UNIT, SPS};
use m17_sys::{
    Decoder, FRAME_SYMBOLS, LSF_BYTES, Lsf, PAYLOAD_SYMBOLS, SYNC_SYMBOLS, StreamFrame,
    TYPE_ENCRYPTION, TYPE_STREAM, packet::Assembler,
};
use num_complex::Complex32;
use std::f32::consts::PI;

const FRAME: usize = FRAME_SYMBOLS * SPS;
/// Distance from the first to the last symbol of a sync word.
const SYNC_SPAN: usize = (SYNC_SYMBOLS - 1) * SPS;
/// Samples needed from the start of a frame to decode it. The last one is only
/// there to interpolate with.
const FRAME_SPAN: usize = (FRAME_SYMBOLS - 1) * SPS + 2;

/// Correlation needed to consider a sync word found while searching.
const SEARCH_THRESHOLD: f32 = 0.85;
/// Correlation needed at a position where a sync word is expected.
const TRACK_THRESHOLD: f32 = 0.7;
/// How far the expected position may move per frame, in samples.
const TRACK_WINDOW: usize = 2;
/// Baseband samples between looks at what has arrived. A fixed number, so that
/// the size of the blocks the caller uses never changes the result.
const STEP: usize = 48;
/// Share of each frame's measured carrier error that goes into the tuning.
const TUNING_SHARE: f32 = 0.25;
/// Stream timeout from M17_spec 2.2.0: six frame periods without a sync word.
const MAX_MISSED: u32 = 6;
/// Viterbi metric per corrected bit.
const BIT_ERROR: u32 = 0xFFFF;
/// The CRC is only 16 bits, and noise offers it many candidates per second.
/// Real LSFs that pass the CRC need far fewer corrections than this.
const MAX_LSF_METRIC: u32 = 45 * BIT_ERROR;

#[derive(Debug, Clone, PartialEq)]
pub enum Event {
    /// Link setup data, from an LSF or rebuilt from LICH chunks. Sent again
    /// only when it changes.
    Lsf(Lsf),
    /// A stream frame. `synced` is false if its sync word was missed and the
    /// timing was carried over, in which case the contents are doubtful.
    Frame {
        frame: StreamFrame,
        synced: bool,
        signal: Signal,
    },
    /// A packet frame, whatever becomes of the packet. Somebody transmits.
    PacketFrame { synced: bool, signal: Signal },
    /// A whole packet with a valid CRC: its type and its contents, up to 823
    /// bytes. None comes of one that is damaged or encrypted.
    Packet(Vec<u8>),
    /// The transmission ended. `timed_out` means no end marker was seen.
    End { timed_out: bool },
}

/// What a frame's symbols say about the transmitter and the receiver's tuning.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Signal {
    /// Carrier frequency error.
    pub offset_hz: f32,
    /// Deviation of the outer symbols, nominally 2400 Hz.
    pub deviation_hz: f32,
}

/// Viterbi metric above which a frame probably has errors left in it.
///
/// Stream frames carry no checksum, so this is an estimate. In simulation at
/// 7 dB SNR about 1% of good frames are above it, and a third of bad ones are
/// below it.
pub const DOUBTFUL_METRIC: u32 = 33 * BIT_ERROR;

#[derive(Clone, Copy, PartialEq)]
enum Sync {
    Lsf,
    Stream,
    Packet,
    Eot,
}

/// Straight-line fit of received samples to a known sync word.
#[derive(Clone, Copy)]
struct Fit {
    /// Normalised correlation, 1.0 for a perfect match.
    rho: f32,
    gain: f32,
    offset: f32,
}

#[derive(Clone, Copy)]
enum State {
    /// Looking for a sync word at this buffer index.
    Search(usize),
    /// Expecting a frame that starts at `at`.
    Track {
        at: usize,
        confirmed: bool,
        missed: u32,
        last: Option<(StreamFrame, Signal)>,
    },
    /// Expecting a packet frame that starts at `at`.
    Packet { at: usize, missed: u32 },
}

pub struct Receiver {
    channel: ChannelFilter,
    /// Where the channel filter is centred: the carrier error of the
    /// transmission being received, or 0 while searching.
    tuning_hz: f32,
    previous: Complex32,
    matched: Fir<f32>,
    baseband: Vec<f32>,
    /// Baseband samples since the last look.
    fresh: usize,
    state: State,
    decoder: Decoder,
    lsf: Option<Lsf>,
    /// Whether any frame followed the LSF.
    started: bool,
    packet: Assembler,
    lich: [Option<[u8; 5]>; 6],
    /// Frame number the next frame should carry, without the end flag.
    expected: u16,
    /// Number the last frame did carry, right or wrong.
    previous_number: u16,
}

impl Default for Receiver {
    fn default() -> Self {
        let scale = (SPS as f32).sqrt().recip();
        let taps = m17_sys::rrc_taps_48k().iter().map(|h| h * scale).collect();
        Receiver {
            channel: ChannelFilter::default(),
            tuning_hz: 0.0,
            previous: Complex32::default(),
            matched: Fir::new(taps, 1),
            baseband: Vec::new(),
            fresh: 0,
            state: State::Search(0),
            decoder: Decoder::default(),
            lsf: None,
            started: false,
            packet: Assembler::default(),
            lich: [None; 6],
            expected: 0,
            previous_number: 0,
        }
    }
}

impl Receiver {
    /// Process IQ at `IQ_RATE`, appending whatever was received to `events`.
    pub fn process(&mut self, iq: &[Complex32], events: &mut Vec<Event>) {
        for &z in iq {
            // A non-finite sample would poison the filters for good.
            let z = if z.is_finite() {
                z
            } else {
                Complex32::default()
            };
            if let Some(z) = self.channel.push(z) {
                let turn = (z * self.previous.conj()).arg() / (2.0 * PI);
                self.previous = z;
                let units = turn * BASEBAND_RATE / HZ_PER_UNIT;
                let units = if units.is_finite() { units } else { 0.0 };
                self.baseband.extend(self.matched.push(units));
                self.fresh += 1;
                if self.fresh == STEP {
                    self.fresh = 0;
                    while self.step(events) {}
                }
            }
        }
        self.trim();
    }

    /// Centre the channel filter on a signal, or on 0 Hz to search.
    fn tune(&mut self, hz: f32) {
        self.tuning_hz = hz;
        self.channel.centre(hz);
    }

    /// Advance the state machine. Returns false when it needs more samples.
    fn step(&mut self, events: &mut Vec<Event>) -> bool {
        match self.state {
            State::Search(from) => self.search(from, events),
            State::Track {
                at,
                confirmed,
                missed,
                last,
            } => self.track(at, confirmed, missed, last, events),
            State::Packet { at, missed } => self.track_packet(at, missed, events),
        }
    }

    fn search(&mut self, from: usize, events: &mut Vec<Event>) -> bool {
        let mut at = from;
        // Leave room to look one symbol ahead for the correlation peak, and
        // for the whole frame.
        while at + SPS + FRAME_SPAN <= self.baseband.len() {
            for sync in [Sync::Lsf, Sync::Stream] {
                if !self.fit(at, sync).plausible() {
                    continue;
                }
                let best = self.peak(at, at + SPS - 1, sync);
                match sync {
                    Sync::Lsf => {
                        if let Some((lsf, signal)) = self.try_lsf(best) {
                            self.begin(best, lsf, signal, events);
                            return true;
                        }
                    }
                    _ => {
                        self.state = State::Track {
                            at: best,
                            confirmed: false,
                            missed: 0,
                            last: None,
                        };
                        return true;
                    }
                }
            }
            at += 1;
        }
        self.state = State::Search(at);
        false
    }

    fn track(
        &mut self,
        nominal: usize,
        confirmed: bool,
        missed: u32,
        last: Option<(StreamFrame, Signal)>,
        events: &mut Vec<Event>,
    ) -> bool {
        if nominal + TRACK_WINDOW + FRAME_SPAN > self.baseband.len() {
            return false;
        }
        let (lo, hi) = (nominal.saturating_sub(TRACK_WINDOW), nominal + TRACK_WINDOW);
        let best = self.peak(lo, hi, Sync::Stream);
        let fit = self.fit(best, Sync::Stream);
        let synced = fit.rho >= TRACK_THRESHOLD && fit.gain > 0.0;

        if !confirmed {
            // `last` is the held-back first frame, one frame before this one.
            let retry = State::Search(match last {
                Some(_) => nominal.saturating_sub(FRAME) + SPS,
                None => nominal + 1,
            });
            if !synced {
                self.state = retry;
                return true;
            }
            let frame = self.decode_stream(best, fit);
            match last {
                Some(first)
                    if first.0.frame_number.wrapping_add(1) == frame.0.frame_number & 0x7FFF
                        && first.0.metric.min(frame.0.metric) <= DOUBTFUL_METRIC =>
                {
                    self.lsf = None;
                    self.lich = [None; 6];
                    self.expected = frame.0.frame_number & 0x7FFF;
                    self.tune((first.1.offset_hz + frame.1.offset_hz) / 2.0);
                    self.deliver(first, true, events);
                    self.advance(best, frame, true, 0, events);
                }
                Some(_) => self.state = retry,
                None => {
                    self.state = State::Track {
                        at: best + FRAME,
                        confirmed: false,
                        missed: 0,
                        last: Some(frame),
                    }
                }
            }
            return true;
        }

        if synced {
            let frame = self.decode_stream(best, fit);
            self.advance(best, frame, true, 0, events);
            return true;
        }
        if let Some(more) = self.gap(nominal, missed, events) {
            return more;
        }
        let frame = self.decode_stream(nominal, self.blind());
        self.advance(nominal, frame, false, missed + 1, events);
        true
    }

    fn track_packet(&mut self, nominal: usize, missed: u32, events: &mut Vec<Event>) -> bool {
        if nominal + TRACK_WINDOW + FRAME_SPAN > self.baseband.len() {
            return false;
        }
        let (lo, hi) = (nominal.saturating_sub(TRACK_WINDOW), nominal + TRACK_WINDOW);
        let best = self.peak(lo, hi, Sync::Packet);
        let fit = self.fit(best, Sync::Packet);
        let synced = fit.rho >= TRACK_THRESHOLD && fit.gain > 0.0;
        let (at, fit, missed) = if synced {
            (best, fit, 0)
        } else if let Some(more) = self.gap(nominal, missed, events) {
            return more;
        } else {
            // The CRC of the packet will tell whether that was right.
            (nominal, self.blind(), missed + 1)
        };
        let (symbols, signal) = self.symbols(at, fit);
        let frame = self.decoder.packet(&symbols);
        if synced {
            self.follow_carrier(signal);
        }
        self.started = true;
        events.push(Event::PacketFrame { synced, signal });
        if let Some(packet) = self.packet.push(&frame) {
            events.push(Event::Packet(packet));
            self.finish(at + FRAME, false, events);
        } else {
            let at = at + FRAME;
            self.state = State::Packet { at, missed };
        }
        true
    }

    /// Looks for a reason why there is no frame at `nominal`. If that ends the
    /// transmission, says whether there may be more to do, as `step` does.
    fn gap(&mut self, nominal: usize, missed: u32, events: &mut Vec<Event>) -> Option<bool> {
        let (lo, hi) = (nominal.saturating_sub(TRACK_WINDOW), nominal + TRACK_WINDOW);
        let eot = self.fit(self.peak(lo, hi, Sync::Eot), Sync::Eot);
        if eot.plausible() {
            self.finish(nominal + SPS, false, events);
            return Some(true);
        }
        // A new LSF ends the stream, wherever it falls inside the gap.
        for at in lo..nominal + FRAME {
            if at + SPS + FRAME_SPAN > self.baseband.len() {
                return Some(false);
            }
            if self.fit(at, Sync::Lsf).plausible() {
                let start = self.peak(at, at + SPS - 1, Sync::Lsf);
                if let Some((lsf, signal)) = self.try_lsf(start) {
                    if !self.started && self.lsf == Some(lsf) {
                        // Some transmitters send the LSF twice.
                        self.follow(start);
                    } else {
                        events.push(Event::End { timed_out: true });
                        self.begin(start, lsf, signal, events);
                    }
                    return Some(true);
                }
            }
        }
        if missed + 1 >= MAX_MISSED {
            self.finish(nominal + SPS, true, events);
            return Some(true);
        }
        None
    }

    /// Without a sync word: the old tuning, and the nominal deviation.
    fn blind(&self) -> Fit {
        Fit {
            rho: 0.0,
            gain: 1.0,
            offset: self.tuning_hz / HZ_PER_UNIT,
        }
    }

    /// Follow the carrier as it drifts.
    fn follow_carrier(&mut self, signal: Signal) {
        let error = signal.offset_hz - self.tuning_hz;
        self.tune(self.tuning_hz + TUNING_SHARE * error);
    }

    fn begin(&mut self, at: usize, lsf: Lsf, signal: Signal, events: &mut Vec<Event>) {
        self.tune(signal.offset_hz);
        self.lsf = Some(lsf);
        self.lich = [None; 6];
        self.expected = 0;
        self.previous_number = 0x7FFF;
        self.started = false;
        events.push(Event::Lsf(lsf));
        self.follow(at);
    }

    /// Expect the first frame after the LSF at `at`.
    fn follow(&mut self, at: usize) {
        let kind = self.lsf.map_or(TYPE_STREAM, |lsf| lsf.type_field());
        if kind & TYPE_STREAM == 0 {
            // "A receiver shall discard" encrypted ones, says M17_spec 2.2.0.
            self.packet = if kind & TYPE_ENCRYPTION == 0 {
                Assembler::default()
            } else {
                Assembler::discard()
            };
            self.state = State::Packet {
                at: at + FRAME,
                missed: 0,
            };
            return;
        }
        self.state = State::Track {
            at: at + FRAME,
            confirmed: true,
            missed: 0,
            last: None,
        };
    }

    /// Deliver a frame of a confirmed stream and move on to the next.
    fn advance(
        &mut self,
        at: usize,
        (frame, signal): (StreamFrame, Signal),
        synced: bool,
        missed: u32,
        events: &mut Vec<Event>,
    ) {
        if synced {
            self.follow_carrier(signal);
        }
        self.deliver((frame, signal), synced, events);
        // In a damaged frame the end flag is as likely as not to be set, so
        // believe it only if the rest of the frame number makes sense.
        let number = frame.frame_number & 0x7FFF;
        let credible =
            synced && (number == self.expected || number == (self.previous_number + 1) & 0x7FFF);
        self.expected = (if credible { number } else { self.expected } + 1) & 0x7FFF;
        self.previous_number = number;
        if credible && frame.frame_number & 0x8000 != 0 {
            self.finish(at + FRAME, false, events);
        } else {
            self.state = State::Track {
                at: at + FRAME,
                confirmed: true,
                missed,
                last: None,
            };
        }
    }

    fn finish(&mut self, resume: usize, timed_out: bool, events: &mut Vec<Event>) {
        events.push(Event::End { timed_out });
        self.tune(0.0);
        self.lsf = None;
        self.lich = [None; 6];
        self.state = State::Search(resume);
    }

    fn deliver(
        &mut self,
        (frame, signal): (StreamFrame, Signal),
        synced: bool,
        events: &mut Vec<Event>,
    ) {
        self.started = true;
        events.push(Event::Frame {
            frame,
            synced,
            signal,
        });
        let Some((count, chunk)) = frame.lich.filter(|_| synced) else {
            return;
        };
        // The link data may change there. Until there is any, six chunks in a row do,
        // from wherever they start, and the CRC notices if it changed among them.
        let known = self.lsf.is_some();
        if count == 0 && known {
            self.lich = [None; 6];
        }
        self.lich[usize::from(count)] = Some(chunk);
        if self.lich.iter().all(Option::is_some) {
            let mut bytes = [0; LSF_BYTES];
            for (dst, src) in bytes
                .as_chunks_mut::<5>()
                .0
                .iter_mut()
                .zip(self.lich.iter().flatten())
            {
                *dst = *src;
            }
            let lsf = Lsf(bytes);
            if known || lsf.crc_ok() {
                self.lich = [None; 6];
            }
            if lsf.crc_ok() && self.lsf != Some(lsf) {
                self.lsf = Some(lsf);
                events.push(Event::Lsf(lsf));
            }
        }
    }

    fn try_lsf(&mut self, at: usize) -> Option<(Lsf, Signal)> {
        let (symbols, signal) = self.symbols(at, self.fit(at, Sync::Lsf));
        let (lsf, metric) = self.decoder.lsf(&symbols);
        (lsf.crc_ok() && metric <= MAX_LSF_METRIC).then_some((lsf, signal))
    }

    fn decode_stream(&mut self, at: usize, fit: Fit) -> (StreamFrame, Signal) {
        let (symbols, signal) = self.symbols(at, fit);
        (self.decoder.stream(&symbols), signal)
    }

    /// Payload symbols of the frame at `at`, normalised to -3, -1, +1, +3.
    ///
    /// Eight sync symbols give a noisy first estimate of deviation and carrier
    /// error, and the time to the nearest sample. All three are refined against
    /// the nearest ideal symbols.
    fn symbols(&self, at: usize, fit: Fit) -> ([f32; PAYLOAD_SYMBOLS], Signal) {
        // In samples after `at`.
        let mut late = 0.0;
        let (mut raw, mut slope) = self.sample(at, late);
        let mut gain = fit.gain.clamp(0.7, 1.4);
        let mut offset = fit.offset;
        for _ in 0..3 {
            let ideal = raw.map(|x| {
                let level = ((x - offset) / gain + 3.0) / 2.0;
                level.round().clamp(0.0, 3.0) * 2.0 - 3.0
            });
            let refined = line_fit(&raw, &ideal);
            if !(0.7..=1.4).contains(&refined.gain) {
                break;
            }
            (gain, offset) = (refined.gain, refined.offset);
            // Where the signal rises and is too high, it was sampled too late.
            let (mut above, mut power) = (0.0, f32::EPSILON);
            for ((x, ideal), slope) in raw.iter().zip(ideal).zip(slope) {
                above += (x - (gain * ideal + offset)) * slope;
                power += slope * slope;
            }
            late = (late - above / power).clamp(-1.0, 1.0);
            (raw, slope) = self.sample(at, late);
        }
        let signal = Signal {
            offset_hz: offset * HZ_PER_UNIT,
            deviation_hz: 3.0 * gain * HZ_PER_UNIT,
        };
        (raw.map(|x| (x - offset) / gain), signal)
    }

    /// Payload symbols of the frame at `at`, sampled `late` by up to one sample,
    /// and the slope of the signal there. Interpolates with a parabola, which is
    /// plenty at ten samples per symbol.
    fn sample(&self, at: usize, late: f32) -> ([f32; PAYLOAD_SYMBOLS], [f32; PAYLOAD_SYMBOLS]) {
        let (mut value, mut slope) = ([0.0; PAYLOAD_SYMBOLS], [0.0; PAYLOAD_SYMBOLS]);
        for i in 0..PAYLOAD_SYMBOLS {
            let middle = at + (SYNC_SYMBOLS + i) * SPS;
            let [a, b, c] = [-1, 0, 1].map(|n| self.baseband[middle.wrapping_add_signed(n)]);
            let (rise, bend) = ((c - a) / 2.0, a - 2.0 * b + c);
            value[i] = b + late * (rise + late * bend / 2.0);
            slope[i] = rise + late * bend;
        }
        (value, slope)
    }

    fn fit(&self, at: usize, sync: Sync) -> Fit {
        let word = match sync {
            Sync::Lsf => m17_sys::lsf_sync(),
            Sync::Stream => m17_sys::stream_sync(),
            Sync::Packet => m17_sys::packet_sync(),
            Sync::Eot => m17_sys::eot_sync(),
        };
        let window = &self.baseband[at..=at + SYNC_SPAN];
        let received: [f32; SYNC_SYMBOLS] = std::array::from_fn(|i| window[i * SPS]);
        line_fit(&received, &word.map(f32::from))
    }

    /// Position of the best correlation in `lo..=hi`.
    fn peak(&self, lo: usize, hi: usize, sync: Sync) -> usize {
        (lo..=hi)
            .map(|at| (at, self.fit(at, sync).rho))
            .fold((lo, f32::MIN), |a, b| if b.1 > a.1 { b } else { a })
            .0
    }

    /// Drop baseband that can no longer be needed.
    fn trim(&mut self) {
        // One frame of history lets an unconfirmed start be searched again.
        let keep = match self.state {
            State::Search(at) => at,
            State::Track { at, .. } | State::Packet { at, .. } => {
                at.saturating_sub(FRAME + TRACK_WINDOW)
            }
        };
        // A search may resume past the end of what has arrived so far.
        let keep = keep.min(self.baseband.len());
        self.baseband.drain(..keep);
        match &mut self.state {
            State::Search(at) | State::Track { at, .. } | State::Packet { at, .. } => *at -= keep,
        }
    }
}

impl Fit {
    fn plausible(&self) -> bool {
        self.rho >= SEARCH_THRESHOLD
            && (0.6..=1.5).contains(&self.gain)
            && self.offset.abs() * HZ_PER_UNIT <= 2_500.0
    }
}

/// Least-squares fit of `y = gain * x + offset`.
fn line_fit(y: &[f32], x: &[f32]) -> Fit {
    let n = y.len() as f32;
    let (mx, my) = (x.iter().sum::<f32>() / n, y.iter().sum::<f32>() / n);
    let (mut xx, mut yy, mut xy) = (0.0, 0.0, 0.0);
    for (&x, &y) in x.iter().zip(y) {
        xx += (x - mx) * (x - mx);
        yy += (y - my) * (y - my);
        xy += (x - mx) * (y - my);
    }
    if xx <= f32::EPSILON || yy <= f32::EPSILON {
        return Fit {
            rho: 0.0,
            gain: 0.0,
            offset: my,
        };
    }
    let gain = xy / xx;
    Fit {
        rho: xy / (xx * yy).sqrt(),
        gain,
        offset: my - gain * mx,
    }
}
