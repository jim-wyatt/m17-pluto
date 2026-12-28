# Agreement with the M17 Project's test vectors

The M17 Project publishes [test vectors](https://github.com/M17-Project/m17-conformance)
for the signal on the air: what an M17 program has to make of a given input. They are
made from the specification, and six other M17 programs have been compared with them.
`cargo test` runs all of them against our coder, receiver and transmitter
([conformance.rs](../crates/m17-radio/tests/conformance.rs)), and judges the answers by
the rules of the vectors' own harness. The table is written by that test, which fails
if it is out of date.

- **Differ:** four voice signals whose clock is off by 2000 ppm. The specification
  allows 100, and at 500 nothing is lost. Within one frame such a signal drifts by more
  than a third of a symbol, and our receiver delivers wrong data. It is left like that:
  no real radio is that far off.
- **Not judged:** the specification does not say what is right. Our answer only has to
  come without a crash.
- **Skipped, inside libm17:** the coding steps between the data and the frames. We call
  libm17 for whole frames, and those are compared bit for bit.
- **Skipped, bit error rate tests:** the receiver must not take them for voice or a
  packet, which is checked where it is given a signal.

Some of layer 5 is a tolerance test: a signal that is off frequency, too fast, too
strong, noisy or upside down. There a receiver may lose something but deliver nothing
wrong. Ours loses no voice frame and no packet up to 2000 Hz, 500 ppm, 20 % of deviation
and at 15 dB of signal to noise. It rejects a signal that is upside down. Packets whose
clock is off by 2000 ppm are lost, but none is delivered wrong, as their CRC fails.

The hotspot receives packets but does not send any. The vectors for sending them test
the part that will.

The transmitter is measured in software, before the Pluto: its deviation, its shape and
the power beside the channel.

<!-- table -->
The vectors for version 2.2.0 of the specification.

| Layer | Operation | Agree | Differ | Not judged | Skipped |
|---|---|---|---|---|---|
| 1 | `bits_to_symbols` | | | | 7: a step inside libm17, never used by itself |
| 1 | `callsign_decode` | 25 | | 2 | |
| 1 | `callsign_encode` | 38 | | | |
| 1 | `conv_encode` | | | | 16: a step inside libm17, never used by itself |
| 1 | `crc16` | 25 | | | |
| 1 | `data_type_specifier` | 9 | | | |
| 1 | `data_type_specifier_decode` | 21 | | | |
| 1 | `deinterleave` | | | | 1: a step inside libm17, never used by itself |
| 1 | `derandomize` | | | | 1: a step inside libm17, never used by itself |
| 1 | `golay24_decode` | | | | 42: a step inside libm17, never used by itself |
| 1 | `golay24_encode` | | | | 16: a step inside libm17, never used by itself |
| 1 | `interleave` | | | | 369: a step inside libm17, never used by itself |
| 1 | `prbs9` | | | | 1: bit error rate tests are not supported |
| 1 | `puncture` | | | | 12: a step inside libm17, never used by itself |
| 1 | `randomize` | | | | 3: a step inside libm17, never used by itself |
| 1 | `symbols_to_bits` | | | | 7: a step inside libm17, never used by itself |
| 1 | `viterbi_decode` | | | | 24: a step inside libm17, never used by itself |
| 2 | `bert_encode` | | | | 1: bit error rate tests are not supported |
| 2 | `bert_frame_decode` | | | | 5: bit error rate tests are not supported |
| 2 | `bert_frame_encode` | | | | 5: bit error rate tests are not supported |
| 2 | `eot` | 1 | | | |
| 2 | `lsf_decode` | 20 | | | |
| 2 | `lsf_encode` | 20 | | | |
| 2 | `packet_decode` | 11 | | | |
| 2 | `packet_encode` | 11 | | | |
| 2 | `packet_frame_decode` | 22 | | | |
| 2 | `packet_frame_encode` | 22 | | | |
| 2 | `preamble` | 1 | | | 1: bit error rate tests are not supported |
| 2 | `sms_encode` | 5 | | | |
| 2 | `stream_decode` | 19 | | | |
| 2 | `stream_encode` | 19 | | | |
| 3 | `tx_decode` | 11 | | | 1: bit error rate tests are not supported |
| 3 | `tx_encode` | 8 | | | 1: bit error rate tests are not supported |
| 4 | `bert_receive` | | | | 8: bit error rate tests are not supported |
| 4 | `lsf_decode` | 22 | | | |
| 4 | `packet_frame_decode` | 8 | | | |
| 4 | `stream_decode` | 7 | | | |
| 4 | `tx_decode` | 12 | | 3 | |
| 5 | `baseband_decode` | 104 | 4 | | 12: bit error rate tests are not supported |
| 5 | `baseband_encode` | 2 | | | 1: bit error rate tests are not supported |
| | **All** | **443** | **4** | **5** | **534** |
<!-- /table -->
