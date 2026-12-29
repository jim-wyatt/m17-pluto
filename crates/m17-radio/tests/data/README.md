# Recordings

This project did not generate them, except the last two.

## jancona_voice_125k.cs16

A 20-frame voice transmission, N0CALL to @ALL, as 16-bit little-endian
interleaved IQ at 125 kS/s. Byte `j` of frame `i` is `(16 * i + j) mod 256`.

Made on 27 December 2026 by the SX1255 transmit chain of
https://github.com/jancona/m17 at commit 8893d53 (Apache-2.0), which has its own
framing, FEC, pulse shaping and FM modulator and does not use libm17. The frames
come from `testStream(t, 20)` in its test suite, modulated by
`SX1255.modulateBursts` and scaled to half of full scale.

It is a generated signal, not an off-air recording.

## jancona_packet_125k.cs16

A text message in packet mode, N0CALL to @ALL, in the same format and level: "73 from
another M17 program. This text needs a few packet frames, and the last one is not
full."

Made on 28 December 2026 by the same program at commit 1d1d484, from `NewPacket` and
`packetBursts`, with 24 zero symbols after the end to empty its filters.

It is a generated signal, not an off-air recording.

## mobilinkd_bert_48k.s16

The first 2 seconds of a bit error rate test, as 16-bit little-endian mono baseband at
48 kS/s: two preambles, then 47 whole frames, without an end. The tests FM-modulate it.

Made on 28 December 2026 with `m17-mod --bert` from
https://github.com/mobilinkd/m17-cxx-demod at commit 9b8cec2 (GPL-3.0-or-later), which
does not use libm17.

It is a generated signal, not an off-air recording.

## sdrangel_voice_48k.cs16

A 30-frame voice transmission of silence, N0CALL to @ALL, as 16-bit little-endian
interleaved IQ at 48 kS/s.

Made on 28 December 2026 by SDRangel 8.4.0 (https://github.com/f4exb/sdrangel,
GPL-3.0-or-later), from the maker's package for Ubuntu 26.04. Its M17 modulator wrote to
its file output, driven by `device/bench/sdrangel.py`. It does not use libm17: its M17
code comes from m17-cxx-demod. The outer deviation is about 2310 Hz. The last frame lacks
the bit that says so, and only the end marker follows.

It is a generated signal, not an off-air recording.

## sdrangel_text_48k.cs16

A text message in packet mode, made in the same way: "73 from SDRangel. This text needs
more than one frame."

It is a generated signal, not an off-air recording.

## openrtx_tx_48k.s16

A 20-frame voice transmission with the same addresses and payload as above, as
16-bit little-endian mono baseband at 48 kS/s. The tests FM-modulate it.

Made on 27 December 2026 with the frame encoder and transmit modulator from the
radio firmware https://github.com/OpenRTX/OpenRTX at commit 081eb87
(GPL-3.0-or-later), compiled for a PC. They do not use libm17. The calls were
`sendPreamble`, `encodeLsf`, `encodeStreamFrame` 20 times and `encodeEotFrame`,
with `invertPhase(false)`. The preamble is 160 ms, as the firmware sends it.

## openrtx_reference_48k.s16

The first 3 seconds of `tests/unit/assets/M17_test_baseband.raw` from the same
OpenRTX commit (GPL-3.0-or-later): OPNRTX to @ALL, 16-bit little-endian mono
baseband at 48 kS/s. The original is 26.6 seconds long and stops before the end
of the transmission. OpenRTX's tests describe the sister file
`M17_test_baseband_dc.raw` as made in 2021 with a software modulator.

It is not an off-air recording.

## rt950pro_48k.s16

The same 20-frame transmission as `openrtx_tx_48k.s16`, as the Radtel RT-950 Pro
should send it: 16-bit little-endian FM deviation at 48 kS/s, 0.25 Hz a unit.

Made on 27 December 2026 by `firmware/rt950pro/tx-signal/generate.sh`, which runs
the radio's transmit code from https://github.com/sp5wwp/OpenRTX at commit
79a0d53 (GPL-3.0-or-later) and decodes the register writes it makes. The radio
chip's response is a model built from the few figures in that firmware's README.

It is not an off-air recording. The model gives a modulation error ratio of
23 dB, where the README reports 31 dB on the air, so it is the harder signal.

## pluto_noise_384k.cs8

86 ms from an ADALM-Pluto's receiver on 28 December 2026 with nothing on the air:
interleaved signed 8-bit IQ at 384 kS/s, tuned 100 kHz below the channel. This
project recorded it. In one and a half hours of a test it was the only place where
noise looked like two stream frames in a row: twice something like a sync word, and
frame numbers that follow on from each other.

## lsf_noise_384k.cs8

62 ms of computed noise, as interleaved signed 8-bit IQ at 384 kS/s. In it the
receiver finds an LSF whose 16-bit checksum is right by chance, with about 45.7
corrected bits. Only the limit of 45 (`MAX_LSF_METRIC` in
`crates/m17-phy/src/rx.rs`) keeps it from being shown as a station.

Every byte is equally likely, from the generator in `crates/m17-radio/src/sim.rs`
with seed 489. To make it again, or to find another after a change to the receiver,
set that limit to `u32::MAX` for the moment and run:

```sh
cargo run --release -p m17-radio --example noise -- 489 lsf_noise_384k.cs8
```

It goes on from that seed to the first one with a hit. The search that found this
one went through 39 hours of such noise. A checksum was right 266 times, always
with more than 45 corrected bits, and this was the closest.
