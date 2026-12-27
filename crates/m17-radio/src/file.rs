//! Headerless little-endian interleaved IQ files.

use num_complex::Complex32;
use std::io::{self, Read, Write};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Format {
    /// 16-bit signed integers, full scale 1.0. What the Pluto delivers.
    Cs16,
    /// 32-bit floats.
    Cf32,
}

impl Format {
    pub fn from_name(name: &str) -> Option<Self> {
        match name {
            "cs16" => Some(Format::Cs16),
            "cf32" => Some(Format::Cf32),
            _ => None,
        }
    }

    fn sample_bytes(self) -> usize {
        match self {
            Format::Cs16 => 4,
            Format::Cf32 => 8,
        }
    }
}

/// Read up to `max` samples. Empty at the end of the file. A trailing partial
/// sample is dropped.
pub fn read(input: &mut impl Read, format: Format, max: usize) -> io::Result<Vec<Complex32>> {
    let size = format.sample_bytes();
    let mut bytes = Vec::new();
    input.take((max * size) as u64).read_to_end(&mut bytes)?;
    Ok(bytes
        .chunks_exact(size)
        .map(|b| match format {
            Format::Cs16 => Complex32::new(
                f32::from(i16::from_le_bytes([b[0], b[1]])) / 32768.0,
                f32::from(i16::from_le_bytes([b[2], b[3]])) / 32768.0,
            ),
            Format::Cf32 => Complex32::new(
                f32::from_le_bytes([b[0], b[1], b[2], b[3]]),
                f32::from_le_bytes([b[4], b[5], b[6], b[7]]),
            ),
        })
        .collect())
}

/// Write 16-bit samples, clipping anything beyond full scale.
pub fn write_cs16(output: &mut impl Write, iq: &[Complex32]) -> io::Result<()> {
    let bytes: Vec<u8> = iq
        .iter()
        .flat_map(|z| [z.re, z.im])
        .flat_map(|x| ((x * 32768.0).round() as i16).to_le_bytes())
        .collect();
    output.write_all(&bytes)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cs16_round_trips_and_clips() {
        let iq = [Complex32::new(0.5, -0.25), Complex32::new(2.0, -2.0)];
        let mut bytes = Vec::new();
        write_cs16(&mut bytes, &iq).unwrap();
        bytes.push(7); // partial sample
        let back = read(&mut bytes.as_slice(), Format::Cs16, 100).unwrap();
        assert_eq!(back.len(), 2);
        assert_eq!(back[0], iq[0]);
        assert_eq!(back[1], Complex32::new(32767.0 / 32768.0, -1.0));
    }
}
