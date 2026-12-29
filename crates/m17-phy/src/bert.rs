//! Receiving M17's bit error rate test (M17_spec 2.2.0, "BERT Mode" and "BERT
//! Details"): a transmission of nothing but a known sequence of bits. No callsign
//! comes with it, and it never goes to a reflector. The hotspot does not use this.

use crate::SPS;
use crate::baseband::{Baseband, FRAME, Signal, Sync, TRACK_THRESHOLD, TRACK_WINDOW};
use m17_sys::{BERT_BITS, BertContents, Decoder};
use num_complex::Complex32;

/// Bits in a row that agree before anything is counted.
const LOCK_BITS: u32 = 18;
/// So many errors among the last 128 bits mean that the place in the sequence is lost.
const MAX_ERRORS: u32 = 25;
/// Frames without a sync word until the transmission counts as over. The
/// specification has a number for streams only, which is this one.
const MAX_MISSED: usize = 6;

/// The sequence, with a period of 511 bits.
#[derive(Debug, Clone, Copy)]
pub struct Prbs9(u16);

impl Default for Prbs9 {
    fn default() -> Self {
        Prbs9(1)
    }
}

impl Prbs9 {
    /// What comes next, from the nine bits before it.
    fn expected(self) -> bool {
        (self.0 >> 8 ^ self.0 >> 4) & 1 != 0
    }

    fn push(&mut self, bit: bool) {
        self.0 = (self.0 << 1 | u16::from(bit)) & 0x1FF;
    }

    pub fn bit(&mut self) -> bool {
        let bit = self.expected();
        self.push(bit);
        bit
    }

    /// The contents of the next frame.
    pub fn contents(&mut self) -> BertContents {
        let mut out = BertContents::default();
        for i in 0..BERT_BITS {
            out[i / 8] |= u8::from(self.bit()) << (7 - i % 8);
        }
        out
    }
}

fn bits(contents: &BertContents) -> impl Iterator<Item = bool> {
    (0..BERT_BITS).map(|i| contents[i / 8] >> (7 - i % 8) & 1 != 0)
}

/// Finds the place in the sequence by itself, then counts wrong bits.
#[derive(Debug, Clone, Default)]
pub struct Checker {
    sequence: Prbs9,
    /// Bits in a row that agreed, until there are enough.
    agreed: u32,
    synced: bool,
    /// Which of the last 128 bits were wrong.
    window: u128,
    /// Bits compared.
    pub bits: u64,
    pub errors: u64,
    /// How often the place in the sequence was lost.
    pub lost: u64,
}

impl Checker {
    pub fn synced(&self) -> bool {
        self.synced
    }

    pub fn push(&mut self, bit: bool) {
        if !self.synced {
            let agrees = bit == self.sequence.expected();
            self.sequence.push(bit);
            self.agreed = if agrees { self.agreed + 1 } else { 0 };
            // Nothing but zeros agrees with itself, but is not the sequence.
            self.synced = self.agreed >= LOCK_BITS && self.sequence.0 != 0;
            return;
        }
        let wrong = bit != self.sequence.bit();
        self.bits += 1;
        self.errors += u64::from(wrong);
        self.window = self.window << 1 | u128::from(wrong);
        if self.window.count_ones() >= MAX_ERRORS {
            self.lost += 1;
            self.restart();
        }
    }

    pub fn frame(&mut self, contents: &BertContents) {
        bits(contents).for_each(|bit| self.push(bit));
    }

    /// Find the place in the sequence anew, and keep the counts. For when bits are
    /// known to be missing.
    pub fn restart(&mut self) {
        (self.agreed, self.synced, self.window) = (0, false, 0);
    }
}

