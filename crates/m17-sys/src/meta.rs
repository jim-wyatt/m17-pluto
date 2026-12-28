//! What a station sends next to its voice, in the link setup. See "LSF Contents" in
//! M17_spec 2.2.0.

use crate::{
    Lsf, TYPE_DATA, TYPE_ENCRYPTION, TYPE_META, TYPE_META_CALLSIGNS, TYPE_META_POSITION,
    TYPE_SIGNED, TYPE_STREAM, TYPE_VOICE_STREAM, ffi,
};

/// Text comes in up to this many blocks.
const BLOCKS: usize = 4;
const BLOCK_BYTES: usize = 13;

/// What of a position is valid. The header has these as casts, which bindgen skips.
const LAT_LON_VALID: u8 = 1 << 3;
const ALTITUDE_VALID: u8 = 1 << 2;
const VELOCITY_VALID: u8 = 1 << 1;

/// Where a station says it is.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Position {
    /// In degrees, north and east.
    pub latitude: f32,
    pub longitude: f32,
    /// In metres.
    pub altitude: Option<f32>,
    /// In km/h, and the direction in degrees from north.
    pub velocity: Option<(f32, u16)>,
}

impl Lsf {
    /// The channel access number, 0 to 15.
    pub fn can(&self) -> u8 {
        (self.type_field() >> 7 & 0xF) as u8
    }

    /// Voice, and nothing with it that would need other rules.
    pub fn is_plain_voice(&self) -> bool {
        self.type_field() & (TYPE_VOICE_STREAM | TYPE_DATA) == TYPE_VOICE_STREAM
    }

    /// Whether a station can have the source as its callsign. The broadcast address,
    /// hash addresses and reserved ones are none.
    pub fn source_is_station(&self) -> bool {
        let source = self.0[6..12]
            .iter()
            .fold(0, |value, byte| value << 8 | u64::from(*byte));
        // Nine characters of 40.
        (1..40u64.pow(9)).contains(&source)
    }

    /// Only hotspots and repeaters say who else is talking.
    pub fn from_gateway(&self) -> bool {
        self.holds(TYPE_META_CALLSIGNS)
    }

    /// What is sent, for people.
    pub fn kind(&self) -> String {
        let kind = self.type_field();
        let what = if kind & TYPE_STREAM == 0 {
            "packet"
        } else {
            match kind & (TYPE_VOICE_STREAM | TYPE_DATA) {
                TYPE_VOICE_STREAM => "voice",
                TYPE_STREAM => "unknown contents",
                k if k & TYPE_VOICE_STREAM == TYPE_VOICE_STREAM => "voice and data",
                _ => "data",
            }
        };
        let encrypted = if kind & TYPE_ENCRYPTION != 0 {
            "encrypted "
        } else {
            ""
        };
        // Packets carry no signature.
        let signed = kind & (TYPE_SIGNED | TYPE_STREAM) == TYPE_SIGNED | TYPE_STREAM;
        format!("{encrypted}{what}{}", if signed { ", signed" } else { "" })
    }

    /// `None` if there is none, or if the station does not know where it is.
    pub fn position(&self) -> Option<Position> {
        if !self.holds(TYPE_META_POSITION) {
            return None;
        }
        let raw = self.to_raw();
        let (mut latitude, mut longitude, mut altitude, mut speed) = (0.0, 0.0, 0.0, 0.0);
        let (mut valid, mut bearing) = (0, 0);
        // SAFETY: `raw` is a valid lsf_t, each result goes to a live variable of the
        // type in the header, and libm17 checks every pointer for NULL before it writes.
        let ret = unsafe {
            ffi::get_LSF_meta_position(
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                &mut latitude,
                &mut longitude,
                &mut valid,
                &mut altitude,
                &mut bearing,
                &mut speed,
                std::ptr::null_mut(),
                &raw,
            )
        };
        let valid = |bit| valid & bit != 0;
        (ret == 0 && valid(LAT_LON_VALID)).then_some(Position {
            latitude,
            longitude,
            altitude: valid(ALTITUDE_VALID).then_some(altitude),
            velocity: (valid(VELOCITY_VALID) && bearing < 360).then_some((speed, bearing)),
        })
    }

    /// With encryption the same bits mean something else.
    fn holds(&self, meta: u16) -> bool {
        self.type_field() & (TYPE_ENCRYPTION | TYPE_META) == meta
    }
}

/// Puts the text of a transmission together. Every link setup has one block of it.
#[derive(Debug, Clone, Default)]
pub struct Text {
    /// One bit for each block that belongs to it, and for each that is here.
    wanted: u8,
    here: u8,
    blocks: [[u8; BLOCK_BYTES]; BLOCKS],
}

