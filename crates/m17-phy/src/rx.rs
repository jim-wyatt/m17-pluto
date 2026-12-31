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

pub use crate::baseband::Signal;
use crate::baseband::{Baseband, FRAME, Fit, Sync, TRACK_THRESHOLD, TRACK_WINDOW};
use crate::{IqRate, SPS};
use m17_sys::{
    Decoder, LSF_BYTES, Lsf, StreamFrame, TYPE_ENCRYPTION, TYPE_STREAM, packet::Assembler,
};
use num_complex::Complex32;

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

/// Viterbi metric above which a frame probably has errors left in it.
///
/// Stream frames carry no checksum, so this is an estimate. In simulation at
/// 7 dB SNR about 1% of good frames are above it, and a third of bad ones are
/// below it.
pub const DOUBTFUL_METRIC: u32 = 33 * BIT_ERROR;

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
    baseband: Baseband,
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
    /// How far `gap` got before it ran out of samples. It goes on from there.
    looked: usize,
}

impl Default for Receiver {
    fn default() -> Self {
        Receiver {
            baseband: Baseband::default(),
            state: State::Search(0),
            decoder: Decoder::default(),
            lsf: None,
            started: false,
            packet: Assembler::default(),
            lich: [None; 6],
            expected: 0,
            previous_number: 0,
            looked: 0,
        }
    }
}

impl Receiver {
    /// For IQ at `rate`. The default is `IQ_RATE`.
    pub fn new(rate: IqRate) -> Self {
        Receiver {
            baseband: Baseband::new(rate),
            ..Self::default()
        }
    }

    /// Process IQ, appending whatever was received to `events`.
    pub fn process(&mut self, iq: &[Complex32], events: &mut Vec<Event>) {
        for &z in iq {
            if self.baseband.push(z) {
                while self.step(events) {}
            }
        }
        self.trim();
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
        while self.baseband.holds(at + SPS) {
            for sync in [Sync::Lsf, Sync::Stream] {
                if !self.baseband.fit(at, sync).plausible() {
                    continue;
                }
                let best = self.baseband.peak(at, at + SPS - 1, sync);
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
        if !self.baseband.holds(nominal + TRACK_WINDOW) {
            return false;
        }
        let (lo, hi) = (nominal.saturating_sub(TRACK_WINDOW), nominal + TRACK_WINDOW);
        let best = self.baseband.peak(lo, hi, Sync::Stream);
        let fit = self.baseband.fit(best, Sync::Stream);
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
                    self.baseband
                        .tune((first.1.offset_hz + frame.1.offset_hz) / 2.0);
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
            let frame = self.decode_stream(best, self.baseband.steady(fit));
            self.advance(best, frame, true, 0, events);
            return true;
        }
        if let Some(more) = self.gap(nominal, missed, events) {
            return more;
        }
        let frame = self.decode_stream(nominal, self.baseband.blind());
        self.advance(nominal, frame, false, missed + 1, events);
        true
    }

    fn track_packet(&mut self, nominal: usize, missed: u32, events: &mut Vec<Event>) -> bool {
        if !self.baseband.holds(nominal + TRACK_WINDOW) {
            return false;
        }
        let (lo, hi) = (nominal.saturating_sub(TRACK_WINDOW), nominal + TRACK_WINDOW);
        let best = self.baseband.peak(lo, hi, Sync::Packet);
        let fit = self.baseband.fit(best, Sync::Packet);
        let synced = fit.rho >= TRACK_THRESHOLD && fit.gain > 0.0;
        let (at, fit, missed) = if synced {
            (best, self.baseband.steady(fit), 0)
        } else if let Some(more) = self.gap(nominal, missed, events) {
            return more;
        } else {
            // The CRC of the packet will tell whether that was right.
            (nominal, self.baseband.blind(), missed + 1)
        };
        let (symbols, signal) = self.baseband.symbols(at, fit);
        let frame = self.decoder.packet(&symbols);
        if synced {
            self.baseband.follow_carrier(signal);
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
        let eot = self
            .baseband
            .fit(self.baseband.peak(lo, hi, Sync::Eot), Sync::Eot);
        if eot.plausible() {
            self.finish(nominal + SPS, false, events);
            return Some(true);
        }
        // A new LSF ends the stream, wherever it falls inside the gap.
        // Until there are more samples, the state and so `lo` stay as they are.
        for at in lo + std::mem::take(&mut self.looked)..nominal + FRAME {
            if !self.baseband.holds(at + SPS) {
                self.looked = at - lo;
                return Some(false);
            }
            if self.baseband.fit(at, Sync::Lsf).plausible() {
                let start = self.baseband.peak(at, at + SPS - 1, Sync::Lsf);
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

    fn begin(&mut self, at: usize, lsf: Lsf, signal: Signal, events: &mut Vec<Event>) {
        self.baseband.tune(signal.offset_hz);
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
            self.baseband.follow_carrier(signal);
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
        self.baseband.tune(0.0);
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
        let (symbols, signal) = self.baseband.symbols(at, self.baseband.fit(at, Sync::Lsf));
        let (lsf, metric) = self.decoder.lsf(&symbols);
        (lsf.crc_ok() && metric <= MAX_LSF_METRIC).then_some((lsf, signal))
    }

    fn decode_stream(&mut self, at: usize, fit: Fit) -> (StreamFrame, Signal) {
        let (symbols, signal) = self.baseband.symbols(at, fit);
        (self.decoder.stream(&symbols), signal)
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
        self.baseband.drop(keep);
        match &mut self.state {
            State::Search(at) | State::Track { at, .. } | State::Packet { at, .. } => *at -= keep,
        }
    }
}
