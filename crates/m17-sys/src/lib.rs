//! Bindings to libm17, plus the safe wrapper the rest of the workspace uses.
//!
//! All `unsafe` for libm17 lives here. The wrapper only calls the `_ctx`
//! decoders, because the plain ones share a global and are not reentrant.

/// Raw bindgen output.
#[allow(
    non_camel_case_types,
    non_upper_case_globals,
    non_snake_case,
    dead_code,
    clippy::all
)]
pub mod ffi {
    include!(concat!(env!("OUT_DIR"), "/bindings.rs"));
}

pub mod meta;
pub mod packet;

use std::ffi::{CStr, CString};

pub const SYNC_SYMBOLS: usize = ffi::SYM_PER_SWD as usize;
pub const PAYLOAD_SYMBOLS: usize = ffi::SYM_PER_PLD as usize;
pub const FRAME_SYMBOLS: usize = ffi::SYM_PER_FRA as usize;
pub const LSF_BYTES: usize = 30;

/// TYPE field for a plain, unencrypted Codec2 3200 voice stream on CAN 0.
pub const TYPE_VOICE_STREAM: u16 = (ffi::M17_TYPE_STREAM | ffi::M17_TYPE_VOICE) as u16;
/// In the TYPE field: a stream, not a packet.
pub const TYPE_STREAM: u16 = ffi::M17_TYPE_STREAM as u16;
/// Voice, alone or next to data.
pub const TYPE_VOICE: u16 = ffi::M17_TYPE_VOICE as u16;
/// Data, alone or next to voice.
pub const TYPE_DATA: u16 = ffi::M17_TYPE_DATA as u16;
/// None of these bits is set without encryption.
pub const TYPE_ENCRYPTION: u16 = (ffi::M17_TYPE_ENCR_SCRAM | ffi::M17_TYPE_ENCR_AES) as u16;
/// What META holds, if there is no encryption. Otherwise the length of the key.
pub const TYPE_META: u16 = TYPE_META_CALLSIGNS | TYPE_META_POSITION;
/// META holds a position, if there is no encryption. It holds text if neither bit is set.
pub const TYPE_META_POSITION: u16 = ffi::M17_TYPE_META_POSITION as u16;
/// META holds extended callsign data, if there is no encryption.
pub const TYPE_META_CALLSIGNS: u16 = ffi::M17_TYPE_META_EXT_CALL as u16;
/// The stream ends with a digital signature.
pub const TYPE_SIGNED: u16 = ffi::M17_TYPE_SIGNED as u16;

pub type Frame = [i8; FRAME_SYMBOLS];
/// Bits in a frame of a bit error rate test.
pub const BERT_BITS: usize = 197;
/// Those bits, the first one highest, and three zeros.
pub type BertContents = [u8; 25];
pub type PayloadSymbols = [f32; PAYLOAD_SYMBOLS];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Error {
    /// A callsign cannot be encoded, or the source is a hash address or the
    /// broadcast address.
    Callsign,
    /// The LICH counter is above 5.
    LichCounter,
    /// The counter of a packet frame is above 31.
    PacketCounter,
}

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Error::Callsign => "callsign cannot be encoded",
            Error::LichCounter => "LICH counter out of range",
            Error::PacketCounter => "packet frame counter out of range",
        })
    }
}

impl std::error::Error for Error {}

/// Link Setup Frame contents in transmission order, CRC included.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Lsf(pub [u8; LSF_BYTES]);

impl Lsf {
    pub fn new(src: &str, dst: &str, type_field: u16) -> Result<Self, Error> {
        let src = CString::new(src).map_err(|_| Error::Callsign)?;
        let dst = CString::new(dst).map_err(|_| Error::Callsign)?;
        let mut raw = Lsf([0; LSF_BYTES]).to_raw();
        // SAFETY: `raw` is a valid lsf_t, both strings are NUL-terminated and
        // outlive the call, and a NULL META pointer is documented as "zero".
        let ret = unsafe {
            ffi::set_LSF(
                &mut raw,
                src.as_ptr(),
                dst.as_ptr(),
                type_field,
                std::ptr::null(),
            )
        };
        // libm17 accepts the broadcast address as a source.
        if ret == 0 && raw.src != [0xFF; 6] {
            Ok(Self::from_raw(&raw))
        } else {
            Err(Error::Callsign)
        }
    }