impl Text {
    /// The whole text, if this has its last missing block, or one it had before. It
    /// comes from a stranger and may be any bytes.
    pub fn push(&mut self, lsf: &Lsf) -> Option<Vec<u8>> {
        if !lsf.holds(0) {
            return None;
        }
        let (control, text) = (lsf.0[14], &lsf.0[15..28]);
        let (wanted, block) = (control >> 4, control & 0xF);
        // As many ones from the right as there are blocks, and one of those.
        if wanted & (wanted + 1) != 0 || !block.is_power_of_two() || block & wanted == 0 {
            return None;
        }
        let i = block.trailing_zeros() as usize;
        // Not the text it was.
        if wanted != self.wanted || self.here & block != 0 && self.blocks[i] != text {
            *self = Text::default();
        }
        self.wanted = wanted;
        self.here |= block;
        self.blocks[i].copy_from_slice(text);
        let count = wanted.count_ones() as usize;
        (self.here == wanted).then(|| self.blocks[..count].concat())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn with(kind: u16, meta: &[u8]) -> Lsf {
        let mut lsd = [0; 28];
        lsd.copy_from_slice(&Lsf::new("N0CALL", "@ALL", kind).unwrap().0[..28]);
        lsd[14..14 + meta.len()].copy_from_slice(meta);
        Lsf::from_lsd(&lsd)
    }

    /// "type1" of lsf/decode/voice-meta-gnss in the M17 Project's test vectors.
    const GNSS: [u8; 30] = [
        0x12, 0x02, 0xBC, 0xCE, 0xCA, 0xED, 0x00, 0x00, 0x4B, 0x13, 0xD1, 0x06, 0x00, 0x25, 0x01,
        0xF6, 0x5A, 0x3C, 0x71, 0xC7, 0xCD, 0x55, 0x56, 0x04, 0xB0, 0x06, 0x40, 0x00, 0x83, 0xD6,
    ];

    #[test]
    fn position_matches_the_test_vector() {
        let p = Lsf(GNSS).position().unwrap();
        assert!((p.latitude - 42.5).abs() < 2e-5 && (p.longitude + 71.25).abs() < 4e-5);
        assert_eq!((p.altitude, p.velocity), (Some(100.0), Some((50.0, 90))));
        // One bit each says what is valid.
        let position = |validity: u8, bearing: u8| {
            let mut lsf = GNSS;
            lsf[15] = validity << 4 | 7;
            lsf[16] = bearing;
            Lsf::from_lsd(lsf[..28].try_into().unwrap()).position()
        };
        assert_eq!(position(0b0111, 0), None);
        let p = position(0b1100, 0).unwrap();
        assert_eq!((p.altitude, p.velocity), (Some(100.0), None));
        let p = position(0b1010, 103).unwrap();
        assert_eq!((p.altitude, p.velocity), (None, Some((50.0, 359))));
        // There are only 360 degrees.
        assert_eq!(position(0b1010, 104).unwrap().velocity, None);
        // The CRC is wrong, or the type says something else.
        let mut wrong = GNSS;
        wrong[20] ^= 1;
        assert_eq!(Lsf(wrong).position(), None);
        for kind in [0x0005, 0x0045, 0x0065, 0x002D] {
            assert_eq!(with(kind, &GNSS[14..28]).position(), None, "{kind:04x}");
        }
    }

    #[test]
    fn text_comes_in_blocks() {
        let push = |text: &mut Text, control: u8, block: &str| {
            text.push(&with(5, &[&[control], block.as_bytes()].concat()))
        };
        let mut text = Text::default();
        // lsf/decode/voice-meta-text.
        let one = push(&mut text, 0x11, "CQ CQ DE N0CA");
        assert_eq!(one.unwrap(), b"CQ CQ DE N0CA");
        // In any order, and again.
        assert_eq!(push(&mut text, 0x74, "third        "), None);
        assert_eq!(push(&mut text, 0x71, "The first and"), None);
        let all = b"The first and the second & third        ";
        let whole = push(&mut text, 0x72, " the second &").unwrap();
        assert_eq!(whole, [&all[..26], b"third        "].concat());
        assert_eq!(push(&mut text, 0x72, " the second &").unwrap(), whole);
        // Another text, and nothing of the old one is left in it.
        assert_eq!(push(&mut text, 0x71, "Quite another"), None);
        assert_eq!(push(&mut text, 0x72, " the second &"), None);
        assert_eq!(push(&mut text, 0x31, "Quite another"), None);
        let two = push(&mut text, 0x32, " one         ").unwrap();
        assert_eq!(two, b"Quite another one         ");
    }

    #[test]
    fn a_wrong_control_byte_is_no_text() {
        let right = [0x11, 0x31, 0x32, 0x71, 0x72, 0x74, 0xF1, 0xF2, 0xF4, 0xF8];
        for control in 0..=255 {
            let mut text = Text::default();
            let whole = text.push(&with(5, &[control, b'x']));
            assert_eq!(whole.is_some(), control == 0x11, "{control:02x}");
            assert_eq!(text.here != 0, right.contains(&control), "{control:02x}");
        }
        // Position, callsigns, reserved, and a nonce.
        for kind in [0x0025, 0x0045, 0x0065, 0x000D] {
            assert_eq!(Text::default().push(&with(kind, b"\x11x")), None);
        }
    }

    /// The types of the M17 Project's test vectors for the link setup.
    #[test]
    fn kinds_and_numbers() {
        for (kind, can, text) in [
            (0x0005, 0, "voice"),
            (0x0385, 7, "voice"),
            (0x0785, 15, "voice"),
            (0x0007, 0, "voice and data"),
            (0x0003, 0, "data"),
            (0x0001, 0, "unknown contents"),
            (0x0805, 0, "voice, signed"),
            (0x000D, 0, "encrypted voice"),
            (0x0055, 0, "encrypted voice"),
            (0x0000, 0, "packet"),
            (0x0780, 15, "packet"),
            (0x0800, 0, "packet"),
        ] {
            let lsf = with(kind, &[]);
            assert_eq!((lsf.can(), lsf.kind().as_str()), (can, text), "{kind:04x}");
            assert!(!lsf.from_gateway());
        }
        assert!(with(0x0045, &[]).from_gateway() && with(0x0040, &[]).from_gateway());
    }
}
