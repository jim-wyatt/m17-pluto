//! Reflector to output: turns frames that arrive unevenly, out of order or not
//! at all into one step every 40 ms.

use m17_net::packet::{LAST_FRAME, StreamPacket};
use m17_sys::Lsf;
use std::{
    collections::{BTreeMap, VecDeque},
    time::{Duration, Instant},
};

pub const FRAME_PERIOD: Duration = Duration::from_millis(40);
/// Streams waiting their turn. More would mean something is wrong.
const MAX_STREAMS: usize = 4;
/// How long before its time a frame may come, on top of the delay. Real ones come
/// every 40 ms. Without a limit, a few packets with frame numbers far apart would
/// keep everybody else waiting for many minutes.
const MAX_EARLY: Duration = Duration::from_secs(5);
/// Frames in a row that come too late before the rest is played later.
const MAX_LATE: u32 = 5;
/// How far a stream may fall behind because the channel is busy, now or during the
/// streams before it. Then it plays unheard, and the rest goes out when the channel
/// is clear.
const MAX_HOLD: Duration = Duration::from_secs(2);
/// Look again after this long.
const HOLD_STEP: Duration = Duration::from_millis(5);
/// A stream without a frame for this long is over, in case nobody says so.
const SILENT: Duration = Duration::from_secs(3);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Step {
    Start(Lsf),
    /// `None` if the frame is missing.
    Frame(Option<StreamPacket>),
    End,
}

struct Stream {
    id: u16,
    /// When the frame with index 0 is due. That is the first one to arrive;
    /// earlier ones that it overtook have negative indices.
    zero: Instant,
    /// Number of frame 0.
    base: u16,
    /// By index.
    frames: BTreeMap<i32, StreamPacket>,
    /// Index of the next frame to play, once playing.
    next: Option<i32>,
    last: Option<i32>,
    /// Frames in a row that came too late.
    late: u32,
    /// How far it is behind for want of a clear channel.
    held: Duration,
    /// When the latest frame arrived.
    fed: Instant,
    /// Nothing more will come.
    closed: bool,
}

impl Stream {
    fn due(&self, index: i32) -> Instant {
        if index >= 0 {
            self.zero + FRAME_PERIOD * index as u32
        } else {
            // Not before the clock's own zero, just after a boot.
            self.zero
                .checked_sub(FRAME_PERIOD * index.unsigned_abs())
                .unwrap_or(self.zero)
        }
    }
}

pub struct Playout {
    delay: Duration,
    /// The first one plays.
    streams: VecDeque<Stream>,
    refused: u64,
}

impl Playout {
    pub fn new(delay: Duration) -> Self {
        Playout {
            delay,
            streams: VecDeque::new(),
            refused: 0,
        }
    }

    /// Frames that came after their time, or long before it.
    pub fn refused(&self) -> u64 {
        self.refused
    }

    pub fn push(&mut self, now: Instant, packet: StreamPacket) {
        let number = packet.frame_number & !LAST_FRAME;
        let position = self
            .streams
            .iter()
            .position(|s| s.id == packet.stream_id && !s.closed);
        let stream = match position {
            Some(i) => &mut self.streams[i],
            None => {
                if self.streams.len() == MAX_STREAMS {
                    self.refused += 1;
                    return;
                }
                self.streams.push_back(Stream {
                    id: packet.stream_id,
                    zero: now + self.delay,
                    base: number,
                    frames: BTreeMap::new(),
                    next: None,
                    last: None,
                    late: 0,
                    held: Duration::ZERO,
                    fed: now,
                    closed: false,
                });
                self.streams.back_mut().unwrap()
            }
        };
        stream.fed = now;
        // Numbers are 15 bits and wrap. The client only lets through what is
        // near the newest one, so follow that rather than frame 0.
        let near = stream
            .frames
            .last_key_value()
            .map(|(i, _)| *i)
            .or(stream.next)
            .unwrap_or(0);
        let near_number = i32::from(stream.base) + near;
        let step = (i32::from(number) - near_number).rem_euclid(0x8000);
        let mut index = near + if step < 0x4000 { step } else { step - 0x8000 };
        let due = stream.due(index);
        let late = stream.next.is_some_and(|next| index < next) || due < now;
        stream.late = if late { stream.late + 1 } else { 0 };
        if stream.late >= MAX_LATE
            && let Some(next) = stream.next
            && stream.frames.is_empty()
            && stream.last.is_none()
        {
            // The network has become slower. Go on from here with the full
            // delay again; until then the missing frames keep the pace.
            let wait = (now + self.delay).saturating_duration_since(stream.due(next));
            index = next + wait.as_millis().div_ceil(FRAME_PERIOD.as_millis()) as i32;
            stream.base = (i32::from(number) - index).rem_euclid(0x8000) as u16;
            stream.late = 0;
        } else if late || due > now + self.delay + MAX_EARLY {
            self.refused += 1;
            // The end still matters.
            if packet.is_last() {
                stream.closed = true;
            }
            return;
        }
        if packet.is_last() {
            stream.last = Some(index);
        }
        stream.frames.insert(index, packet);
    }

