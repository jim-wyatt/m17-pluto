//! Datagrams between a reflector and its clients.

use m17_sys::{LSF_BYTES, Lsf, crc};

pub const STREAM_BYTES: usize = 54;
const LSD_BYTES: usize = LSF_BYTES - 2;
/// Set in the frame number of a stream's last frame.
pub const LAST_FRAME: u16 = 0x8000;

/// One 40 ms voice frame.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct StreamPacket {
    /// Same for all frames of a transmission, different for the next one.
    pub stream_id: u16,
    pub lsf: Lsf,
    /// With `LAST_FRAME` in bit 15.
    pub frame_number: u16,
    pub payload: [u8; 16],
}

impl StreamPacket {
    pub fn is_last(&self) -> bool {
        self.frame_number & LAST_FRAME != 0
    }

    pub fn to_bytes(&self) -> [u8; STREAM_BYTES] {
        let mut b = [0; STREAM_BYTES];
        b[..4].copy_from_slice(b"M17 ");
        b[4..6].copy_from_slice(&self.stream_id.to_be_bytes());
        b[6..34].copy_from_slice(&self.lsf.0[..LSD_BYTES]);
        b[34..36].copy_from_slice(&self.frame_number.to_be_bytes());
        b[36..52].copy_from_slice(&self.payload);
        let sum = crc(&b[..52]);
        b[52..].copy_from_slice(&sum.to_be_bytes());
        b
    }

    /// `None` unless it is a whole, undamaged stream frame. Reflectors forward
    /// frames without checking the CRC.
    pub fn parse(b: &[u8]) -> Option<Self> {
        let b: &[u8; STREAM_BYTES] = b.try_into().ok()?;
        if &b[..4] != b"M17 " || crc(b) != 0 {
            return None;
        }
        let packet = StreamPacket {
            stream_id: u16::from_be_bytes([b[4], b[5]]),
            lsf: Lsf::from_lsd(b[6..34].try_into().unwrap()),
            frame_number: u16::from_be_bytes([b[34], b[35]]),
            payload: b[36..52].try_into().unwrap(),
        };
        // Bit 0 of TYPE tells a stream from a packet.
        (packet.lsf.type_field() & 1 == 1).then_some(packet)
    }
}

/// Whether this frame of a signed stream holds the signature or what it needs, and
/// no voice. They come last: 7FFB, 7FFC, 7FFD, 7FFE and FFFF, whatever the number
/// before. See "Digital Signatures" in M17_spec 2.2.0.
pub fn is_signature(lsf: &Lsf, frame_number: u16) -> bool {
    const SIGNED: u16 = 1 << 11;
    lsf.type_field() & SIGNED != 0 && matches!(frame_number, 0x7FFB..=0x7FFE | 0xFFFF)
}

/// What a reflector sends to a client.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FromReflector {
    /// The link is accepted.
    Ackn,
    /// The link is refused.
    Nack,
    /// Keep-alive, to be answered.
    Ping,
    /// The reflector dropped the link.
    Disc,
    /// The reflector confirms our own DISC.
    DiscAck,
    Stream(StreamPacket),
}

impl FromReflector {
    pub fn parse(b: &[u8]) -> Option<Self> {
        Some(match (b.get(..4)?, b.len()) {
            (b"ACKN", 4) => Self::Ackn,
            (b"NACK", 4 | 10) => Self::Nack,
            (b"PING" | b"PONG", 10) => Self::Ping,
            (b"DISC", 10) => Self::Disc,
            (b"DISC", 4) => Self::DiscAck,
            (b"M17 ", _) => Self::Stream(StreamPacket::parse(b)?),
            _ => return None,
        })
    }
}

/// CONN, or LSTN for a link that only listens.
pub fn conn(address: &[u8; 6], module: u8, listen_only: bool) -> [u8; 11] {
    let mut b = [0; 11];
    b[..4].copy_from_slice(if listen_only { b"LSTN" } else { b"CONN" });
    b[4..10].copy_from_slice(address);
    b[10] = module;
    b
}

pub fn pong(address: &[u8; 6]) -> [u8; 10] {
    with_address(b"PONG", address)
}

pub fn disc(address: &[u8; 6]) -> [u8; 10] {
    with_address(b"DISC", address)
}

pub(crate) fn with_address(magic: &[u8; 4], address: &[u8; 6]) -> [u8; 10] {
    let mut b = [0; 10];
    b[..4].copy_from_slice(magic);
    b[4..].copy_from_slice(address);
    b
}
