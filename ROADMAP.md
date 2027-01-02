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
| 2. Other programs' signals | ✓ Done | Decode what we did not make | Signals made by jancona/m17, OpenRTX and SDRangel decode to the callsigns and frames that were sent | 1 |
| 3. Hotspot over a cable | ✓ Done | Receive, transmit, echo and relay with one Pluto, its transmitter cabled to its receiver | Long runs both ways with a simulated reflector lose no frame; ECHO returns every frame; the 180 s limit and the watchdog stop the transmitter | 2 |
| 4. On the Pluto itself | ✓ Done | The same program runs on the Pluto's processor and starts at power-up | It runs there for the long tests of stage 3 without overruns | 3 |
| 5. Transmit guard under test | ✓ Done | Every step that switches the transmitter is tested without a radio, and our signal is decoded by a receiver that is not ours | Removing a guard fails a test; OpenRTX's receiver decodes our transmit file as well as its own encoder's signal, in software | 3 |
| 6. Known gaps | ✓ Done | Close what a review of the code found | The watchdog is proved again after every transmission and restarted if it ends; a thread that hangs ends the program; every end of a transmission ramps down; a closed output does not stop the hotspot | 5 |
| 7. Conformance vectors | ✓ Done | Check coding, framing and baseband against the M17 Project's [test vectors](https://github.com/M17-Project/m17-conformance) | Every vector for what the hotspot supports passes in CI, but for four with a clock error 20 times what the specification allows, and each one skipped is [listed with its reason](docs/conformance.md) | 5 |
| 8. Limits on a real Pluto | ✓ Done | Show the transmit limits on hardware, into a dummy load | `device/bench/limits.sh` passes into a load; with the data cable pulled during a transmission, the transmitter is off within 3 s, three times out of three; the watchdog leaves a mark that no other program makes, so that nothing else passes for it | 6, a dummy load |
| 8a. Preview release | ✓ Done | Programs to download for tests with a cable or a dummy load, before a real radio has been heard | The files of the draft pass [`ci/try-release.sh`](ci/try-release.sh); the hotspot was installed on the Pluto from the armv7 archive; it is published as a pre-release, `v0.1.0-alpha.1`, with its limits stated | 8 |
| 9. Measurements | ◐ Started | Know the level, frequency and harmonics of what is sent | Output follows the gain setting; the frequency error is measured against a reference and corrected; harmonics are measured with an instrument that is not the Pluto | 8, attenuators, a frequency reference, a spectrum analyser |
| 10. Receive a handheld | ◇ Planned | Hear a real M17 radio | Ten transmissions of 10 s: ten right callsigns, ten clean ends, no frame lost; sensitivity is measured; every fault has a recording and a test | 6, a handheld with M17, attenuators |
| 11. Heard by a radio | ◇ Planned | A real radio and a real reflector both ways | The handheld plays back its own ECHO; a reflector's parrot comes back on the air; an hour of live reflector traffic plays without a fault | 9, 10 |
| 12. First release | ◇ Planned | `v0.1.0`: programs to download for x86_64 and the Pluto that work with a real radio | Stages 6 to 11 are done; the release's files pass the checks in SECURITY.md | 11 |
| 13. Into an antenna | ◇ Planned | Transmit over the air, legally and cleanly | A 70 cm filter is in line and the harmonics behind it are measured; a limit over several transmissions exists (done in software: 10 minutes in any 15); the identification question in the README is settled | 9, 11, a 70 cm filter |
| 14. PlutoSky R1 | ◇ Planned | Move the hotspot to the R1, and make the Pluto the test radio | See [below](#plutosky-r1-stage-14) | 8, the board, attenuators |
| 15. Link data in full | ◐ Started | Pass on every kind of stream and its metadata, and show it | See [features](docs/features.md): voice with data, text and position metadata, signatures and the channel access number are passed on unchanged where the rules allow, and shown on the status page | 7, 12 |
| 16. Packet mode | ◐ Started | Receive, relay and transmit M17 packets | See [below](#packet-mode-stage-16) | 7, 12, 15 |
| 17. A second radio | ◐ Started | The same hotspot on a Raspberry Pi with an SX1255 board | Stages 3, 8, 10 and 11 are repeated with that radio, with a transmit watchdog of its own; see [below](#a-second-radio-stage-17) | 16, the board |
| 18. FPGA | ◇ Planned | Move signal processing into the FPGA, one block at a time | Each block equals the software bit for bit: see the [FPGA plan](https://jim-wyatt.github.io/m17-pluto/fpga.html) | 1 to 16 |

**No FPGA work starts before stages 1 to 16 are done.** The software is the
reference that every FPGA block is compared with, so an error in it would be
copied into hardware.

Stages 8 to 11, 13, 14, 16 and 17 need hardware. The steps for 8 to 11 are in
[bench tests](docs/bench-tests.md), and those for 8a in
[Contributing](CONTRIBUTING.md#try-the-files-of-the-draft). If you have it, a measurement is
the most useful thing you can send: see
[Contribute](https://jim-wyatt.github.io/m17-pluto/contribute.html).

## PlutoSky R1 (stage 14)

At the end of this stage the hotspot runs on the R1, on its own network socket. The
ADALM-Pluto becomes the test radio: it runs
[SDRangel](https://github.com/f4exb/sdrangel), whose M17 transmitter and receiver
are not ours. Until now the Pluto's receiver has mostly heard the Pluto itself, and a
transmitter and a receiver by the same authors can share a mistake. Its transmitter has
been read by programs that are not ours, through a cable and attenuators.

The steps are in order, and one that fails stops the ones after it. Each is passed
when all of it holds:

- **1. Prepare, without the board.** A [memory card](device/r1/README.md) starts the R1
  with our watchdog and hotspot on it (done in an emulator), and nothing is written to
  the board's internal flash, so taking the card out undoes everything. The install
  scripts can put the programs on that card (done there too). SDRangel decodes a file made
  by our transmitter, and we decode one made by SDRangel ([done](docs/bench-tests.md#sdrangel)).
- **2. Bring-up, receiving only.** Loads are on both transmit ports. The download
  matches the maker's checksum, and the board starts from the card. It has its own
  password, SSH identity and network address, and nobody on the network can reach the
  radio without a password. The hotspot reads back the rates it needs, 3.072 MS/s and
  384 kS/s, on the first receiver. The watchdog switches the transmitter off after a
  start. A dry run and an hour of receiving have no gap or overrun.
- **3. Bring-up, transmitting into a load.** Stage 8 is repeated, with the network cable
  pulled instead of the USB cable. The second transmit port stays silent while the first
  one sends. Level and frequency are measured as in stage 9.
- **4. The two radios together.** They are joined through attenuators, never a plain
  cable: at least 30 dB in each direction, and more for an R1 with transmit amplifiers.
  SDRangel on the Pluto shows the right callsign and clear speech from the R1. The R1
  decodes ten of ten transmissions from SDRangel, with no frame lost, and also a text
  message and a bit error rate test. The R1 can send a text message only after
  stage 16.
- **5. Cutover.** Steps 1 to 4 have passed, and stage 10 has been repeated on the R1. It
  comes up by itself after ten power cuts, with the transmitter off each time. It has
  run for a week, linked to a reflector, without an unplanned restart. Going back has
  been tried once: the Pluto, with its installed hotspot, takes over again.

**After the cutover** a new version stays on the R1 only if it and SDRangel on the Pluto
have heard each other, as in step 4. Otherwise the one before goes back. The Pluto stays a supported radio: each
release is started on it too, and the program for it stays the same file.

### What the maker's files say

Read on 28 December 2026 in the
[maker's repository](https://github.com/OpenSourceSDRLab/PlutoSky-R1), with firmware
v0.38 for the memory card. Nothing here has been tried on a board.

| Finding | What follows |
|---|---|
| The firmware is Analog Devices' for the Pluto, adapted. The names of the radio's parts, the filter that divides the rate by 8 and the address of the transmit path are the same | The hotspot and the watchdog should run unchanged. Step 2 shows it |
| The board says it is an "Analog Devices PlutoSDR", and every board has the same serial number | Programs cannot tell it from a Pluto. Tell them apart by address |
| **It contains `update_from_github.sh`, which fetches Analog Devices' own firmware and writes it to the flash** | Never run it on an R1. That firmware is for a different chip and can leave the board unable to start |
| Password, SSH identity, address and the start-up script are kept in the internal flash, even when the board starts from the card | [Our card](device/r1/README.md) has its own |
| On the network socket it takes an address from the router. The radio service, `iiod`, asks for no password | Set a password and close `iiod` before the socket is connected: anyone who reaches it can transmit |
| Over USB it has the Pluto's address, 192.168.2.1 | Connect the R1 through its network socket and power it from its DEBUG socket. Then both can be in use |
| Two receivers and two transmitters are switched on | The hotspot already uses only the first and turns down both transmitters. Step 3 measures it |
| The standard version has amplifiers behind the transmit ports. There is one without | An R1 with amplifiers sends far more than the settings say |
| The maker's test designs for the FPGA transmit as soon as they start | Loads on both ports before trying one |

SDRangel's documentation says that its M17 parts exist only on Linux. Version 8.4.0
has a package for Ubuntu 26.04.

## Packet mode (stage 16)

Done when all of these hold:

- **Receive (done in software).** Packet transmissions decode to the exact bytes sent, from the
  conformance vectors and from a recording made by another program. With a bad
  CRC, a missing or extra frame, or a transmission cut short, nothing is
  delivered.
- **Transmit.** A receiver that is not ours decodes our packet transmit file
  exactly, in software, and the conformance vectors for encoding pass (all done in
  software). Then a real radio shows a text message sent through the hotspot.
- **Relay.** From the radio, only packets from the callsigns in `relay_from` go
  to the reflector, unchanged. From the reflector, a packet goes on the air only
  with transmitting switched on, after both of its CRCs are checked, when the
  channel is clear, and never in the middle of a voice transmission. A packet
  marked as encrypted is dropped in both directions. All of this is done in software.
- **Limits (done in software).** No transmit limit changes. Packets from the reflector are limited
  in number per minute, and a test shows that a flood of them cannot hold the
  transmitter on.
- **Hostile input (done).** Fuzzers cover the packet datagram from the reflector and
  the packet frames from the air. Length, counters and type are bounds-checked,
  and nothing panics.
- **Status page (done in software).** It shows who sent a packet, to whom, its type and size, and
  the text of a text message, with everything from the air escaped and cut to
  length.
- **Bit error rate test.** A bench tool counts the errors of one (done in software), and
  another sends one into a load (done with one Pluto, and read through attenuators by
  [programs that are not ours](docs/bench-tests.md#a-loop-into-another-receiver)). The hotspot
  does neither.
- **Reflector.** A packet sent to a reflector's parrot comes back with the same type
  and contents. This works with a simulated reflector, which treats packets as a
  recorded real one did.

## A second radio (stage 17)

The board is the M17 Project's [SX1255 HAT](https://github.com/M17-Project/SX1255_HAT-hw),
which has no transmit amplifier. The parts that need no board are done. The hotspot can
now receive and transmit with this radio, but none of this has been tried on a chip.

- **Setting the chip up to receive (done in software).** The registers are checked against
  the datasheet, with a simulated chip that can fail at every step. Another program's
  transmission decodes from samples in the chip's format.
- **The wires on Linux (done in software).** SPI, the reset pin and the samples, which
  arrive like sound from a sound card. The hotspot receives with this radio if
  [the configuration](docs/configuration.md#the-sx1255-board) says so. SPI and the reset
  pin work in an emulated Raspberry Pi with its own Linux and the board's overlay. The
  samples need the board, as the emulator has no clock for them.
- **The crystal (done in software).** The hotspot measures how fast the samples come, and
  does not transmit with a crystal that is not the right kind.
- **Transmitting, with a watchdog (done in software).** The same ten channels, time
  limits, power limit and off-by-default rule as for the Pluto. A program of its own
  switches the chip off when the hotspot hangs or ends, and the hotspot does not transmit
  without it. What stays open is a crash of
  Linux itself: [the configuration](docs/configuration.md#transmit-with-the-sx1255-board)
  says what happens then.
- **A check of a new board.** [`board_check`](docs/bench-tests.md#what-works-on-a-new-board) is
  ready for the first board with an SX1255. It has only met a pretended one.
- **On the board.** The [first steps](docs/bench-tests.md#the-sx1255-board), then stages 3,
  8, 10 and 11, repeated. The output power has to be
  measured before anything else is connected than a dummy load.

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
- **A spin-off board: in design, apart from these stages.** This project is about
  the Pluto and M17's reference hardware. The
  [website](https://jim-wyatt.github.io/m17-pluto/board.html) shows a model of the board.
  It has not been built.
- **Other radios or boards: undecided.** Reports are welcome.
