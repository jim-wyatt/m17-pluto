# Changelog

All notable changes to this project are written here. The layout follows
[Keep a Changelog](https://keepachangelog.com/en/1.1.0/), and versions follow
[Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]

### The status page

- It says what to try when something is wrong, with a link to the troubleshooting guide, and
  explains its words. Older entries have a date, errors in the log are marked, and a button
  copies the log for a bug report.
- Long messages, such as a refusal to transmit, keep their end: up to 320 characters instead of
  200.

### With a Pluto

- **Fixed: a burst at every start, also to receive only.** When the hotspot set the sample
  rate, the radio chip calibrated its transmitter and sent a test tone for about 11 ms, far
  above the limit of -20 dB and whatever the attenuation was. An independent receiver on the
  cable found it on 1 January 2027. `v0.1.0-alpha.1` and everything before it does this.
  Now every program here switches that calibration off before it sets anything, and the same
  receiver saw nothing in three starts. The signal measured as before.
  After a power cut, when the chip has no calibration for our frequency, the hotspot started
  by itself, to receive only, and the receiver saw nothing on the channel or near it: a burst
  left over would be at least 51 dB weaker than the old one. The first voice then arrived whole, 250 of 250
  frames, with a deviation of 2395 Hz. But the image, a weak mirror copy of the signal
  inside the channel, was 35 dB below the signal, where it had been more than 41 dB below
  before the power cut. The probable reason is that the chip then has only a calibration
  made for 2.45 GHz. That is concluded from the driver's source, not measured. This was one
  power cut.
  The Pluto still transmits for some seconds at every power-up, before any program of ours runs.
  The setting stays until the Pluto restarts, so another program, such as SDRangel, then
  transmits without this calibration, too.
- The transmitter was measured through a cable and attenuators into that receiver: voice,
  text messages and bit error rate tests were read by programs that are not ours. The
  numbers are in [Status and limits](README.md#status-and-limits).
- After the watchdog has failed its check, the hotspot checks it again after 5, 10, 20 and 40
  minutes and then every hour, instead of every 5 minutes.
  The log then says `the transmit watchdog works` where it said `works again`.
- `bert_tx` also waits after sending if the last check of the watchdog failed.
- The JSON of the status page has a new key, `guard`. It is `null` with a Pluto.

### In the source, never tried on hardware

- With the M17 Project's SX1255 board, the hotspot measures the board's crystal before it
  transmits, and transmits nothing with a wrong one. So it cannot transmit in about the first
  11 s.
- With that board the hotspot also starts without its watchdog, and then only receives.
- It works with an SX1255 board that has a
  [transmit guard of its own](docs/configuration.md#a-board-with-a-transmit-guard):
  it gives that guard a sign of life, and shows what it reports. One reason not to
  transmit can be that the board's second sign of life is missing.
- It works with a guard that can cut the radio's supply. Then the hotspot ends with
  [exit code 75](docs/configuration.md#when-the-guard-cuts-the-supply), so that a start script can
  switch the supply off and on.
- A report of the guard that was on its way while a transmission began does not end that one.
- The log of `sx1255-watchdog` does not fill up while the board has no supply.
- The armv7 programs work with an SX1255, too, for a 32-bit system on a Raspberry Pi. That
  makes the Pluto's program 18 % larger, and changes nothing that a Pluto does.
- [Start scripts](docs/configuration.md#an-image-of-your-own) for a system without systemd.
  With them the hotspot only receives, unless transmitting is switched on in two places.
- A bench tool, `board_check`, says what works on a new board with an SX1255, and what does
  not. It never transmits. It plays nothing, or only zeros if you ask for that.
- Bench tools for an SX1255: `pace` prints how fast its samples come, and `signal_tx` sends
  test signals into a dummy load.
- A bench tool, `loop_check.py`, judges a [test loop](device/bench/README.md#judging-a-test-loop)
  by the list of what was sent and the report of another receiver. It uses no radio.

## [0.1.0-alpha.1] - 2026-12-31

The first preview. [Status and limits](README.md#status-and-limits) says what was
measured, and what was not.

### Receiving

- Receives M17 voice with an ADALM-Pluto and logs who is talking.
- Decodes signals made by jancona/m17, OpenRTX and SDRangel, and is tested with the M17
  Project's [test vectors](docs/conformance.md).
- Reads IQ recordings in place of the radio, and `listen --record` makes them.
- `radio.can` relays and echoes only one channel access number.
- `calibrate` measures how far a Pluto is off frequency with a known carrier, and prints
  the `ppm` to set.

### Reflector

- Passes your callsign, and others you list, to one reflector: voice, voice with text or position,
  streams of data, and packets such as text messages. Encrypted packets are not passed.
- What another hotspot or a repeater sends on the channel is not relayed, so that two
  hotspots cannot pass the same transmission on for ever.
- When a reflector refuses the link, it asks again after a minute, and then less and less
  often, down to once an hour.
- `reflector.legacy_destination` is for reflectors that run urfd, or mrefd before
  version 1.0.
- A simulated reflector, to try the hotspot without the internet.

### Transmitting

- Off unless switched on in the settings and on the command line.
- Sends what comes from the reflector, and `ECHO`: a transmission addressed to it is sent
  back to you.
- Limited to ten channels of one US region's band plan, 180 s for a transmission, 10
  minutes in any 15, and a gain of at most -20 dB.
- A watchdog on the Pluto switches the transmitter off if the hotspot cannot. The hotspot
  sees after every transmission whether it still works, and does not transmit without it.
- `transmit.packets` also sends [packets from the
  reflector](docs/configuration.md#packets-from-the-reflector): text messages and APRS,
  others only if listed, at most 6 a minute. It is off by default.
- A transmission from the reflector whose source is not a callsign does not go on the air.
- The transmit signal can be written to a file. The M17 receivers of OpenRTX and SDRangel
  decode it, in software.

### Status page

- Shows who is talking, the reflector link, the radio, the transmitter, the last stations
  heard, text and position, the load and the log. It only reads, and is off unless
  configured.

### On the Pluto

- The same program runs on the Pluto and starts at power-up. If it ends by itself, it
  is started again after 10 s, or after 5 minutes if it may transmit.
- `device/install-hotspot.sh` installs and updates it. The new program checks the settings
  first: if it refuses them, the one that is there goes on.
- `m17-tunnel` lets a hotspot on the Pluto reach a reflector through the computer it is
  plugged into.

### Tools for tests

- `--check` checks the settings without a radio and says what they mean.
- Scripts that check on a real Pluto that its transmitter always stops
  (`device/bench/limits.sh`), also when the USB cable is pulled (`device/bench/pull.sh`).
  They transmit, into a cable or a dummy load.
- Bench tools, in the source only, that receive M17's
  [bit error rate test](docs/bench-tests.md#bit-error-rate) and
  [send one](docs/bench-tests.md#send-one-into-a-load) into a dummy load.
- A checklist of [bench tests](docs/bench-tests.md) on real hardware.

### In the source, never tried on hardware

- The M17 Project's SX1255 board on a Raspberry Pi as the radio, with a transmit watchdog
  of its own.
- `device/r1/make-card.py` makes a memory card that starts a PlutoSky R1 with the watchdog
  and the hotspot, and leaves the board's own flash alone. It was tried in an emulator.
- Scripts that build M17 firmware for the Radtel RT-950 Pro.

### On the website only

- A [page about a spin-off board](https://jim-wyatt.github.io/m17-pluto/board.html), a
  hotspot board in design, with a 3D view. It has not been built and is not for sale.