    /// From everything but the CRC, which is how reflectors carry it.
    pub fn from_lsd(lsd: &[u8; LSF_BYTES - 2]) -> Self {
        let mut b = [0; LSF_BYTES];
        b[..LSF_BYTES - 2].copy_from_slice(lsd);
        b[LSF_BYTES - 2..].copy_from_slice(&crc(lsd).to_be_bytes());
        Lsf(b)
    }

    /// The same for somebody else.
    pub fn with_dst(&self, dst: &[u8; 6]) -> Self {
        let mut lsd = [0; LSF_BYTES - 2];
        lsd.copy_from_slice(&self.0[..LSF_BYTES - 2]);
        lsd[..6].copy_from_slice(dst);
        Self::from_lsd(&lsd)
    }

    pub fn crc_ok(&self) -> bool {
        crc(&self.0) == 0
    }

    pub fn dst(&self) -> String {
        callsign(self.0[0..6].try_into().unwrap())
    }

    pub fn src(&self) -> String {
        callsign(self.0[6..12].try_into().unwrap())
    }

    pub fn type_field(&self) -> u16 {
        u16::from_be_bytes([self.0[12], self.0[13]])
    }

    fn to_raw(self) -> ffi::lsf_t {
        let b = &self.0;
        ffi::lsf_t {
            dst: b[0..6].try_into().unwrap(),
            src: b[6..12].try_into().unwrap(),
            type_: b[12..14].try_into().unwrap(),
            meta: b[14..28].try_into().unwrap(),
            crc: b[28..30].try_into().unwrap(),
        }
    }

    fn from_raw(raw: &ffi::lsf_t) -> Self {
        let mut b = [0; LSF_BYTES];
        b[0..6].copy_from_slice(&raw.dst);
        b[6..12].copy_from_slice(&raw.src);
        b[12..14].copy_from_slice(&raw.type_);
        b[14..28].copy_from_slice(&raw.meta);
        b[28..30].copy_from_slice(&raw.crc);
        Lsf(b)
    }
}

/// Encode the callsign of a station that sends. Hash addresses and the
/// broadcast address are errors.
pub fn address(callsign: &str) -> Result<[u8; 6], Error> {
    let lsf = Lsf::new(callsign, "@ALL", 0)?;
    Ok(lsf.0[6..12].try_into().unwrap())
}

/// Decode a 6-byte address. Reserved addresses give an empty string.
pub fn callsign(addr: &[u8; 6]) -> String {
    let mut out = [0; 16];
    // SAFETY: the decoder writes at most 10 bytes (9 characters and a NUL) for
    // any 48-bit input, and `out` holds 16.
    unsafe { ffi::decode_callsign_bytes(out.as_mut_ptr(), addr.as_ptr()) };
    // SAFETY: the decoder always NUL-terminates within the buffer.
    unsafe { CStr::from_ptr(out.as_ptr()) }
        .to_string_lossy()
        .into_owned()
}

/// M17 CRC. Zero over data that includes its own CRC.
pub fn crc(data: &[u8]) -> u16 {
    let len = u16::try_from(data.len()).expect("CRC input longer than 65535 bytes");
    // SAFETY: the pointer is valid for `len` bytes.
    unsafe { ffi::CRC_M17(data.as_ptr(), len) }
}

pub fn preamble() -> Frame {
    let (mut out, mut n) = ([0; FRAME_SYMBOLS], 0);
    // SAFETY: writes exactly FRAME_SYMBOLS symbols starting at index 0.
    unsafe { ffi::gen_preamble_i8(out.as_mut_ptr(), &mut n, ffi::pream_t_PREAM_LSF) };
    out
}

/// The preamble of a bit error rate test.
pub fn bert_preamble() -> Frame {
    let (mut out, mut n) = ([0; FRAME_SYMBOLS], 0);
    // SAFETY: writes exactly FRAME_SYMBOLS symbols starting at index 0.
    unsafe { ffi::gen_preamble_i8(out.as_mut_ptr(), &mut n, ffi::pream_t_PREAM_BERT) };
    out
}

