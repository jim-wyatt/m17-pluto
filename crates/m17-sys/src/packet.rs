//! What is in a packet: the frames that carry it, its type and its text. See
//! "Packet Mode" in M17_spec 2.2.0.

use crate::{Error, Frame, PacketFrame, crc, packet_frame};

/// The type and the contents, without the CRC.
pub const MAX_BYTES: usize = MAX_FRAMES * FRAME_BYTES - 2;
pub const MAX_FRAMES: usize = 33;
const FRAME_BYTES: usize = 25;

/// The type of a text message.
pub const TEXT: u32 = 5;
/// The type of a packet for APRS.
pub const APRS: u32 = 2;

/// The frames for a packet of 1 to `MAX_BYTES` bytes. `None` for any other size.
pub fn frames(packet: &[u8]) -> Option<Vec<Frame>> {
    if !(1..=MAX_BYTES).contains(&packet.len()) {
        return None;
    }
    let mut bytes = packet.to_vec();
    bytes.extend(crc(packet).to_be_bytes());
    let count = bytes.len().div_ceil(FRAME_BYTES);
    let frame = |(i, chunk): (usize, &[u8])| -> Result<Frame, Error> {
        let mut data = [0; FRAME_BYTES];
        data[..chunk.len()].copy_from_slice(chunk);
        let last = i + 1 == count;
        // Both are below 32.
        packet_frame(&data, last, if last { chunk.len() } else { i } as u8)
    };
    let frames = bytes.chunks(FRAME_BYTES).enumerate().map(frame);
    frames.collect::<Result<_, _>>().ok()
}

/// Puts a packet together from its frames, in the order they were sent.
#[derive(Debug, Clone, Default)]
pub struct Assembler {
    bytes: Vec<u8>,
    frames: usize,
    /// Something is missing or wrong, so that no packet can come of it.
    broken: bool,
}

impl Assembler {
    /// Follows the frames of a packet that is not wanted.
    pub fn discard() -> Self {
        Assembler {
            broken: true,
            ..Self::default()
        }
    }

    /// The packet, if this frame completes it and its CRC is right. One that is
    /// lost has to be pushed too, as whatever was received in its place.
    pub fn push(&mut self, frame: &PacketFrame) -> Option<Vec<u8>> {
        let number = self.frames;
        self.frames = number.saturating_add(1);
        let counter = usize::from(frame.counter);
        // The last one says how much of it counts, and all others their number.
        let used = if frame.last { counter } else { FRAME_BYTES };
        let right = if frame.last {
            (1..=FRAME_BYTES).contains(&used) && number < MAX_FRAMES
        } else {
            counter == number
        };
        self.broken |= !right;
        if self.broken {
            return None;
        }
        self.bytes.extend_from_slice(&frame.data[..used]);
        if !frame.last {
            return None;
        }
        // Even if there is more: the end of it was here, or this frame is wrong.
        self.broken = true;
        let mut packet = std::mem::take(&mut self.bytes);
        if packet.len() <= 2 || crc(&packet) != 0 {
            return None;
        }
        packet.truncate(packet.len() - 2);
        Some(packet)
    }
}

/// The type of a packet, and the contents after it. `None` if the type is not
/// written as the specification says. It is written as UTF-8 writes a character,
/// but may be any number below 2^21, so `str::from_utf8` will not do.
pub fn split(packet: &[u8]) -> Option<(u32, &[u8])> {
    let first = *packet.first()?;
    let (len, bits) = match first {
        0x00..=0x7F => (1, first),
        0xC0..=0xDF => (2, first & 0x1F),
        0xE0..=0xEF => (3, first & 0x0F),
        0xF0..=0xF7 => (4, first & 0x07),
        _ => return None,
    };
    let (head, contents) = packet.split_at_checked(len)?;
    let mut value = u32::from(bits);
    for byte in &head[1..] {
        if byte & 0xC0 != 0x80 {
            return None;
        }
        value = value << 6 | u32::from(byte & 0x3F);
    }
    // Only the shortest way to write a number is right.
    (type_bytes(value)?.len() == len).then_some((value, contents))
}

/// How a type is written. `None` from 2^21.
pub fn type_bytes(value: u32) -> Option<Vec<u8>> {
    let part = |shift: u32| 0x80 | (value >> shift & 0x3F) as u8;
    Some(match value {
        0..0x80 => vec![value as u8],
        0x80..0x800 => vec![0xC0 | (value >> 6) as u8, part(0)],
        0x800..0x1_0000 => vec![0xE0 | (value >> 12) as u8, part(6), part(0)],
        0x1_0000..0x20_0000 => {
            vec![0xF0 | (value >> 18) as u8, part(12), part(6), part(0)]
        }
        _ => return None,
    })
}

/// What a packet is, for people: its size and its type.
pub fn describe(packet: &[u8]) -> String {
    format!("{} bytes, {}", packet.len(), kind(packet))
}

/// What is in a packet, by its type. The names are the specification's.
pub fn kind(packet: &[u8]) -> String {
    match split(packet) {
        Some((0, _)) => "raw data".into(),
        Some((1, _)) => "AX.25".into(),
        Some((APRS, _)) => "APRS".into(),
        Some((3, _)) => "6LoWPAN".into(),
        Some((4, _)) => "IPv4".into(),
        Some((TEXT, _)) => "a text message".into(),
        Some((6, _)) => "Winlink".into(),
        Some((other, _)) => format!("type {other}"),
        None => "no valid type".into(),
    }
}

