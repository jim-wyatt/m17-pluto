# M17 features

What the hotspot does with each feature of M17, and the stage of the
[roadmap](../ROADMAP.md) where that changes. Checked against the M17
specification 2.2.0 (air interface), the draft Internet interface of 14 October
2026, and the code.

A hotspot passes things on. It has to carry what it relays unchanged; making
and reading the contents is the job of the radios at both ends. "To the
reflector" means from the radio to the reflector, "on the air" means from the
reflector to the radio.

A number under "Stage" is a roadmap stage. "Done" means it works today, as far
as the tests of stages 1 to 8 show: in software, through a cable and into a dummy
load, not yet with a real radio.

## Physical layer

| Feature | Today | Stage |
|---|---|---|
| 4FSK at 4800 symbols/s, RRC filter, deviation | Sent and received | Done. Measured on hardware: 9 |
| Preamble, LSF and stream sync bursts, end-of-transmission marker | Sent and received | Done |
| Packet sync burst | Received, after an LSF that announces a packet, and sent | Done. With a radio: 16 |
| BERT preamble and sync burst | Received and sent by bench tools. The hotspot ignores such a transmission | Done |
| Randomizer, interleaver, puncturing, convolutional code, Golay, CRC | libm17's, sent and received | Done. Agrees with [independent vectors](conformance.md) |
| Fixed polarity | A signal of inverted polarity is rejected | Done |
| Tolerances (carrier 1 kHz, symbol rate 100 ppm, deviation 5 %) | The receiver is tested with carrier and clock errors in simulation. Of our transmitter, only the deviation is [measured](bench-tests.md#a-loop-into-another-receiver), on one Pluto: about 2395 Hz. Its carrier and symbol rate errors are not, for want of a reference | 9 |
| Carrier sense before transmitting (CSMA) | Voice from the reflector waits up to 2 s for a quiet channel. Packets wait up to 30 s and then use the specification's random method. Only M17 signals count as a busy channel | Done in software |

## Link setup

| Feature | Today | Stage |
|---|---|---|
| Link setup frame (LSF) | Sent and received | Done |
| Link setup in every six frames (LICH), late entry | Received, and rebuilt from any six frames in a row; sent | Done |
| Callsign encoding | libm17's | Done. Agrees with [independent vectors](conformance.md) |
| Source is the transmitting station | The hotspot transmits under its own callsign | Done. Identification rule: 13 |
| Broadcast destination (`@ALL`) | Received; used for everything from the reflector | Done |
| Hash addresses (`#...`) | Encoded and decoded as the vectors say. Refused as a source, like every address that is no callsign: not relayed, and not put on the air | Done |
| `ECHO` destination | The hotspot records the transmission and sends it back | Done. With a radio: 11 |
| Channel access number (CAN) | Set on what is transmitted. On receive every number is shown if it is not 0, and `radio.can` limits what is relayed and echoed to one | Done |
| Reserved TYPE bits and values | Bits are ignored. A stream of a reserved kind is not relayed | Done |

## Stream mode

| Feature | Today | Stage |
|---|---|---|
| Voice at 3200 bit/s | To the reflector, on the air, and echo | Done. With a radio: 10, 11 |
| Voice at 1600 bit/s with data | To the reflector, unchanged. Not put on the air | 15 |
| Data-only streams | To the reflector, unchanged. A lost frame stays a gap, and nothing is made up in its place. Not put on the air | 15: on the air |
| Frame numbers, last-frame flag, end after 240 ms of silence | Followed | Done |
| Lost frames | Never passed on as received. On the air, replaced by silence | Done |
| Metadata changing during a stream, also from text to position | Passed to the reflector as it changes | Done |
| Streams longer than 180 s | Cut off, in both directions | Done |
| Many streams one after the other | On the air for at most 10 minutes in any 15 | Done |

## Metadata (META)

| Feature | Today | Stage |
|---|---|---|
| Text | To the reflector, unchanged. Shown on the status page once all of it is here. Not put on the air | 15: on the air |
| GNSS position | To the reflector, unchanged. Shown on the status page, with altitude, speed and direction. Not put on the air | 15: on the air |
| Extended callsigns | On everything the hotspot transmits: the talker, and the reflector's name | Done |
| Extended callsigns heard on the radio | Sent only by hotspots and repeaters, so the transmission is not passed to the reflector | Done |

## Encryption and signatures

| Feature | Today | Stage |
|---|---|---|
| Scrambler (8, 16, 24 bit) | Never transmitted and not passed to the reflector. Logged as encrypted | Not planned: amateur rules forbid hiding the meaning of a message |
| AES (128, 192, 256 bit) | The same | Not planned, for the same reason |
| Keys | None are handled | Not planned |
| Signed stream, to the reflector | Passed on as it came, signature frames included | Done |
| Signed stream, on the air | Sent unsigned, without the signature frames | 15: passed on unchanged |
| Checking a signature | Not done | Undecided: needs a way to get public keys |

## Packet mode

| Feature | Today | Stage |
|---|---|---|
| Receiving a packet from the radio | Decoded and checked with its CRC. The log says who sent it, its size and its type. Agrees with [independent vectors](conformance.md) | Done. With a radio: 16 |
| Passing it to the reflector | If its callsign is in `relay_from`, unchanged. `ECHO` does not answer packets | Done. With a radio: 16 |
| A packet from the reflector | Checked, because reflectors pass on damaged ones. Shown in the log and on the status page, with what became of it | Done |
| Transmitting a packet | Those from the reflector, if [switched on](configuration.md#packets-from-the-reflector): at most 6 a minute, on a clear channel, after voice. In software, OpenRTX's receiver gets every byte. From one Pluto, SDRangel read two text messages [through attenuators](bench-tests.md#a-loop-into-another-receiver) | Done. With a radio: 16 |
| Packet types: raw, AX.25, APRS, 6LoWPAN, IPv4, SMS, Winlink, and any other number | To the reflector, unchanged whatever the type. The status page names these and shows the text of a text message. On the air go text messages and APRS, others only if you list them | Done |
| Metadata in a packet's link setup | To the reflector, unchanged. On the air it is replaced by the sender's callsign and the reflector's name | Done |
| Encrypted packets (not allowed by the specification) | Dropped, from the radio and from the reflector | Done |

## BERT mode

| Feature | Today | Stage |
|---|---|---|
| Receiving a bit error rate test | A [bench tool](bench-tests.md#bit-error-rate) finds the place in the sequence and counts wrong bits, from the Pluto or a recording. Agrees with [independent vectors](conformance.md) and with a signal from another M17 program | Done. With a radio: 16 |
| Transmitting one | A [bench tool](bench-tests.md#send-one-into-a-load), into a dummy load or a file. In a file, the preamble, the first four frames and the end marker equal [independent vectors](conformance.md), a test checks the other frames against the sequence in the specification, and SDRangel recognises it. Sent by one Pluto [into another receiver](bench-tests.md#a-loop-into-another-receiver), where m17-demod counted no wrong bit. Not tried with an M17 radio | 16. Never from or to a reflector |

## Reflector link

| Feature | Today | Stage |
|---|---|---|
| Link, refusal, keep-alive, leaving (`CONN`, `ACKN`, `NACK`, `PING`, `PONG`, `DISC`) | Done, and after a refusal it asks again | Done. A public reflector for an hour: 11 |
| Listen-only link (`LSTN`) | `listen_only = true` | Done |
| Module A to Z, port, IPv4 and IPv6 | Set in the configuration, or given to `m17-tunnel` | Done |
| Voice datagram (`M17 `) with its CRC | Sent and received. A damaged one is dropped | Done |
| Packet datagram (`M17P`) with both of its CRCs | Sent and received. A damaged one is dropped | Done. Reflectors need mrefd 1.0 or later for packets |
| A reflector's parrot | Tested with the simulated reflector only, for voice and packets | 11 |
| Destinations that older reflectors expect | The destination goes to the reflector as the radio sent it, or as the reflector's own name with `legacy_destination = true`. Tested with the simulated reflector only | Done |
| Links between reflectors (37-byte `CONN`, the appended byte) | Not applicable to a hotspot | Not planned |
| Finding reflectors by name (host files, Ham-DHT) | None: host and port are typed in | Undecided |
| No authentication on the link | Known limit, see the README | Not planned: the protocol has none |

## Outside the hotspot

| Feature | Today | Stage |
|---|---|---|
| Codec2 voice coding | None: frames pass through unchanged | Not planned |
| KISS interface for a modem | Not applicable | Not planned |
| Gateways to APRS-IS, Winlink or IP networks | None | Not planned |
