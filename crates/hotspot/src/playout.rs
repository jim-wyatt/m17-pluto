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
                    closed: false,
                });
                self.streams.back_mut().unwrap()
            }
        };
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
        let index = near + if step < 0x4000 { step } else { step - 0x8000 };
        let due = stream.due(index);
        if stream.next.is_some_and(|next| index < next)
            || due < now
            || due > now + self.delay + MAX_EARLY
        {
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

    /// Everything due by `now`.
    pub fn poll(&mut self, now: Instant, out: &mut Vec<Step>) {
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
                // One that arrived meanwhile must not play in a hurry.
                if let Some(next) = self.streams.front_mut()
                    && let Some((&first, _)) = next.frames.first_key_value()
                {
                    let late = now.saturating_duration_since(next.due(first));
                    next.zero += late;
                }
            }
        }
    }
}