pub fn eot() -> Frame {
    let (mut out, mut n) = ([0; FRAME_SYMBOLS], 0);
    // SAFETY: writes exactly FRAME_SYMBOLS symbols starting at index 0.
    unsafe { ffi::gen_eot_i8(out.as_mut_ptr(), &mut n) };
    out
}

fn frame(
    kind: ffi::frame_t,
    data: &[u8; 26],
    lsf: &Lsf,
    lich: u8,
    frame_number: u16,
) -> Result<Frame, Error> {
    let raw = lsf.to_raw();
    let mut out = [0; FRAME_SYMBOLS];
    // SAFETY: only called for LSF frames, which ignore `data`, stream frames,
    // which read 16 bytes of it, packet frames, which read all 26, and frames of a
    // bit error rate test, which read 25. `out` holds a whole frame.
    let ret = unsafe {
        ffi::gen_frame_i8(
            out.as_mut_ptr(),
            data.as_ptr(),
            kind,
            &raw,
            lich,
            frame_number,
        )
    };
    if ret == 0 {
        Ok(out)
    } else {
        Err(Error::LichCounter)
    }
}

pub fn lsf_frame(lsf: &Lsf) -> Frame {
    frame(ffi::frame_t_FRAME_LSF, &[0; 26], lsf, 0, 0).expect("an LSF frame has no LICH counter")
}

/// `frame_number` carries the end-of-stream flag in bit 15.
pub fn stream_frame(
    payload: &[u8; 16],
    lsf: &Lsf,
    lich: u8,
    frame_number: u16,
) -> Result<Frame, Error> {
    let mut data = [0; 26];
    data[..16].copy_from_slice(payload);
    frame(ffi::frame_t_FRAME_STR, &data, lsf, lich, frame_number)
}

/// `counter` is the number of the frame, or in the last one how many bytes of
/// `data` count.
pub fn packet_frame(data: &[u8; 25], last: bool, counter: u8) -> Result<Frame, Error> {
    if counter > 31 {
        return Err(Error::PacketCounter);
    }
    let mut bytes = [0; 26];
    bytes[..25].copy_from_slice(data);
    bytes[25] = u8::from(last) << 7 | counter << 2;
    let lsf = Lsf([0; LSF_BYTES]);
    frame(ffi::frame_t_FRAME_PKT, &bytes, &lsf, 0, 0)
}

/// A frame of a bit error rate test, with the first `BERT_BITS` bits of `contents`.
pub fn bert_frame(contents: &BertContents) -> Frame {
    let mut data = [0; 26];
    data[..25].copy_from_slice(contents);
    let lsf = Lsf([0; LSF_BYTES]);
    frame(ffi::frame_t_FRAME_BERT, &data, &lsf, 0, 0).expect("such a frame has no LICH counter")
}

pub fn lsf_sync() -> [i8; SYNC_SYMBOLS] {
    // SAFETY: immutable constant array in libm17.
    unsafe { ffi::lsf_sync_symbols }
}

pub fn stream_sync() -> [i8; SYNC_SYMBOLS] {
    // SAFETY: immutable constant array in libm17.
    unsafe { ffi::str_sync_symbols }
}

pub fn packet_sync() -> [i8; SYNC_SYMBOLS] {
    // SAFETY: immutable constant array in libm17.
    unsafe { ffi::pkt_sync_symbols }
}

pub fn bert_sync() -> [i8; SYNC_SYMBOLS] {
    let (mut out, mut n) = ([0; SYNC_SYMBOLS], 0);
    // SAFETY: the sync word is an immutable constant in libm17, and exactly
    // SYNC_SYMBOLS symbols are written starting at index 0.
    unsafe { ffi::gen_syncword_i8(out.as_mut_ptr(), &mut n, ffi::SYNC_BER) };
    out
}

pub fn eot_sync() -> [i8; SYNC_SYMBOLS] {
    // SAFETY: immutable constant array in libm17.
    unsafe { ffi::eot_symbols }
}

/// Root-raised-cosine taps for 48 kHz (10 samples/symbol), gain sqrt(10).
pub fn rrc_taps_48k() -> [f32; 81] {
    // SAFETY: immutable constant array in libm17.
    unsafe { ffi::rrc_taps_10 }
}