/// The text of a text message, up to the zero that ends it. It comes from a
/// stranger and may hold any character: escape it before it is shown. `None` if
/// it is another type, or not UTF-8.
pub fn text(packet: &[u8]) -> Option<&str> {
    let (TEXT, contents) = split(packet)? else {
        return None;
    };
    std::str::from_utf8(contents.split(|b| *b == 0).next()?).ok()
}

/// A packet with a text message. `None` if it is too long or has a zero in it.
pub fn text_message(text: &str) -> Option<Vec<u8>> {
    let mut packet = type_bytes(TEXT)?;
    packet.extend(text.bytes());
    packet.push(0);
    (packet.len() <= MAX_BYTES && !text.contains('\0')).then_some(packet)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn frame(first: u8, last: bool, counter: u8) -> PacketFrame {
        PacketFrame {
            data: [first; 25],
            last,
            counter,
            metric: 0,
        }
    }

    /// The frames that `frames` makes, before they are coded.
    fn plain(packet: &[u8]) -> Vec<PacketFrame> {
        let mut bytes = packet.to_vec();
        bytes.extend(crc(packet).to_be_bytes());
        let count = bytes.len().div_ceil(25);
        let chunks = bytes.chunks(25).enumerate();
        chunks
            .map(|(i, chunk)| {
                let last = i + 1 == count;
                let mut frame = frame(0, last, if last { chunk.len() } else { i } as u8);
                frame.data[..chunk.len()].copy_from_slice(chunk);
                frame
            })
            .collect()
    }

    fn assemble(frames: &[PacketFrame]) -> Vec<Vec<u8>> {
        let mut assembler = Assembler::default();
        frames.iter().filter_map(|f| assembler.push(f)).collect()
    }

    #[test]
    fn every_size_goes_there_and_back() {
        for len in 1..=MAX_BYTES {
            let packet: Vec<u8> = (0..len).map(|i| (i * 7 + len) as u8).collect();
            let plain = plain(&packet);
            assert_eq!(assemble(&plain), std::slice::from_ref(&packet), "{len}");
            assert_eq!(frames(&packet).unwrap().len(), plain.len());
        }
        assert_eq!(frames(&[0; MAX_BYTES]).unwrap().len(), MAX_FRAMES);
        assert!(frames(&[]).is_none() && frames(&[0; MAX_BYTES + 1]).is_none());
    }

    #[test]
    fn nothing_comes_of_a_damaged_packet() {
        let right = plain(&[0x42; 90]);
        let nothing: [Vec<u8>; 0] = [];
        for i in 0..right.len() {
            let mut frames = right.clone();
            frames.remove(i);
            assert_eq!(assemble(&frames), nothing, "without {i}");
            let mut frames = right.clone();
            frames.insert(i, right[i]);
            // After the end it is too late to do harm.
            let end = i + 1 == right.len();
            assert_eq!(assemble(&frames).len(), usize::from(end), "{i} twice");
            let mut frames = right.clone();
            frames[i].data[3] ^= 1;
            assert_eq!(assemble(&frames), nothing, "a wrong bit in {i}");
            let mut frames = right.clone();
            frames[i].counter ^= 1;
            assert_eq!(assemble(&frames), nothing, "a wrong counter in {i}");
        }
        let mut swapped = right.clone();
        swapped.swap(0, 1);
        assert_eq!(assemble(&swapped), nothing);
        let mut discard = Assembler::discard();
        assert!(right.iter().all(|f| discard.push(f).is_none()));
    }

    #[test]
    fn absurd_frames_do_no_harm() {
        for counter in 0..=255 {
            assert_eq!(Assembler::default().push(&frame(0, true, counter)), None);
        }
        // Its two bytes are only a CRC, and a right one.
        let mut empty = frame(0, true, 2);
        empty.data[..2].copy_from_slice(&crc(&[]).to_be_bytes());
        assert_eq!(Assembler::default().push(&empty), None);
        // Frames without an end.
        let mut assembler = Assembler::default();
        for i in 0..1000u32 {
            assert_eq!(assembler.push(&frame(1, false, (i % 32) as u8)), None);
        }
        assert!(assembler.bytes.len() <= 32 * 25);
    }

    #[test]
    fn types_and_texts() {
        assert_eq!(split(b"\x05Hi\0"), Some((TEXT, &b"Hi\0"[..])));
        assert_eq!(text(b"\x05Hi\0"), Some("Hi"));
        assert_eq!(text(b"\x05Hi\0there\0"), Some("Hi"));
        assert_eq!(text(b"\x05Hi"), Some("Hi"));
        assert_eq!(text(b"\x05"), Some(""));
        assert_eq!(text(b"\x05\xFF\0"), None);
        assert_eq!(text(b"\x02Hi\0"), None);
        assert_eq!(text(b""), None);
        assert_eq!(text_message("73 \u{e9}").unwrap(), b"\x0573 \xC3\xA9\0");
        assert_eq!(text_message("a\0b"), None);
        assert_eq!(text_message(&"x".repeat(821)).unwrap().len(), MAX_BYTES);
        assert_eq!(text_message(&"x".repeat(822)), None);
        assert_eq!(describe(b"\x05Hi\0"), "4 bytes, a text message");
        assert_eq!(describe(b"\x02Hi"), "3 bytes, APRS");
        assert_eq!(describe(b"\x07Hi"), "3 bytes, type 7");
        assert_eq!(describe(b"\xFF"), "1 bytes, no valid type");
        assert_eq!(type_bytes(1 << 21), None);
        for value in (0..1 << 21).step_by(37) {
            let bytes = type_bytes(value).unwrap();
            assert_eq!(split(&bytes), Some((value, &[][..])));
        }
    }
}