    /// The stream ended, or its sender went silent.
    pub fn close(&mut self, stream_id: u16) {
        for stream in self.streams.iter_mut().filter(|s| s.id == stream_id) {
            stream.closed = true;
        }
    }

    pub fn next_due(&self) -> Option<Instant> {
        let stream = self.streams.front()?;
        let index = stream
            .next
            .or(stream.frames.first_key_value().map(|(i, _)| *i))
            .unwrap_or(0);
        Some(stream.due(index))
    }

    /// The channel is busy: a stream that has not started yet waits a little, so
    /// that its beginning is not lost. Call it before `poll`.
    pub fn hold(&mut self, now: Instant) {
        let Some(due) = self.next_due().filter(|due| *due <= now) else {
            return;
        };
        let stream = self.streams.front_mut().unwrap();
        let wait = now - due + HOLD_STEP;
        if stream.next.is_none() && stream.held + wait <= MAX_HOLD {
            stream.held += wait;
            stream.zero += wait;
        }
    }

    /// The next stream arrived while the one before it was playing. It must not
    /// play in a hurry now, so it plays later. What would then be more than
    /// `MAX_HOLD` behind is lost.
    fn shift_next(&mut self, now: Instant) {
        while let Some(stream) = self.streams.front_mut()
            && let Some((&first, _)) = stream.frames.first_key_value()
        {
            let late = now.saturating_duration_since(stream.due(first));
            let shift = late.min(MAX_HOLD.saturating_sub(stream.held));
            stream.zero += shift;
            stream.held += shift;
            while let Some((&first, _)) = stream.frames.first_key_value()
                && stream.due(first) < now
            {
                stream.frames.pop_first();
            }
            if !stream.frames.is_empty() {
                break;
            }
            // If there is more to come, it is a new stream.
            self.streams.pop_front();
        }
    }

    /// What is due by `now`, up to the end of a stream. The next one waits for
    /// another call, as `hold` has to come first.
    pub fn poll(&mut self, now: Instant, out: &mut Vec<Step>) {
        for stream in &mut self.streams {
            stream.closed |= now >= stream.fed + SILENT;
        }
        while let Some(due) = self.next_due()
            && due <= now
        {
            let stream = self.streams.front_mut().unwrap();
            let first = stream.frames.first_key_value().map(|(i, _)| *i);
            if stream.next.is_none()
                && let Some(packet) = stream.frames.first_entry()
            {
                out.push(Step::Start(packet.get().lsf));
            }
            let index = stream.next.or(first).unwrap_or(0);
            // Without an end marker, stop at the last frame that came.
            let ended = stream.frames.is_empty() && stream.closed;
            if !ended {
                out.push(Step::Frame(stream.frames.remove(&index)));
                stream.next = Some(index + 1);
            }
            if ended || stream.last == Some(index) {
                if stream.next.is_some() {
                    out.push(Step::End);
                }
                self.streams.pop_front();
                self.shift_next(now);
                break;
            }
        }
    }
}
