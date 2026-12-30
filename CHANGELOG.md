# Changelog

All notable changes to this project are written here. The layout follows
[Keep a Changelog](https://keepachangelog.com/en/1.1.0/), and versions follow
[Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]

Nothing has been released yet. This is what the first version has so far. It has
not been tried with a real handheld, and has transmitted only through a cable.

### Added

- An M17 receiver and transmitter for the ADALM-Pluto, in software.
- The `hotspot` program: passes the callsigns you list to a reflector, and can
  send reflector traffic out on the air.
- Text and position that take turns during a transmission are passed to the reflector
  as one transmission. It used to be split at every change.
- Echo: a transmission addressed to `ECHO` is sent back to you.
- A read-only status page, off unless configured: the reflector link, who is
  talking, the radio, the transmitter, the last stations heard, the load and the
  log. It says so when the hotspot behind it is not responding.
- Without the right password, the status page says which user name to use and where the
  password is.
- A log that cannot be written, because its reader has gone or the disk is full,
  does not stop the hotspot.
- When a reflector refuses the link, the hotspot asks again after a minute, and
  then less and less often, down to once an hour. The status page shows when.
- `--check` checks the configuration without a radio and says what it means. It
  refuses an enabled transmitter on a channel that is not allowed, and a hotspot
  on a Pluto then does not start. `--help` and `--version`.
- Transmitting is off unless switched on in the configuration and on the command
  line. It is limited to ten channels, 180 seconds and about -11 dBm, with a
  watchdog on the Pluto that switches the transmitter off if the hotspot cannot.
- The transmitter is on for at most 10 minutes in any 15, whoever sends. Then it rests
  for up to 6 minutes, and the log and the status page say so.
- After every transmission the hotspot sees whether the watchdog still works. If it
  does not, nothing is transmitted until it does, and the log and the status page
  say so. This leaves about 1.4 s between two transmissions. The watchdog leaves a
  mark, so that no other program passes for it. It has to be as new as the hotspot.
- The receiver, the transmitter and the coding are tested with the M17 Project's
  [test vectors](docs/conformance.md).
- Packets, such as text messages, are passed from the radio to the reflector, if they
  come from a callsign in `relay_from`, are whole and are not encrypted. The log says
  who sent them, their size and their type, and the status page also shows the text of
  a text message. Those from the reflector are checked and shown. Until a packet from the
  radio has ended, the hotspot does not transmit: it used to take the channel for free
  after a quarter of a second.
- `transmit.packets` also transmits [packets from the
  reflector](docs/configuration.md#packets-from-the-reflector). It is off by default. Text
  messages and APRS go out, others only if listed in `transmit.packet_types`: at most 6 a
  minute, on a clear channel and after voice. The log and the status page say what
  became of each that was taken. What is in them is not checked. OpenRTX's receiver
  decodes them in software, and no radio has yet.
- The status page shows the text and the position that a station sends next to its
  voice, and, like the log, a channel access number other than 0 and streams that are
  not plain voice. Text and position are not written to the log.
- What another hotspot or a repeater sends on the channel is not passed to the
  reflector: two hotspots on one channel could otherwise pass the same transmission
  on for ever. The status page says when relaying stops in the middle.
- A transmission from the reflector whose source is not a callsign does not go on the
  air.
- Streams that carry only data are passed from the radio to the reflector, unchanged and
  under the same rules as voice. When the end of a stream with data is not received,
  its last received frame becomes the last one. It used to be followed by a frame of
  silence for voice, which is no data that anybody sent.
- `radio.can` relays and echoes only one channel access number.
- `reflector.legacy_destination` is for reflectors that run urfd, or mrefd before
  version 1.0. They pass on only what is addressed to them.
- A bench tool that receives M17's bit error rate test, from the Pluto or a recording,
  and [counts the wrong bits](docs/bench-tests.md#bit-error-rate).
- A bench tool that [sends such a test](docs/bench-tests.md#send-one-into-a-load) with a
  Pluto into a dummy load, or writes it to a file. It has not been tried with a radio. The
  hotspot does not send it.
- Fewer frames and packets are lost near the limit of reception. In simulation at 8 dB
  of signal to noise, one voice frame in 3000 is lost instead of one in 400.
- The log no longer promises an echo of a transmission with data, which never came.
- The status page no longer shows less load for the whole system than for the hotspot.
- When the hotspot starts to hear a transmission in the middle, it knows who is talking
  after six frames (0.24 s). It took up to eleven.
- When the USB link is lost during a transmission, the Pluto switches its transmitter
  off by itself, and can transmit again about half a minute later.
- `device/install-watchdog.sh` installs and updates the watchdog. The Pluto starts it
  again if it ends.
- A transmission that is cut off fades out like any other.
- If a part that works with the radio hangs, the hotspot ends, so that the Pluto can
  start it again.
- Scripts that check on a real Pluto that its transmitter always stops
  (`device/bench/limits.sh`), also when the USB cable is pulled
  (`device/bench/pull.sh`). They transmit, into a cable or a dummy load.
- `device/r1/make-card.py` makes a memory card that starts a PlutoSky R1 with the watchdog
  and the hotspot, and leaves the board's own flash alone. Tried in an emulator only.
- The hotspot can receive and transmit with the M17 Project's SX1255 board on a Raspberry
  Pi (`uri = "sx1255:"`). It has never been tried with a real board. To transmit it needs
  `sx1255-watchdog`, a program that switches the transmitter off if the hotspot does not.
- `radio.ppm` is -25 to 25 for a Pluto and -3 to 3 for an SX1255. It could be up to 200,
  which could move the transmitter by 88 kHz, also onto 441.000 MHz.
- IQ recordings can be used in place of the radio, and the transmit signal can be
  written to a file. The M17 receivers of OpenRTX and SDRangel decode that file, in
  software.
- The hotspot can run on the Pluto itself, start at power-up, and reach a
  reflector, by name, IPv4 or IPv6 address, through the computer it is plugged
  into (`m17-tunnel`). It takes less than half of the 896 KB of storage that a Pluto
  has for it.
- A simulated reflector, to try the hotspot without the internet.
- A checklist of [bench tests](docs/bench-tests.md) on real hardware.
- `listen --record` names the file by date, frequency and gain when given a
  directory, stops at a size limit, and keeps listening when the disk is full.
- `calibrate` measures how far a Pluto is off frequency with a known carrier, from
  the radio or a recording, and prints the `ppm` to set.
- Optional scripts that build M17 firmware for the Radtel RT-950 Pro. That
  firmware has not been flashed or tried by this project.
- The website shows a 3D view of a hotspot board in design. It has not been built and is
  not for sale.
- Forms to report how it did with your radio or board, and for ideas and questions.