/// Whether this can be a piece of the sequence, with few enough errors to be worth
/// counting. Noise is taken for it once in 10^11 frames.
fn plausible(contents: &BertContents) -> bool {
    let mut sequence = Prbs9(0);
    let (mut ones, mut wrong) = (0, 0);
    for bit in bits(contents) {
        ones += u32::from(bit);
        // One wrong bit is noticed three times.
        wrong += u32::from(bit != sequence.expected());
        sequence.push(bit);
    }
    wrong <= 47 && (70..=130).contains(&ones)
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Frame {
    pub contents: BertContents,
    /// Viterbi metric: about 0xFFFF per corrected bit, of the 368 in a frame.
    pub metric: u32,
    /// False if its sync word was missed and the timing was carried over.
    pub synced: bool,
    pub signal: Signal,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Event {
    /// A test begins, or goes on after it was lost.
    Start,
    Frame(Frame),
    /// It ended. `timed_out` means no end marker was seen.
    End {
        timed_out: bool,
    },
}

#[derive(Clone, Copy)]
enum State {
    /// Looking for a sync word at this position.
    Search(usize),
    /// Expecting a frame that starts there.
    Track(usize),
}

/// IQ to the frames of a bit error rate test. Everything else is ignored.
pub struct Receiver {
    baseband: Baseband,
    decoder: Decoder,
    state: State,
    /// Frames without a sync word. They count if one with a sync word follows, and
    /// are what came after the end if not.
    held: Vec<Frame>,
}

impl Default for Receiver {
    fn default() -> Self {
        Receiver {
            baseband: Baseband::default(),
            decoder: Decoder::default(),
            state: State::Search(0),
            held: Vec::new(),
        }
    }
}

impl Receiver {
    /// Process IQ at `IQ_RATE`, appending whatever was received to `events`.
    pub fn process(&mut self, iq: &[Complex32], events: &mut Vec<Event>) {
        for &z in iq {
            if self.baseband.push(z) {
                while self.step(events) {}
            }
        }
        // Drop what can no longer be needed.
        let (State::Search(at) | State::Track(at)) = &mut self.state;
        let keep = at.saturating_sub(TRACK_WINDOW).min(self.baseband.len());
        self.baseband.drop(keep);
        *at -= keep;
    }

    /// Returns false when it needs more samples.
    fn step(&mut self, events: &mut Vec<Event>) -> bool {
        match self.state {
            State::Search(from) => self.search(from, events),
            State::Track(at) => self.track(at, events),
        }
    }

    fn search(&mut self, from: usize, events: &mut Vec<Event>) -> bool {
        let mut at = from;
        while self.baseband.holds(at + SPS) {
            if self.baseband.fit(at, Sync::Bert).plausible() {
                let best = self.baseband.peak(at, at + SPS - 1, Sync::Bert);
                let frame = self.decode(best, true);
                if plausible(&frame.contents) {
                    self.baseband.tune(frame.signal.offset_hz);
                    events.extend([Event::Start, Event::Frame(frame)]);
                    self.state = State::Track(best + FRAME);
                    return true;
                }
            }
            at += 1;
        }
        self.state = State::Search(at);
        false
    }

    fn track(&mut self, nominal: usize, events: &mut Vec<Event>) -> bool {
        if !self.baseband.holds(nominal + TRACK_WINDOW) {
            return false;
        }
        let (lo, hi) = (nominal.saturating_sub(TRACK_WINDOW), nominal + TRACK_WINDOW);
        let best = self.baseband.peak(lo, hi, Sync::Bert);
        let fit = self.baseband.fit(best, Sync::Bert);
        if fit.rho >= TRACK_THRESHOLD && fit.gain > 0.0 {
            let frame = self.decode(best, true);
            self.baseband.follow_carrier(frame.signal);
            events.extend(self.held.drain(..).map(Event::Frame));
            events.push(Event::Frame(frame));
            self.state = State::Track(best + FRAME);
            return true;
        }
        let eot = self.baseband.peak(lo, hi, Sync::Eot);
        let ended = self.baseband.fit(eot, Sync::Eot).plausible();
        if ended || self.held.len() + 1 >= MAX_MISSED {
            events.push(Event::End { timed_out: !ended });
            self.held.clear();
            self.baseband.tune(0.0);
            // If it was only lost, what is there now may already be good again.
            self.state = State::Search(nominal + SPS);
            return true;
        }
        let frame = self.decode(nominal, false);
        self.held.push(frame);
        self.state = State::Track(nominal + FRAME);
        true
    }

    fn decode(&mut self, at: usize, synced: bool) -> Frame {
        let fit = if synced {
            self.baseband.fit(at, Sync::Bert)
        } else {
            self.baseband.blind()
        };
        let (symbols, signal) = self.baseband.symbols(at, fit);
        let (contents, metric) = self.decoder.bert(&symbols);
        Frame {
            contents,
            metric,
            synced,
            signal,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The specification prints the first 32 bits.
    #[test]
    fn begins_as_the_specification_says() {
        let contents = Prbs9::default().contents();
        assert_eq!(contents[..4], 0x08C2_72ACu32.to_be_bytes());
    }

    #[test]
    fn every_piece_of_the_sequence_is_plausible_and_little_else() {
        let mut sequence = Prbs9::default();
        let mut damaged = 0;
        for _ in 0..511 {
            let contents = sequence.contents();
            assert!(plausible(&contents));
            // One bit in 16 is wrong.
            let some = std::array::from_fn(|i| contents[i] ^ ((i % 2) as u8) << (i % 8));
            damaged += u32::from(plausible(&some));
            assert!(!plausible(&contents.map(|b| !b)));
            assert!(!plausible(&std::array::from_fn(|i| contents[24 - i])));
        }
        assert_eq!(damaged, 511);
        let mut one = BertContents::default();
        assert!(!plausible(&one));
        one[7] = 1;
        assert!(!plausible(&one));
        assert!(!plausible(&[0x55; 25]));
        assert!(!plausible(&[0xFF; 25]));
    }

    #[test]
    fn a_dead_line_is_no_perfect_one() {
        let mut checker = Checker::default();
        for _ in 0..1000 {
            checker.push(false);
        }
        assert!(!checker.synced());
        let mut sequence = Prbs9::default();
        (0..100).for_each(|_| checker.push(sequence.bit()));
        assert!(checker.synced());
        // It dies.
        for _ in 0..1000 {
            checker.push(false);
        }
        assert!(!checker.synced());
        assert_eq!((checker.errors, checker.lost), (25, 1));
        assert!(checker.bits < 200, "{}", checker.bits);
        // It comes back, and is not lost again.
        let before = checker.bits;
        (0..1000).for_each(|_| checker.push(sequence.bit()));
        assert_eq!((checker.errors, checker.lost), (25, 1));
        assert!(checker.bits > before + 950);
    }

    #[test]
    fn missing_bits_that_are_known_are_no_errors() {
        let (mut checker, mut sequence) = (Checker::default(), Prbs9::default());
        checker.frame(&sequence.contents());
        sequence.contents();
        checker.restart();
        checker.frame(&sequence.contents());
        assert!(checker.synced());
        assert_eq!((checker.errors, checker.lost), (0, 0));
        assert!(checker.bits > 300, "{}", checker.bits);
    }
}