/// A decoded stream frame.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct StreamFrame {
    /// Frame number with the end-of-stream flag still in bit 15.
    pub frame_number: u16,
    pub payload: [u8; 16],
    /// LICH counter (0..=5) and chunk, if the Golay words were correctable.
    pub lich: Option<(u8, [u8; 5])>,
    /// Viterbi metric: about 0xFFFF per corrected hard bit error.
    pub metric: u32,
}

/// A decoded packet frame.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PacketFrame {
    pub data: [u8; 25],
    pub last: bool,
    /// Number of the frame, or in the last one how many bytes of `data` count.
    /// Up to 31, whatever was received.
    pub counter: u8,
    /// Viterbi metric, as in `StreamFrame`.
    pub metric: u32,
}

/// Soft-decision decoder with its own Viterbi state.
pub struct Decoder(Box<ffi::viterbi_ctx>);

impl Default for Decoder {
    fn default() -> Self {
        // SAFETY: viterbi_ctx is plain integers, for which zero is valid.
        // Every decode resets it before use.
        Decoder(Box::new(unsafe { std::mem::zeroed() }))
    }
}

impl Decoder {
    /// Symbols must be normalised to -3, -1, +1, +3. Check `Lsf::crc_ok`.
    pub fn lsf(&mut self, symbols: &PayloadSymbols) -> (Lsf, u32) {
        let mut raw = Lsf([0; LSF_BYTES]).to_raw();
        // SAFETY: context and output are valid and exclusive, and the input
        // has the 184 symbols the decoder reads.
        let metric = unsafe { ffi::decode_LSF_ctx(&mut *self.0, &mut raw, symbols.as_ptr()) };
        (Lsf::from_raw(&raw), metric)
    }

    pub fn stream(&mut self, symbols: &PayloadSymbols) -> StreamFrame {
        let (mut payload, mut lich) = ([0; 16], [0; 5]);
        let (mut frame_number, mut count) = (0, 0);
        // SAFETY: as above; every output buffer has the size m17.h declares.
        let metric = unsafe {
            ffi::decode_str_frame_ctx(
                &mut *self.0,
                payload.as_mut_ptr(),
                lich.as_mut_ptr(),
                &mut frame_number,
                &mut count,
                symbols.as_ptr(),
            )
        };
        StreamFrame {
            frame_number,
            payload,
            lich: (count <= 5).then_some((count, lich)),
            metric,
        }
    }

    /// The frame has no checksum of its own, only the whole packet does.
    pub fn packet(&mut self, symbols: &PayloadSymbols) -> PacketFrame {
        let mut data = [0; 25];
        let (mut last, mut counter) = (0, 0);
        // SAFETY: as above; `data` has the 25 bytes m17.h declares.
        let metric = unsafe {
            ffi::decode_pkt_frame_ctx(
                &mut *self.0,
                data.as_mut_ptr(),
                &mut last,
                &mut counter,
                symbols.as_ptr(),
            )
        };
        PacketFrame {
            data,
            last: last != 0,
            counter,
            metric,
        }
    }
}

