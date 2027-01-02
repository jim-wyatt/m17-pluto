# M17 hotspot for the ADALM-Pluto, in Rust

[![CI](https://github.com/jim-wyatt/m17-pluto/actions/workflows/ci.yml/badge.svg?branch=main)](https://github.com/jim-wyatt/m17-pluto/actions/workflows/ci.yml?query=branch%3Amain)
[![CodeQL](https://github.com/jim-wyatt/m17-pluto/actions/workflows/codeql.yml/badge.svg?branch=main)](https://github.com/jim-wyatt/m17-pluto/actions/workflows/codeql.yml?query=branch%3Amain)
[![Fuzz](https://github.com/jim-wyatt/m17-pluto/actions/workflows/fuzz.yml/badge.svg?branch=main)](https://github.com/jim-wyatt/m17-pluto/actions/workflows/fuzz.yml?query=branch%3Amain)
[![OpenSSF Scorecard](https://api.scorecard.dev/projects/github.com/jim-wyatt/m17-pluto/badge)](https://scorecard.dev/viewer/?uri=github.com/jim-wyatt/m17-pluto)
[![OpenSSF Best Practices](https://www.bestpractices.dev/projects/18930/badge)](https://www.bestpractices.dev/projects/18930)
[![Licence: GPL-3.0-or-later](https://img.shields.io/badge/licence-GPL--3.0--or--later-blue)](LICENSE)

M17 is an open digital voice mode for amateur radio, and a hotspot is a low-power
station at home that links your handheld to other stations over the internet. This one
uses an ADALM-Pluto as its radio, and runs on a Linux PC or on the Pluto itself.

<!-- site:experimental -->
**It is experimental: a preview, for tests with a cable or a dummy load. It has not
yet received a real handheld, and has transmitted only into a cable or a dummy load.**
<!-- /site:experimental -->

Downloads are on the [releases page](https://github.com/jim-wyatt/m17-pluto/releases).
You need not compile anything.

![The status page: a station heard on the radio, the reflector link, the radio, the transmitter and the last stations heard](docs/status-page.png)

The status page, shown with made-up example data.

The website, with how it works and the plan for the FPGA:
<https://jim-wyatt.github.io/m17-pluto/>

**Contents:** [quick start](#quick-start-receive) ·
[what is supported](#what-is-supported) · [ECHO](#hear-yourself-echo) ·
[reflector](#link-to-a-reflector) · [transmitting](#transmitting) ·
[status page](#status-page) · [on the Pluto](#run-it-on-the-pluto) ·
[troubleshooting](#troubleshooting) · [status and limits](#status-and-limits)

What it does:

- receives M17 voice and logs who is talking;
- relays your callsign, and others you list, to one reflector, and can transmit what
  the reflector sends;
- records a transmission addressed to `ECHO` and sends it back to you;
- serves a read-only status page;
- keeps the transmitter off unless you switch it on in two places.

What to know before you start:

<!-- site:warnings -->
- **Transmitting is limited to ten channels of one US region's band plan**
  (SERA, 440.925 to 441.175 MHz). If that plan is not yours, do not transmit with
  it. You can still receive.
- **Never connect a handheld's antenna socket to the Pluto.** It destroys the
  input.
- Nothing has been transmitted into an antenna. Never do so without a 70 cm
  filter: one Pluto's own receiver heard the third harmonic only about 5 dB below
  the signal. Harmonics have not been measured with an instrument, nor frequency
  accuracy.
- **The Pluto switches its own transmitter on at every power-up**, until the
  hotspot or the [watchdog](device/README.md#transmit-watchdog) switches it off. Keep
  a dummy load on the transmit port, also to receive only.
- **The published `v0.1.0-alpha.1` makes the Pluto send a burst at every start**, also to
  receive only: about 11 ms, far stronger than the limits below allow. It is the radio
  chip's own calibration. The development version prevents it. No release has the fix yet.
- Packets, such as text messages, go from the radio to the reflector. The other way
  they are only [shown](#status-page), unless you
  [switch it on](docs/configuration.md#packets-from-the-reflector). No M17 radio has
  received one yet.
<!-- /site:warnings -->

## What you need

| For | You need |
|---|---|
| Trying it on a recording | A computer with Ubuntu 26.04 on x86_64, or Windows with WSL2 running it |
| Receiving | Also an ADALM-Pluto (tested with firmware v0.40), a dummy load for its transmit port, and an M17 radio |
| Transmitting | Also an amateur radio licence, a dummy load, and the [transmit watchdog](device/README.md#transmit-watchdog) on the Pluto |

The receive frequency can be set from 70 MHz to 6 GHz, but your Pluto has to
tune there. A stock Pluto tunes 325 to 3800 MHz.

## Quick start: receive

Start [from the download](#from-the-download), or
[build from source](#build-from-source). Then [listen](#listen).

### From the download

For a PC with Ubuntu 26.04 on x86_64, or Windows with WSL2 running it.

1. Install ADI's libiio 1.0. Ubuntu's own libiio is too old, and the program does
   not start without this one:

   ```bash
   sudo apt install curl
   curl -LO https://github.com/analogdevicesinc/libiio/releases/download/v1.0.0/libiio-1.0.0.g9a92966-Linux-Ubuntu-26.04.deb
   sudo apt install ./libiio-1.0.0.g9a92966-Linux-Ubuntu-26.04.deb
   ```

2. Download, check and unpack. In place of `X.Y.Z` put the version that the
   [releases page](https://github.com/jim-wyatt/m17-pluto/releases) shows, without
   the `v`, such as `0.1.0-alpha.1`:

   ```bash
   v=X.Y.Z
   url=https://github.com/jim-wyatt/m17-pluto/releases/download/v$v
   curl -fLO "$url/m17-hotspot-$v-x86_64.tar.xz" -O "$url/SHA256SUMS"
   sha256sum --check --ignore-missing SHA256SUMS
   tar -xf m17-hotspot-$v-x86_64.tar.xz
   cd m17-hotspot-$v-x86_64
   ```

   This finds a damaged download. To also check who built it, see
   [check a download](SECURITY.md#check-a-download).

3. Make your configuration. Open `hotspot.toml` and set `callsign`:

   ```bash
   cp hotspot.example.toml hotspot.toml
   nano hotspot.toml
   ./hotspot hotspot.toml --check
   ```

   With `W1AW` as the callsign, the check prints:

   ```text
   hotspot.toml is fine
   W1AW on 441.1500 MHz, radio at ip:192.168.2.1
   reflector: none, only listening to the radio
   web page: off
   transmitter: off, it needs enabled = true under [transmit] and also --transmit
   ```

4. Optional, and no Pluto needed: decode the recording that comes with it. Another M17
   program made it. After the file's name come its format, its sample rate, and how far off
   centre the signal is, in Hz.

   ```bash
   ./hotspot hotspot.toml --iq recording.cs16 cs16 125000 0
   ```

   After the summary it prints:

   ```text
   recording: playing recording.cs16, not listening to a radio
   RF: N0CALL -> @ALL
   RF: end, 0.8 s, 0 of 20 frames lost
   recording: finished
   ```

### Build from source

1. Install the tools, libiio and Rust:

   ```bash
   sudo apt install build-essential pkg-config cmake clang libclang-dev curl git
   curl -LO https://github.com/analogdevicesinc/libiio/releases/download/v1.0.0/libiio-1.0.0.g9a92966-Linux-Ubuntu-26.04.deb
   sudo apt install ./libiio-1.0.0.g9a92966-Linux-Ubuntu-26.04.deb
   curl --proto '=https' -sSf https://sh.rustup.rs | sh    # if you do not have Rust
   . ~/.cargo/env
   ```

2. Download and build:

   ```bash
   git clone --recurse-submodules https://github.com/jim-wyatt/m17-pluto.git
   cd m17-pluto
   cargo build --release -p hotspot
   ```

3. Make your configuration as in step 3 above, with `target/release/hotspot` in
   place of `./hotspot`.

4. Optional, and no Pluto needed: decode the recording that comes with the source.

   ```bash
   target/release/hotspot hotspot.toml --iq crates/m17-radio/tests/data/jancona_voice_125k.cs16 cs16 125000 0
   ```

### Listen

From here on, `./hotspot` is the program of the download. If you built it, type
`target/release/hotspot` instead.

1. On Windows, first install Analog Devices'
   [USB driver for the Pluto](https://github.com/analogdevicesinc/plutosdr-m2k-drivers-win/releases).
   Then plug in the Pluto, check that it answers, and start the hotspot:

   ```bash
   iio_info -u ip:192.168.2.1
   ./hotspot hotspot.toml
   ```

   It should print a line like this, with your Pluto's name, and then:

   ```text
   radio: ..., firmware v0.40, listening on 441.1500 MHz, transmitter off
   radio: ready, key your M17 radio on 441.1500 MHz to see it here
   ```

2. Set your M17 radio to 441.150 MHz (or the frequency you configured), use low
   power, and talk. You should see an `RF:` line with your callsign, and another
   when you stop. Press Ctrl+C to stop the hotspot.

If the radio does not answer, or nothing is decoded, see
[Troubleshooting](#troubleshooting). To watch in a browser, switch on the
[status page](#status-page).

## What is supported

This has been tried with a Pluto, through a cable or into a dummy load, without a handheld:

- one ADALM-Pluto with firmware v0.40;
- the program on one PC with Ubuntu 26.04 on x86_64, in WSL2;
- the program on that Pluto itself.

Everything else has not been tried: Ubuntu without WSL2, other Linux systems,
other Plutos and firmware, the PlutoSky R1, and the SX1255 board. Other Linux
systems may not have libiio 1.x; you would have to
[build libiio from source](https://github.com/analogdevicesinc/libiio). macOS is
untested. On Windows, use WSL2.

Reports are welcome, whether it worked or not: [open an
issue](https://github.com/jim-wyatt/m17-pluto/issues/new/choose). Issues are
public, so replace callsigns and remove passwords. One person maintains this, in
spare time, with no promised time for an answer or a fix. Report security problems
privately: [SECURITY.md](SECURITY.md) has its own times for those.

## Hear yourself (ECHO)

Send a transmission to the destination `ECHO` and the hotspot sends it back when
you stop. It does this only for callsigns it would relay: your own, unless
`relay_from` says otherwise.

For this, set `enabled = true` under `[transmit]` in `hotspot.toml`. Nothing
transmits unless `--transmit` is also given.

### First into a file

This needs no radio and transmits nothing. It does need the
[source and Rust](#build-from-source), as the tool that makes the test transmission is
not in the download. (With a `[reflector]` section the hotspot would still link to it.)

Make a test transmission from your callsign to `ECHO`, then let the hotspot answer it
into a file. Replace `W1AW` with the callsign in your `hotspot.toml`.

```bash
cargo run --release -p m17-radio --example generate -- echo.cs16 384000 75 W1AW ECHO
target/release/hotspot hotspot.toml --iq echo.cs16 cs16 384000 0 --transmit --tx-iq reply.cs16
```

After the summary:

```text
TX: writing to reply.cs16, not to a radio
recording: playing echo.cs16, not listening to a radio
RF: W1AW -> ECHO, echo
RF: end, 3.0 s, 0 of 75 frames lost
recording: finished
TX: W1AW, echo
TX: end, 3.1 s, 0 frames replaced by silence
```

`reply.cs16` now holds what would have gone on the air.

### Then on the air

This transmits. Read [Transmitting](#transmitting) first. Then:

```bash
./hotspot hotspot.toml --transmit
```

The start-up summary should say `transmitter: on`, followed by
`TX: the radio transmits on 441.1500 MHz, gain -30 dB`. On your radio, set the
destination to `ECHO`, talk, and release. The log should show the same `RF:` and
`TX:` lines as above, and the status page shows `On the air` while it sends.
This has not yet been done with a real handheld.

## Link to a reflector

Uncomment and fill in the `[reflector]` section of `hotspot.toml`:

```toml
[reflector]
host = "reflector.example"   # the reflector's host name or IP address
module = "A"
name = "M17-ABC A"           # its name, shown on radios
```

The module is a letter from A to Z: each one is a separate channel on the reflector.
Find the host and module in a published M17 reflector list, or ask whoever runs
the reflector.

- Only your own callsign is relayed from the radio. To allow others, set
  `relay_from = ["W1AW", "N0CALL"]`. Any suffix or country prefix matches.
  You are responsible for what goes out under your callsign.
- On the link your callsign carries an `H` in the ninth place, as other hotspots
  do.
- `listen_only = true` relays nothing from the radio.
- Without `--transmit`, traffic from the reflector is only logged.

When the channel is busy, a transmission from the reflector can lose its beginning, see
the [limits](#status-and-limits).

If the hotspot runs on a Pluto, see [Internet for a Pluto](#internet-for-a-pluto).

## Transmitting

Transmitting needs all of these:

1. An amateur radio licence that covers it.
2. A dummy load on the transmit port. An antenna is [stage 13](ROADMAP.md#stages), and
   never without a 70 cm filter.
3. `frequency_mhz` set to one of the ten channels: 440.925, 440.950, 440.975,
   441.025, 441.050, 441.075, 441.100, 441.125, 441.150 or 441.175.
4. The [transmit watchdog](device/README.md#transmit-watchdog) running on the
   Pluto.
5. Both `enabled = true` under `[transmit]` and `--transmit` on the command line.

`./hotspot hotspot.toml --check` refuses an enabled transmitter on
another frequency. It cannot check the watchdog; the hotspot does that when it
starts and after every transmission. If the watchdog fails, the hotspot
[refuses to transmit](docs/troubleshooting.md#tx-transmitting-is-refused-until-the-transmit-watchdog-passes-a-check-)
until it works again.

Limits in the software: no transmission longer than 180 s, then a pause of 10 s, at
most 10 minutes on the air in any 15, and a gain of at most -20 dB. That should be about
-11 dBm on a Pluto, by its maker's figures; it has not been measured. The default is
-30 dB. These limits hold for this program only. The Pluto itself can tune and transmit far outside
them.

<!-- site:handheld -->
**Never connect a handheld's antenna socket to the Pluto's input.** A 1 W
handheld will destroy it. Use a dummy load and some distance, or about 60 dB of
suitably rated attenuation. If another program transmits through a cable from the
Pluto to its own receiver, put 30 dB of attenuation in the cable.
<!-- /site:handheld -->

Legal notes:

- You are responsible for what your station sends.
- In the USA it is open whether a hotspot may transmit voice unattended (47 CFR
  97.109(d)). Listen to it while it can transmit, and be able to switch it off.
  Other countries have other rules.
- The ten channels are the hotspot channels of the SERA band plan, in the
  south-eastern USA. Elsewhere they may be wrong or not allowed.
- The hotspot transmits under your callsign, in the M17 data. Whether that is
  enough identification under your rules (in the USA, 47 CFR 97.119) has not
  been settled.
- There is no warranty, see [LICENSE](LICENSE).

## Status page

The page shows who is talking, the reflector link, the radio, the transmitter,
the last twenty transmissions with their signal quality, the load and the log. Text
messages appear there with their text, whoever they are for.
When something is wrong it says what to try first, and it explains its words. A button
copies the log for a bug report. Callsigns, network addresses and perhaps file names are in it.
It is off unless `hotspot.toml` has a `[web]` section:

```toml
[web]
listen = "127.0.0.1:8017"
```

Then open <http://127.0.0.1:8017/> on the same computer. To listen on any other
address, set `password` (12 characters or more); the user name is `m17`.

The page only reads. It cannot change anything or switch the transmitter on.
There is no encryption: the password and everything shown cross the network in
the clear, so use it over the Pluto's USB cable or on a network you trust. For a
hotspot on the Pluto, see [Web page on the Pluto](device/README.md#web-page-on-the-pluto).

## Run it on the Pluto

The same program can run on the Pluto and start at power-up. You need a computer
with Linux, or WSL2 on Windows, that has ssh and xz, with the Pluto plugged into it
(the Pluto's usual password is `analog`).

### With the download

Set `v` and `url` as in the [quick start](#from-the-download), then:

```bash
curl -fLO "$url/m17-hotspot-$v-armv7.tar.xz" -O "$url/SHA256SUMS"
sha256sum --check --ignore-missing SHA256SUMS
tar -xf m17-hotspot-$v-armv7.tar.xz
cd m17-hotspot-$v-armv7
cp hotspot.example.toml hotspot.toml
nano hotspot.toml   # set callsign, and uri = "local:"
```

The radio line must start with exactly `uri = "local:"`. Before the first install,
do [this one step](device/README.md#before-the-first-install). Then:

```bash
device/install-hotspot.sh hotspot.toml
```

### Built from source

Cross-compile it on your computer:

```bash
sudo apt install pipx
pipx install --include-deps cargo-zigbuild
export CARGO_ZIGBUILD_ZIG_PATH=~/.local/bin/python-zig
rustup target add armv7-unknown-linux-gnueabihf
cargo zigbuild --release -p hotspot --target armv7-unknown-linux-gnueabihf.2.25
```

If `cargo zigbuild` is not found, run `pipx ensurepath` and open a new terminal.
Then set `uri = "local:"` and install it as above.

`ci/check.sh cross` builds the same, and also for 64-bit ARM (aarch64). No aarch64
board has been tried: that program can only use a radio on the board it runs on, such
as [an SX1255](docs/configuration.md#the-sx1255-board).

### After the install

[device/README.md](device/README.md) explains how to start, stop, update and
remove it, where its log is, and how to let it transmit.

Do not flash ADALM-Pluto firmware onto a PlutoSky R1. It is built for a
different chip and can leave the board unable to start. The R1's own firmware has a
script that does exactly that, `update_from_github.sh`: never run it there. The
[roadmap](ROADMAP.md#plutosky-r1-stage-14) has the plan for that board, and
[device/r1](device/r1/README.md) makes a memory card for it.

### Internet for a Pluto

A Pluto has no network but its USB cable. `m17-tunnel` lets a hotspot on it reach
one reflector through the computer it is plugged into, inside an ssh connection.
It carries nothing else, and works only while that computer is awake.

In the hotspot's configuration, uncomment `[reflector]`, `host` and `module`, set
`host = "127.0.0.1"` and the module, and install it again. Then, on the computer,
with the reflector's real host name in place of `REFLECTOR`:

```bash
./m17-tunnel REFLECTOR -- ssh root@192.168.2.1 /tmp/hotspot.run/m17-tunnel --board
```

`m17-tunnel` for the computer is not in the armv7 archive but in the x86_64 one.
From source, build it with `cargo build --release -p m17-net`; it is then
`target/release/m17-tunnel`.

`REFLECTOR` may be followed by `:PORT`. An IPv6 address with a port goes in
brackets, `[ADDRESS]:PORT`.

## Troubleshooting

| What you see | What to try |
|---|---|
| `radio: connecting to ip:192.168.2.1: ...; trying again` | Check the cable and the USB driver. Run `iio_info -u ip:192.168.2.1`. Use the IP address, not `pluto.local` |
| `Device or resource busy` | Another program has the radio, such as SDRangel or a second hotspot. Stop it |
| The radio is ready but shows nothing | Check the frequency and that the handheld is in M17 mode. Set [`ppm`](docs/troubleshooting.md#the-frequency-is-a-little-off) |
| `not relayed: callsign is not in relay_from` | Add the callsign to `relay_from` |
| `reflector: no answer from ...` | Check the host, port and module, your network and your callsign |

More in [docs/troubleshooting.md](docs/troubleshooting.md).

## How it works

```mermaid
flowchart LR
    pluto["Pluto"] <--> radio["m17-radio<br>(with iio)"]
    radio <--> phy["m17-phy<br>modem"]
    phy <--> hot["hotspot<br>relay, playback, transmit limits"]
    hot <--> net["m17-net"]
    net <-->|UDP| refl["reflector"]
    hot --> web["status page"]
    watchdog["tx-watchdog.sh<br>on the Pluto"] -.->|switches the transmitter off| pluto
```

| Part | Job |
|---|---|
| `iio` | A small wrapper around ADI's libiio |
| `m17-radio` | Reads and writes IQ samples: the Pluto, an SX1255, files and a simulated channel |
| `m17-phy` | Filtering, demodulation, synchronisation and transmit shaping. No I/O |
| `m17-sys` | Bindings to [libm17](https://github.com/M17-Project/libm17): framing, coding and callsigns |
| `m17-net` | The reflector link, a simulated reflector and `m17-tunnel` |
| `hotspot` | The program: relay rules, playback, transmitter control and the status page |

The hotspot has no voice codec. It passes Codec2 frames through unchanged.

## Status and limits

<!-- site:measured -->
Measured from 27 to 30 December 2026 with one ADALM-Pluto, firmware v0.40, its own
transmitter cabled to its own receiver at -40 dB:

- From the radio to a simulated reflector on the PC, for 90 minutes: 602
  transmissions of up to 8 s, 61,913 frames, all arrived exactly as sent.
- From that reflector to the radio, for 90 minutes: 673 transmissions arrived whole, and
  615 went on the air. The radio heard 608 of them whole, counted in frames; the first 79
  were also compared byte by byte. The limit of 10 minutes in any 15 left out 58 and cut
  off 5, and 2 were joined midway after such a rest.
- Both ran with the version before the hotspot could send packets.
- An earlier version received 291 transmissions of 1 to 160 s whole: 37,044
  frames, none lost.
- ECHO sent back all 75 frames of a test transmission.
- The hotspot used about 41 % of the Pluto's processor while receiving, and 3 to 4 MB of
  memory. An open status page added under 1 %.
- With the program killed while transmitting, the watchdog switched the
  transmitter off in about 1 s. A transmission of 196 s was cut off at 180 s. When
  a sender vanished, the transmitter was off after 2.6 s.
- In 100 transmissions of 0.2 to 2.6 s with the hotspot on the Pluto, and 20 with
  it on the PC, none was cut short, and the watchdog passed the check after each.
  When it was ended during a transmission, the hotspot refused the next one, until
  a check found it working again.
- When the Pluto cut its own USB link during a transmission, its transmitter was off
  after 0.9 s, three times of three, and each time it could transmit again after
  about half a minute.
- An earlier version on the Pluto reached a public reflector through the PC.
- On 31 December 2026, with a dummy load on the transmit port and nothing on the receive
  port, at -40 dB: all 5 test transmissions went out, with their 260 frames. When the
  sender vanished, the transmitter was off after 2.5 s, and with the hotspot killed
  after 1.0 s. A transmission of 196 s was cut off at 180 s. No receiver listened: this
  shows when the transmitter was on, not how good its signal was.
- With the USB cable pulled out by hand during a transmission, the transmitter was
  off 0.7 to 0.9 s after the last samples, three times of three.
- After each of three power cuts the hotspot on the Pluto started by itself. It listened, with
  the transmitter off, 6 s after power-up.
- The published `v0.1.0-alpha.1` was put on the Pluto over an older version, to receive only,
  and started by itself after a restart.
- A [bit error rate test](docs/bench-tests.md#send-one-into-a-load) of 60 s, sent from the
  PC, went out whole once in three tries. The two others had a gap. During one the PC went
  into standby, and during the other another program was started on it, but the cause has
  not been proven. Each time the transmitter was switched off properly.
- On 1 January 2027 these tests passed again, with the development version after that preview.
  The transmitter was off 2.5 s after the sender vanished, 1.1 s after the hotspot was killed,
  and 0.7 to 0.9 s after the PC lost the USB link, three times of three. The bit error rate
  test went out whole at the first try, with nothing else running on the PC. After three more
  power cuts the transmitter was off each time.
- On the same day the hotspot on the Pluto transmitted while the USB cable, its way to the
  reflector, was pulled out. Its signal ended after about 1.5 s, and the transmitter was off
  after 2.5 s. This was done once.
- In all of these tests the transmitter stopped by itself. Steps 1.1 to 1.4 of the
  [bench tests](docs/bench-tests.md), which are there to show that, have all been passed.

Also on 1 January 2027, a separate USB receiver listened to one Pluto, on 441.150 MHz,
through a cable and 60 dB of attenuators. Programs that are not ours read what it
recorded: SDRangel 8.4.0, m17-demod, which has the same M17 code, and dsd-neo. The level
setting was -40 dB unless said otherwise.
[How it was done, and the numbers](docs/bench-tests.md#a-loop-into-another-receiver).

- In a blind test, three voice transmissions and two text messages with random contents all
  arrived right. Only SDRangel read the texts.
- 170 s of voice and 20 transmissions of 1 s: all 4750 frames were read right by at least
  one of the programs.
- Bit error rate tests, at five level settings from -40 to -20 dB: m17-demod counted no wrong
  bit. The level
  followed the setting in steps of 4.95 to 5.08 dB, for steps of 5 dB.
- A transmission of 181 s ended by itself after 179.96 s, with an end marker. This was tried
  once.
- When the reflector's stream stopped without an end, the hotspot sent 1 s of silence and an
  end marker. This was tried once.
- With the hotspot killed, the signal stopped about 0.3 s later. A weak carrier, 29 dB below
  the signal, stayed for 0.7 s more, until the watchdog had switched it off. This was tried
  once.
- After a power cut the hotspot started by itself, to receive only. The receiver saw nothing on
  the channel or near it. It cannot see 2.45 GHz, where the Pluto itself transmits at power-up.
  The first voice after that arrived whole, but its image (a weak mirror copy of the signal)
  was stronger: 35 dB below the signal. Before the power cut it was more than 41 dB below.
  This was one power cut.

Decoding signals made by other M17 programs (jancona/m17, OpenRTX and SDRangel) is
tested in software. The other way round, OpenRTX's receiver has
[decoded this transmitter's signal](firmware/rt950pro/README.md#check-the-hotspots-transmitter),
and so has [SDRangel's](docs/bench-tests.md#sdrangel): the callsigns, the end, 11.7 s of
speech and a text message. Those two tests were in software, without a radio. No M17 radio
has received the transmitter yet.
<!-- /site:measured -->

Not done or not measured:

<!-- site:not-done -->
- No real handheld has been received.
- Nothing has been transmitted into an antenna.
- The output power in dBm has not been measured.
- Receiving has not been tested with a transmitter of another make over a cable or the air.
- Frequency accuracy has not been measured, and harmonics not with an instrument. The
  Pluto's own receiver heard the third harmonic (1323 MHz) only about 5 dB below the
  signal: use a 70 cm filter before any antenna.
- Only the ADALM-Pluto has been tried. The same program is meant for the
  PlutoSky R1, but has not run on one.
- [M17's SX1255 board](docs/configuration.md#the-sx1255-board) for the Raspberry Pi has
  never been tried, neither to receive nor to transmit. All of it was tested with a
  simulated chip.
<!-- /site:not-done -->

Limits:

<!-- site:limits -->
- Packets, such as text messages, go from the reflector to the radio only if you
  [switch it on](docs/configuration.md#packets-from-the-reflector), and then at most 6
  a minute. On a busy channel they are dropped after 30 s. A voice transmission that
  begins during one can lose its beginning.
- Traffic from the reflector falls at most 2 s behind while the channel is busy.
  After that, beginnings are lost, and what is shorter than the wait may not go out.
- There are about 1.4 s between two transmissions, because the hotspot first waits
  for the watchdog to switch the transmitter off, to see that it still works. It
  hears nothing meanwhile. If transmissions from the reflector follow each other
  faster than that, the later ones lose their beginning.
- A watchdog that ends while nothing is being sent is noticed only after the next
  transmission, which runs without it. With an SX1255 it is also noticed within about 5
  minutes, if nobody is heard, but a transmission before that still runs without it.
- Run one hotspot at a time: each switches the transmitter off when it connects to
  the Pluto, and so cuts the other's transmissions. Stop one that is installed on the
  Pluto before you start one on the computer.
- If a program on a computer transmits, a delay of more than about 0.1 s on the computer or
  the USB link leaves a gap in the signal. The program reports it at the end. Keep the
  computer awake and idle, or run the hotspot on the Pluto.
- If the hotspot runs on a computer and that computer fails, only the watchdog on the
  Pluto is left to switch the transmitter off.
- A transmission ends when nothing has arrived from the reflector for 1 s. If the
  stream goes on, so does the hotspot, up to three times.
- After a transmission cut off at 180 s, the transmitter rests for 10 s.
- The transmitter is on for at most 10 minutes in any 15, echoes included. After that
  it rests for up to 6 minutes, and what the reflector sends meanwhile is not heard on
  the air. Whatever is on its output has to stand 10 minutes with only short breaks.
  Starting the program again starts the count again. On a Pluto, `device/hotspot.sh`
  therefore waits 5 minutes before it starts a transmitting hotspot again that has ended
  by itself.
  If you stop and start it yourself, or cut the power, nothing waits.
- An echo goes out before reflector traffic.
- The status page has no encryption.
- A password in `hotspot.toml` is stored as plain text. Keep the file private.
- The reflector link is plain UDP with no authentication. Anyone who can forge
  the reflector's packets, and the reflector itself, can put audio into your
  hotspot. With transmitting on, it goes on the air under your callsign.
- M17 does not prove who is talking. `relay_from` keeps out other callsigns, not
  somebody who uses yours.
<!-- /site:limits -->

## More

- [docs/configuration.md](docs/configuration.md): every setting and command-line
  option.
- [ROADMAP.md](ROADMAP.md): what comes next, in order.
- [docs/bench-tests.md](docs/bench-tests.md): what to check on real hardware, with
  a dummy load, attenuators and a handheld.
- [docs/features.md](docs/features.md): every feature of M17, and what the hotspot
  does with it.
- [docs/conformance.md](docs/conformance.md): how it does with the M17 Project's test
  vectors.
- [CONTRIBUTING.md](CONTRIBUTING.md): building, testing and sending a change.
- [CHANGELOG.md](CHANGELOG.md): what changed.
- [firmware/rt950pro](firmware/rt950pro/README.md): optional M17 firmware for the
  Radtel RT-950 Pro test radio. Nobody on this project has flashed it.

## Licence

GPL-3.0-or-later, but for `site/hardware`: see [LICENSE](LICENSE). That folder is the 3D
view of a spin-off board in design on the [website](https://jim-wyatt.github.io/m17-pluto/board.html).
All rights in the design are reserved: you may look at it, not reuse it. No program needs
it, and it is not in the downloads. [THIRD-PARTY.md](THIRD-PARTY.md) lists
the code and data by others, among them libm17 and libiio, and their licences.

This project is not affiliated with Analog Devices, the M17 Project, OpenRTX or
Radtel.
