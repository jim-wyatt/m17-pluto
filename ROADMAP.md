# Roadmap

The order of the work, from today to moving signal processing into the FPGA.
It gives an order and what each stage waits for, not dates. What has been
measured so far is in the README, under
[Status and limits](README.md#status-and-limits).

- ✓ Done: built, and its "done when" has been shown by a test or a run.
- ◐ Started: being worked on, or part of its "done when" is shown.
- ◇ Planned: intended, not started.
- ? Undecided: may or may not happen.

## Stages

A stage is done only when everything under "Done when" has been tried. A stage
may start before the stages it waits for are done, but it cannot be called done.

| Stage | State | Goal | Done when | Waits for |
|---|---|---|---|---|
| 1. Modem in software | ✓ Done | Turn an M17 frame into a radio signal and back | Frames made by libm17 come back unchanged through noise, a carrier error of 1 kHz either way and clock drift; the frame error rate against noise is reported | nothing |
| 2. Other programs' signals | ✓ Done | Decode what we did not make | Signals made by jancona/m17 and OpenRTX decode to the callsigns and frames that were sent | 1 |
| 3. Hotspot over a cable | ✓ Done | Receive, transmit, echo and relay with one Pluto, its transmitter cabled to its receiver | Long runs both ways with a simulated reflector lose no frame; ECHO returns every frame; the 180 s limit and the watchdog stop the transmitter | 2 |
| 4. On the Pluto itself | ✓ Done | The same program runs on the Pluto's processor and starts at power-up | It runs there for the long tests of stage 3 without overruns | 3 |
| 5. Transmit guard under test | ✓ Done | Every step that switches the transmitter is tested without a radio, and our signal is decoded by a receiver that is not ours | Removing a guard fails a test; OpenRTX's receiver decodes our transmit file as well as its own encoder's signal, in software | 3 |
| 6. Known gaps | ✓ Done | Close what a review of the code found | The watchdog is proved again after every transmission and restarted if it ends; a thread that hangs ends the program; every end of a transmission ramps down; a closed output does not stop the hotspot | 5 |
| 7. Conformance vectors | ✓ Done | Check coding, framing and baseband against the M17 Project's [test vectors](https://github.com/M17-Project/m17-conformance) | Every vector for what the hotspot supports passes in CI, but for four with a clock error 20 times what the specification allows, and each one skipped is [listed with its reason](docs/conformance.md) | 5 |
| 8. Limits on a real Pluto | ◐ Started | Show the transmit limits on hardware, into a dummy load | `device/bench/limits.sh` passes into a load; with the data cable pulled during a transmission, the transmitter is off within 3 s, three times out of three; the watchdog leaves a mark that no other program makes, so that nothing else passes for it | 6, a dummy load |
| 9. Measurements | ◇ Planned | Know the level, frequency and harmonics of what is sent | Output follows the gain setting; the frequency error is measured against a reference and corrected; harmonics are measured with an instrument that is not the Pluto | 8, attenuators, a frequency reference, a spectrum analyser |
| 10. Receive a handheld | ◇ Planned | Hear a real M17 radio | Ten transmissions of 10 s: ten right callsigns, ten clean ends, no frame lost; sensitivity is measured; every fault has a recording and a test | 6, a handheld with M17, attenuators |
| 11. Heard by a radio | ◇ Planned | A real radio and a real reflector both ways | The handheld plays back its own ECHO; a reflector's parrot comes back on the air; an hour of live reflector traffic plays without a fault | 9, 10 |
| 12. First release | ◇ Planned | Programs to download for x86_64 and the Pluto | Stages 6 to 11 are done; the release's files pass the checks in SECURITY.md | 11 |
| 13. Into an antenna | ◇ Planned | Transmit over the air, legally and cleanly | A 70 cm filter is in line and the harmonics behind it are measured; a limit over several transmissions exists; the identification question in the README is settled | 9, 11, a 70 cm filter |
| 14. PlutoSky R1 | ◇ Planned | The same program on the second board | Stages 3, 4, 8 and 10 are repeated on the R1, and its second transmitter is shown to stay silent | 8, the board |
| 15. Link data in full | ◐ Started | Pass on every kind of stream and its metadata, and show it | See [features](docs/features.md): voice with data, text and position metadata, signatures and the channel access number are passed on unchanged where the rules allow, and shown on the status page | 7, 12 |
| 16. Packet mode | ◐ Started | Receive, relay and transmit M17 packets | See [below](#packet-mode-stage-16) | 7, 12, 15 |
| 17. A second radio | ◇ Planned | The same hotspot on a Raspberry Pi with an SX1255 board | Stages 3, 8, 10 and 11 are repeated with that radio, with a transmit watchdog of its own | 16, the board |
| 18. FPGA | ◇ Planned | Move signal processing into the FPGA, one block at a time | Each block equals the software bit for bit: see the [FPGA plan](https://jim-wyatt.github.io/m17-pluto/fpga.html) | 1 to 16 |

**No FPGA work starts before stages 1 to 16 are done.** The software is the
reference that every FPGA block is compared with, so an error in it would be
copied into hardware.

Stages 8 to 11, 13, 14 and 17 need hardware. The steps for 8 to 11 are in
[bench tests](docs/bench-tests.md). If you have it, a measurement is
the most useful thing you can send: see
[Contribute](https://jim-wyatt.github.io/m17-pluto/contribute.html).

## Packet mode (stage 16)

Done when all of these hold:

- **Receive (done in software).** Packet transmissions decode to the exact bytes sent, from the
  conformance vectors and from a recording made by another program. With a bad
  CRC, a missing or extra frame, or a transmission cut short, nothing is
  delivered.
- **Transmit.** A receiver that is not ours decodes our packet transmit file
  exactly, in software, and the conformance vectors for encoding pass. Then a
  real radio shows a text message sent through the hotspot.
- **Relay.** From the radio, only packets from the callsigns in `relay_from` go
  to the reflector, unchanged (done in software). From the reflector, a packet goes on the air only
  with transmitting switched on, after both of its CRCs are checked, when the
  channel is clear, and never in the middle of a voice transmission. A packet
  marked as encrypted is dropped in both directions.
- **Limits.** No transmit limit changes. Packets from the reflector are limited
  in number per minute, and a test shows that a flood of them cannot hold the
  transmitter on.
- **Hostile input.** Fuzzers cover the packet datagram from the reflector and
  the packet frames from the air. Length, counters and type are bounds-checked,
  and nothing panics.
- **Status page (done in software).** It shows who sent a packet, to whom, its type and size, and
  the text of a text message, with everything from the air escaped and cut to
  length.
- **Bit error rate test.** A bench tool counts the errors of one (done in software), and
  another sends one into a load. The hotspot does neither.
- **Reflector.** A packet sent to a reflector's parrot comes back with the same type
  and contents. This works with a simulated reflector, which treats packets as a
  recorded real one did.

## M17 features

[docs/features.md](docs/features.md) lists every feature of the M17
specification and of the reflector protocol: what the hotspot does with it
today, and the stage where that changes.

## Not planned, or undecided

- **Encryption: not planned.** The hotspot does not transmit or relay encrypted
  streams and handles no keys. Amateur rules forbid messages encoded to hide
  their meaning (in the USA, 47 CFR 97.113(a)(4)).
- **Checking digital signatures: undecided.** Signatures hide nothing and are
  passed on (stage 15). Checking one needs the sender's public key, and M17
  does not say how keys are handed out.
- **A voice codec: not planned.** The hotspot passes Codec2 frames through
  unchanged.
- **A speaker for reflector traffic, as a separate program: undecided.**
- **Transmit channels for other regions: undecided.** The list is fixed in the
  program today. There will be no setting for a free frequency.
- **Gateways to other networks (APRS-IS, Winlink, IP): not planned.** Packets
  of those types are passed on like any other.
- **More than one reflector, or choosing the module from the radio: undecided.**
- **Encryption for the status page, and a hashed password: undecided.**
- **Other radios or boards: undecided.** Reports are welcome.

## Keeping this up to date

`ROADMAP.md` is the one place that says what comes next and in what order. A
stage's state changes in the pull request that changes the fact, by editing its
one line in the table. Measured results are not copied here: they are in the
README under "Status and limits", which the website's status page is built
from. The FPGA plan's detail is on the website's FPGA page, which takes its gate
from stage 18 here. If two of them disagree, the README is right about today,
and the roadmap about the order.