impl Decoder {
    /// A frame of a bit error rate test, and its Viterbi metric. libm17 encodes
    /// these but has no function to decode one.
    pub fn bert(&mut self, symbols: &PayloadSymbols) -> (BertContents, u32) {
        let mut soft = [0; 2 * PAYLOAD_SYMBOLS];
        // As in libm17's own decoders: the first byte is there to flush.
        let mut bytes = [0; 1 + 25];
        // SAFETY: `soft` has the two soft bits per symbol that m17.h declares and
        // the second call reads. The pattern is an immutable constant array, given
        // with its length. 368 bits make 201 steps with it, so the output takes 205
        // bits, which is 26 bytes. The context is valid and exclusive.
        let metric = unsafe {
            ffi::slice_derandomize_deinterleave(soft.as_mut_ptr(), symbols.as_ptr());
            let pattern = &raw const ffi::puncture_pattern_2;
            ffi::viterbi_decode_punctured_ctx(
                &mut *self.0,
                bytes.as_mut_ptr(),
                soft.as_ptr(),
                pattern.cast(),
                soft.len() as u16,
                size_of_val(&*pattern) as u16,
            )
        };
        (bytes[1..].try_into().unwrap(), metric)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Values from the CRC test vector table in M17_spec 2.2.0.
    #[test]
    fn crc_matches_spec_vectors() {
        assert_eq!(crc(b""), 0xFFFF);
        assert_eq!(crc(b"A"), 0x206E);
        assert_eq!(crc(b"123456789"), 0x772B);
    }

    /// AB1CD = 0x9fdd51 is the worked example in M17_spec 2.2.0.
    #[test]
    fn callsign_matches_spec_example() {
        let lsf = Lsf::new("AB1CD", "@ALL", TYPE_VOICE_STREAM).unwrap();
        assert_eq!(lsf.0[6..12], [0, 0, 0, 0x9f, 0xdd, 0x51]);
        assert_eq!(lsf.0[0..6], [0xff; 6]);
        assert_eq!((lsf.src().as_str(), lsf.dst().as_str()), ("AB1CD", "@ALL"));
        assert!(lsf.crc_ok());
        assert_eq!(Lsf::from_lsd(lsf.0[..28].try_into().unwrap()), lsf);
        assert_eq!(address("AB1CD").unwrap(), lsf.0[6..12]);
        assert_eq!(address("@ALL"), Err(Error::Callsign));
    }

    #[test]
    fn bad_input_is_an_error() {
        for src in ["", "TOOLONGCALL", "A\0B", "#ABC", "A_B", "@ALL"] {
            assert_eq!(Lsf::new(src, "@ALL", 0), Err(Error::Callsign), "{src:?}");
        }
        let lsf = Lsf::new("AB1CD", "@ALL", 0).unwrap();
        assert_eq!(stream_frame(&[0; 16], &lsf, 6, 0), Err(Error::LichCounter));
        assert_eq!(packet_frame(&[0; 25], false, 32), Err(Error::PacketCounter));
    }

    /// The TYPE field tables of M17_spec 2.2.0.
    #[test]
    fn type_bits_match_spec() {
        assert_eq!(
            (TYPE_STREAM, TYPE_DATA, TYPE_VOICE_STREAM),
            (1, 0b10, 0b101)
        );
        assert_eq!(
            (TYPE_ENCRYPTION, TYPE_META_CALLSIGNS),
            (0b11 << 3, 0b10 << 5)
        );
        assert_eq!((TYPE_META, TYPE_SIGNED), (0b11 << 5, 1 << 11));
    }

    /// Sync patterns as printed in the sync burst table of M17_spec 2.2.0.
    #[test]
    fn sync_words_match_spec_and_frames() {
        let lsf = Lsf::new("AB1CD", "@ALL", 0).unwrap();
        assert_eq!(lsf_sync(), [3, 3, 3, 3, -3, -3, 3, -3]);
        assert_eq!(stream_sync(), [-3, -3, -3, -3, 3, 3, -3, 3]);
        assert_eq!(lsf_frame(&lsf)[..8], lsf_sync());
        assert_eq!(
            stream_frame(&[0; 16], &lsf, 0, 0).unwrap()[..8],
            stream_sync()
        );
        assert_eq!(packet_sync(), [3, -3, 3, 3, -3, -3, -3, -3]);
        assert_eq!(
            packet_frame(&[0; 25], false, 0).unwrap()[..8],
            packet_sync()
        );
        assert_eq!(bert_sync(), [-3, 3, -3, -3, 3, 3, 3, 3]);
        assert_eq!(bert_frame(&[0; 25])[..8], bert_sync());
        assert_eq!(eot()[..8], eot_sync());
    }

    #[test]
    fn arbitrary_addresses_and_symbols_do_not_panic() {
        let mut x = 1u64;
        let mut dec = Decoder::default();
        for _ in 0..2000 {
            x = x
                .wrapping_mul(6364136223846793005)
                .wrapping_add(1442695040888963407);
            let _ = callsign(x.to_be_bytes()[..6].try_into().unwrap());
        }
        for v in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY, 1e30, 0.0] {
            let _ = dec.stream(&[v; PAYLOAD_SYMBOLS]);
            let _ = dec.lsf(&[v; PAYLOAD_SYMBOLS]);
            assert!(dec.packet(&[v; PAYLOAD_SYMBOLS]).counter <= 31);
            // The padding is empty whatever was received.
            assert_eq!(dec.bert(&[v; PAYLOAD_SYMBOLS]).0[24] & 7, 0);
        }
    }
}
