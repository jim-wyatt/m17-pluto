# Recordings this project did not generate

## jancona_voice_125k.cs16

A 20-frame voice transmission, N0CALL to @ALL, as 16-bit little-endian
interleaved IQ at 125 kS/s. Byte `j` of frame `i` is `(16 * i + j) mod 256`.

Made on 27 December 2026 by the SX1255 transmit chain of
https://github.com/jancona/m17 at commit 8893d53 (Apache-2.0), which has its own
framing, FEC, pulse shaping and FM modulator and does not use libm17. The frames
come from `testStream(t, 20)` in its test suite, modulated by
`SX1255.modulateBursts` and scaled to half of full scale.

It is a generated signal, not an off-air recording.
