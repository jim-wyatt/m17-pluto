# Configuration and command line

## The configuration file

Copy [hotspot.example.toml](../hotspot.example.toml) to `hotspot.toml` and edit
it. Only `callsign` is required. A key that is not listed here is an error.
Small letters in callsigns, `module` and `suffix` become capitals.

### Settings and versions

Before version 1.0 a setting may be renamed or dropped from one version to the next, and
the [changelog](../CHANGELOG.md) says so. As an unknown key is an error, a program may
then refuse the settings of another version. Check them with the new program before you
use it: `./hotspot hotspot.toml --check`. For a Pluto,
[install-hotspot.sh](../device/README.md#update) does this on the Pluto, before it
replaces anything.

### The settings

| Key | Default | Meaning |
|---|---|---|
| `callsign` | none, required | Your callsign: three characters or more, with a letter and a digit |
| `radio.uri` | `"ip:192.168.2.1"` | The Pluto's address, starting with `ip:` or `usb:`; `"local:"` on the Pluto itself. `"sx1255:"` for [M17's SX1255 board](#the-sx1255-board) |
| `radio.frequency_mhz` | `441.150` | 70 to 6000. Your Pluto has to tune there. Transmitting allows only the ten channels below |
| `radio.gain_db` | automatic | Receive gain in dB, -10 to 73. The Pluto does not reach both ends on every frequency. An SX1255 has other limits |
| `radio.ppm` | `0.0` | How far the radio tunes low, -25 to 25 for a Pluto and -3 to 3 for an SX1255: their crystals are not further off. A wrong value also moves your transmission off the channel. [How to find it](troubleshooting.md#the-frequency-is-a-little-off) |
| `radio.can` | any | Relay and echo only transmissions with this channel access number, 0 to 15. Others are shown, and still keep the channel busy |
| `transmit.enabled` | `false` | Allows transmitting; `--transmit` is needed too |
| `transmit.gain_db` | `-30.0` | -89.75 to -20. An SX1255 begins at -39 |
| `transmit.can` | `0` | Channel access number of what is transmitted, 0 to 15 |
| `transmit.packets` | `false` | Transmits [packets from the reflector](#packets-from-the-reflector) too. `transmit.enabled` and `--transmit` are still needed |
| `transmit.packet_types` | `[5, 2]` | Which types of packets: 5 is a text message, 2 is APRS |
| `reflector` | no section | Without it the hotspot only listens to the radio |
| `reflector.host` | required | Name or address of the reflector, without the port |
| `reflector.port` | `17000` | Its UDP port |
| `reflector.module` | required | A letter from A to Z |
| `reflector.name` | none | A callsign such as `"M17-ABC A"`, sent along with its traffic on the air |
| `reflector.suffix` | `"H"` | One letter or digit in the ninth place of your callsign on the link, or `""` |
| `reflector.listen_only` | `false` | Relay nothing from the radio. Needs a callsign of 3 to 9 letters and digits |
| `reflector.relay_from` | your callsign | Callsigns to relay and to echo, with any suffix or country prefix |
| `reflector.legacy_destination` | `false` | Address streams to the reflector's module, whatever the radio was set to. For reflectors that run urfd, or mrefd before version 1.0: they pass on nothing else. Needs `reflector.name`. `ECHO` and `PARROT` still work |
| `reflector.buffer_ms` | `200` | Delay that evens out the network, 0 to 2000 |
| `web` | no section | Without it there is no status page |
| `web.listen` | `"127.0.0.1:8017"` | IP address and port, not a name |
| `web.password` | empty | 12 characters or more, required unless `listen` is a loopback address. The user name is `m17` |
| `web.hosts` | empty | Other names the page may be opened under |

Transmit channels, in MHz: 440.925, 440.950, 440.975, 441.025, 441.050, 441.075,
441.100, 441.125, 441.150, 441.175.

### Packets from the reflector

With `packets = true` under `[transmit]`, the hotspot transmits packets that come from the
reflector, such as text messages. **No radio has received one from it yet.** Without
the setting they are only shown.

Anybody who can reach the reflector can send packets, and they go out under your
callsign. So few are let through:

- only the types in `packet_types`. The numbers are those of the M17 specification, such
  as 0 raw, 1 AX.25, 2 APRS, 3 6LoWPAN, 4 IPv4, 5 text message and 6 Winlink;
- only from a callsign, only whole ones, and none that is marked as encrypted;
- at most 6 in a minute, and the next one 3 s after the last at the earliest;
- only while nobody is heard, and not before half a second after somebody was. Voice and
  echoes go first.
  Four packets can wait, for 30 s each. The rest are dropped.

The time limits for the transmitter count packets too. The longest packet takes about
1.5 s. If a voice transmission from the reflector begins during one, it can lose its
beginning.

**The hotspot does not check what is in a packet**, only the number of its type and the mark
for encryption. Whoever sends one can put anything into it, and you answer for what your
station transmits. Think twice before you list other types: raw data, IP and Winlink packets
can hide their meaning, and in the USA 47 CFR 97.113(a)(4) does not allow messages that are
encoded to do so.

For each packet that was taken, the log and the status page say whether it went out, and
[why not](troubleshooting.md#not-transmitted-). Of those that were refused at once, they show
at most 20 in a minute. The log then says how many more there were.

### The SX1255 board

The M17 Project's [SX1255 HAT](https://github.com/M17-Project/SX1255_HAT-hw) is a radio
for the Raspberry Pi. **The hotspot has never been tried with a real one**, neither to
receive nor to transmit. It needs a 64-bit Raspberry Pi OS and the hotspot built for it,
`arecord` and `aplay` from the package `alsa-utils`, and the board's overlay, which the board brings
along or which is [installed by hand](https://github.com/M17-Project/SX1255_HAT-hw/blob/main/sw/README.md).

No release has a program for 64-bit ARM yet, as no board has been tried. Build it on a
computer with Linux: do steps 1 and 2 of [Build from source](../README.md#build-from-source),
install `cargo-zigbuild` as under [Built from source](../README.md#built-from-source),
and then, in the source folder:

```bash
ci/check.sh cross aarch64-unknown-linux-gnu.2.31
```

Copy these to one folder on the Raspberry Pi, with your `hotspot.toml`: `hotspot` and
`sx1255-watchdog` from `target/aarch64-unknown-linux-gnu/release/`, and
`device/sx1255-watchdog.service`.

```toml
[radio]
uri = "sx1255:"
frequency_mhz = 441.150
gain_db = 24.0
```

- `radio.frequency_mhz` is 400.02 to 510.
- `radio.gain_db` is 0 to 78, and the hotspot takes the nearest that the chip has. The
  chip cannot choose its gain by itself: without the setting it is 24. Which value is
  best has to be tried.
- `radio.ppm` is -3 to 3. The board's crystal is good to 0.5 ppm, so leave it at 0 until
  you have measured something else.
- `transmit.gain_db` is -39 to -20, in dB below the most that the chip has. The hotspot
  takes the nearest that the chip has and that is not more. -20 should be about -15 dBm,
  going by the datasheet, or up to 5 dB more, going by what the board's maker measured
  at full power. Nobody has measured it with this program.

#### Transmit with the SX1255 board

The same rules hold as for a Pluto: the ten channels, `enabled = true` and `--transmit`,
at most 180 s at a time and 10 minutes in any 15. It also needs a watchdog, a program of
its own that switches the transmitter off when the hotspot has ended or hangs. Without it
the hotspot does not start with `--transmit`. On the Raspberry Pi, in the folder with the
files that you copied there:

```bash
sudo install sx1255-watchdog /usr/local/bin/
sudo install -m 644 sx1255-watchdog.service /etc/systemd/system/
sudo systemctl enable --now sx1255-watchdog
```

`journalctl -u sx1255-watchdog` shows when it had to act. The watchdog asks the chip
whether the transmitter is on, and Linux whether a hotspot's samples for it are coming. If
none come for half a second, or if it is on for 185 s, the watchdog switches it off. What
another program plays on the board's sound card does not count.

The hotspot sees whether the watchdog works when it starts, after every transmission, and
every 4 to 5 minutes while nothing is sent and nobody is heard. For the last, a
transmission does not have to wait. If the watchdog hangs, systemd starts it again.

During each check the transmit oscillator is on for 0.5 to 0.8 s, with the amplifier off.
What leaks out is not known. So do not leave a hotspot with `--transmit` alone on an
antenna before [step 4.5](bench-tests.md#the-sx1255-board) is measured.

When the system goes down, the watchdog ends after the usual services and logged-in users,
and so after any hotspot among them, and puts the chip in reset. The chip stays in reset
until a hotspot starts, also after `systemctl stop sx1255-watchdog`.

**What nothing here protects against:** the board has its own supply from the Raspberry Pi's
5 V pins, and a restart of the Raspberry Pi does not reset the chip. If Linux itself
crashes (a kernel panic) or hangs during a transmission, or is restarted by force
(`reboot -f`), none of our programs runs. The transmitter then stays on, with a plain
carrier, until the watchdog starts again early in the next boot. After a panic, Linux waits
for ever unless it is told otherwise, so the transmitter would stay on until you pull the
plug. With ` panic=10` at the end of the line in `/boot/firmware/cmdline.txt` it restarts
after 10 s. Nobody has tried this with a board.

**As nobody has tried this on a real board, connect a dummy load to the transmit
connector first**, and take [the first steps in this order](bench-tests.md#the-sx1255-board). The board has no filter
against harmonics that this project knows of: use a 70 cm filter before any antenna.

## Command line

```text
hotspot CONFIG [--check] [--iq FILE cs16|cf32 RATE OFFSET_HZ] [--transmit [--tx-iq FILE]]
```

| Argument | Meaning |
|---|---|
| `CONFIG` | The configuration file, always first |
| `--check` | Check the configuration, say what it means, and stop. No radio is used. The exit status is 0 if it is fine, and 1 if it is refused |
| `--iq FILE cs16\|cf32 RATE OFFSET_HZ` | Play an IQ recording in place of the radio: its format, sample rate (10000 or more) and the signal's offset in Hz. Stops after it |
| `--transmit` | Switch the transmitter on when there is something to send; `transmit.enabled` must be set too |
| `--tx-iq FILE` | With `--transmit`: write to a file (cs16, 384,000 samples per second), not to the radio |
| `-h`, `--help` | List the options |
| `--version` | Show the version |

If a `[reflector]` section is present, the hotspot links to the reflector also
when you play a recording.
