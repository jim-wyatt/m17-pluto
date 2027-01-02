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
| `radio.guard_port` | `""` | Only for an SX1255 whose board has a transmit guard of its own: the serial port on which that reports, such as `"/dev/ttyS1"`. Empty for none. With it the board also needs a line for a sign of life. See [below](#a-board-with-a-transmit-guard) |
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
reflector, such as text messages. **No M17 radio has received one from it yet.** Without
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
receive nor to transmit. It needs the hotspot built for the system on the Raspberry Pi,
`arecord` and `aplay` from the package `alsa-utils`, and the board's overlay, which the board brings
along or which is [installed by hand](https://github.com/M17-Project/SX1255_HAT-hw/blob/main/sw/README.md).

| `dpkg --print-architecture` prints | Take |
|---|---|
| `arm64` | Your own build, as below. No release has a program for 64-bit ARM yet, as no board has been tried |
| `armhf` | The programs for armv7, which are also those for a Pluto. They are built for its processor, and should also run on a Raspberry Pi 2, 3, 4 and Zero 2 W, which nobody has tried. They do not run on a Raspberry Pi 1, Zero or Zero W |

To build it, on a computer with Linux: do steps 1 and 2 of
[Build from source](../README.md#build-from-source), install `cargo-zigbuild` as under
[Built from source](../README.md#built-from-source), and then, in the source folder:

```bash
ci/check.sh cross aarch64-unknown-linux-gnu.2.31
```

Copy these to one folder on the Raspberry Pi, with your `hotspot.toml`: `hotspot` and
`sx1255-watchdog` from `target/aarch64-unknown-linux-gnu/release/`, and
`device/sx1255-watchdog.service`.

For `armhf` they are the same three files, from the armv7 archive of a release if
`sx1255-watchdog` is in it. Or build them with `armv7-unknown-linux-gnueabihf.2.25` in that
command, and take them from `target/armv7-unknown-linux-gnueabihf/release/`.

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

#### So that no samples are lost

`arecord` and `aplay` must run often enough: before the sound card's buffer is full, or empty.
The hotspot asks for 0.5 s to receive and 0.13 s to transmit. A Raspberry Pi's driver grants
that. Others grant less, and some no more than 4096 samples, or 0.03 s. Then the hotspot works
all the same, but a computer that is busy loses samples sooner. `overrun` and `samples came too
late` in the log say so. To transmit, a driver must not grant more than 24576 samples, or 0.2 s:
with more, the transmitter would be on for too long before anything is played, so the hotspot
refuses.

So the hotspot asks Linux to run these two programs, and its own threads for the samples, ahead
of all others. That needs a right, which you give your user with

```bash
echo "$USER - rtprio 20" | sudo tee /etc/security/limits.d/m17-hotspot.conf
```

Then log in again: `ulimit -r` prints 20. In a systemd service it is `LimitRTPRIO=20`. Without it
the hotspot works all the same, and says once that it `may not run ahead of other programs`. With it,
`chrt -p $(pgrep -x arecord)` shows `SCHED_RR` while the hotspot runs. **This has not been tried on
a Raspberry Pi.**

#### An image of your own

If you do not use Raspberry Pi OS but build a system yourself, for whatever computer has the
board, the hotspot needs all of this. Nobody has tried it.

- **glibc**, 2.31 or later for 64-bit ARM and 2.25 for 32-bit. The programs of a release do not
  start with musl or uClibc, which some tools for such images take by default.
- **`arecord`, `aplay`** from ALSA's `alsa-utils`, and `chrt` for what is above.
- **A sound card with the name `SX1255`** (its id: `cat /proc/asound/cards`), recording as device 0
  and playing as device 1, 2 channels of `S32_LE`. The chip makes the clock. The driver has to
  take 48000 as the rate, whatever the clock really is.
- **`CONFIG_SND_VERBOSE_PROCFS`** in the kernel. Without it `/proc/asound/SX1255/pcm0c/sub0` has
  neither `status` nor `hw_params`, and then nothing is transmitted. `/proc` must not be mounted
  with `hidepid`.
- **`/dev/spidev0.0`** for the chip. `spidev` has to be bound to a name that the kernel's driver
  lists, as it refuses the plain `spidev`.
- **GPIO lines with names**: `SX1255_RESET`, and `SX1255_TX_KEEPALIVE` only if the board has a
  transmit guard. `gpioinfo` shows them. Linux needs the character devices, `/dev/gpiochip*`.
- **`sx1255-watchdog`**, running before the hotspot and after it, and started again if it ends.
  Once it has ended, `sx1255-watchdog --reset` puts the chip in reset. With systemd,
  `device/sx1255-watchdog.service` does all that, and without it the scripts below.

For BusyBox's init there are start scripts in `device/init.d`, in the source and in the armv7
archive of a release. They expect the programs in `/usr/bin` and the settings in
`/etc/m17/hotspot.toml`, which nobody else should be able to read (`chmod 600`). On the system
itself, or with the folder of your image in front of each path:

```bash
install -D -m 644 device/init.d/keep.sh /usr/lib/m17/keep.sh
install -D device/init.d/S20sx1255-watchdog.sh /etc/init.d/S20sx1255-watchdog
install -D device/init.d/S90hotspot.sh /etc/init.d/S90hotspot
```

The names in `/etc/init.d` must not end in `.sh`. Each script takes `start`, `stop`, `restart` and
`status`, starts its program again when it has ended, and logs to syslog, or to the console if
there is none. Both programs run as root. The hotspot waits up to 30 s for the chip and the sound
card, and then starts and tries every 5 s. It only receives: to transmit, set `enabled = true` and
write `options=--transmit` in `S90hotspot`, where a comment shows the place. Unlike systemd, nothing
here notices when the watchdog hangs. The scripts were tried with BusyBox on a PC, not on such a
system.

A hotspot that has ended by itself is started again after 10 s, but after 5 minutes if its settings
have `enabled = true`, with or without `--transmit`. It cannot know how long the last run was on the
air, and so any 15 minutes still have at most 10 on the air in them, however often it ends.
**That does not hold if you start it yourself**, with `start` or `restart`, or if the computer
restarts: then it counts from zero at once. If it has sent a lot, leave it off for 5 minutes.

**If you write a start script of your own**, the hotspot's exit code says what the next start needs:

| Exit code | Meaning |
|---|---|
| 0 | A normal end: it was told to stop, or a recording is over |
| 75 | [The board's guard has cut the radio's supply](#when-the-guard-cuts-the-supply). Switch the supply off and on before the next start, or the hotspot ends in the same way again |
| any other | An error. What the program says last tells which |

After every one of them, 75 too, wait 5 minutes if the hotspot may transmit. The scripts above do not
look at the code. They start the hotspot again after their pause, and do nothing about a supply. To
switch that off and on before every start, add it to `launch` in `S90hotspot`, where a comment shows
the place. With systemd the place is `ExecStartPre=` of your own service for the hotspot. Give up
after a few tries in a row that ended with 75, such as three, until a person has looked at the board.

[Steps 4.2 and 4.6a](bench-tests.md#the-sx1255-board) show how to read what the driver grants.

#### Transmit with the SX1255 board

The same rules hold as for a Pluto: the ten channels, `enabled = true` and `--transmit`,
at most 180 s at a time and 10 minutes in any 15. It also needs a watchdog, a program of
its own that switches the transmitter off when the hotspot has ended or hangs. Without it
the hotspot only receives, and says that transmitting is refused. On the Raspberry Pi, in the
folder with the files that you copied there:

```bash
sudo install sx1255-watchdog /usr/local/bin/
sudo install -m 644 sx1255-watchdog.service /etc/systemd/system/
sudo systemctl enable --now sx1255-watchdog
```

`journalctl -u sx1255-watchdog` shows when it had to act. The watchdog asks the chip
whether the transmitter is on, and Linux whether a hotspot's samples for it are coming. If
none come for half a second, or if it is on for 185 s, the watchdog switches it off. What
another program plays on the board's sound card does not count.

Each time the radio has been started, the hotspot first measures twice, for about 5 s each, how
many samples a second the sound card gets. Linux counts them. That shows whether the board has a
crystal of 32 MHz, as M17's has. With another one everything would be transmitted on another
frequency: at 451.7 MHz in place of 441.15 with one of 32.768 MHz. Until both fit to 1 %,
nothing is transmitted, and
[the log says so](troubleshooting.md#with-an-sx1255-radio--trying-again).

Then the hotspot sees whether the watchdog works, and again after every transmission, and
every 4 to 5 minutes while nothing is sent and nobody is heard. For the last, a
transmission does not have to wait. If the watchdog hangs, systemd starts it again.

During each check the transmit oscillator is on for 0.5 to 0.8 s, with the amplifier off.
If the watchdog does not answer, it is on for up to 2 s, and the hotspot checks again after
5, 10, 20 and 40 minutes, and then every hour. What leaks out is not known. So do not leave a hotspot with `--transmit` alone on an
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

#### A board with a transmit guard

A board can have a guard of its own that switches the transmitter off without Linux. The
hotspot works with one in two ways. **Neither has been tried on hardware.**

**The sign of life** is a GPIO line named `SX1255_TX_KEEPALIVE`. During a transmission the
hotspot changes it from low to high or back about every 40 to 50 ms, never sooner than after
40 ms, and only if the sound card has really played more samples. It stands still if the
hotspot or its `aplay` hangs, and is low while nothing is sent.

- If you set `radio.guard_port`, the line is needed: without it the hotspot only receives, and
  the log says why.
- Without `radio.guard_port` a board without the line, such as M17's, works as before.
- If another program has the line, the hotspot only receives, too.

**Its reports** come on a serial port, 115200 baud, if you set `radio.guard_port`. The
hotspot only listens there and never sends. The log and the status page show what the guard
complains about. No transmission begins

- until the first report has come, or when none has come for 10 s;
- while the guard says that it has switched the transmitter off;
- while it names anything that speaks against transmitting, such as a switch on the board, the
  supply, the reset, or a register that it does not know;
- while it expects another crystal than 32 MHz;
- after it has said that the crystal is wrong, until the hotspot's own measurement has fitted
  twice more. If it says so again, there is a pause of 5 minutes, too, then of 10, 20 and 40, and
  then of an hour;
- after a connection was open for the second time since the hotspot started, until it is started
  again.

A report of that kind also ends a transmission that is on. There is one exception: a report
that arrives in the first 0.15 s and only says that the guard does not know a register or the level
may have been on its way while the hotspot wrote them. Then the next one decides, and if none
comes within about 2 s, the transmission ends. That the guard has switched the transmitter off ends
it at once, in that time, too. So does a report that comes 2 s after the
start or later and does not say that the guard lets it out. The next transmission is tried all
the same. After two in a row that did not get out there is a pause of 5 minutes before the next
try, then of 10, 20 and 40, and then of an hour, until the guard has let one out to its end.
What comes from the reflector in that time is not sent later. If the reports only stop, a
transmission goes on, as the guard works without them. If the guard has counted more time on the
air than the hotspot, its count holds for the 10 minutes in any 15.

##### When the guard cuts the supply

Some guards can cut the radio's supply, and say so with `supply=cut` in their reports. Such a guard
does it when the radio was told to transmit, the guard had forbidden that, and this went on for 5 s.
The supply then stays away until the system has switched it off and on, so the radio is gone for the
receiver, too. The hotspot does not switch any supply. At the first such report it ends a
transmission that is on. If the guard still says so half a second later or more, and nothing
else in between, the whole program ends, also if it only receives, **with exit code 75**. A guard
sends a report every second, so that is decided within about 2 s. Then the hotspot waits up to 8 s
for the radio's programs to end, and not longer.

With `--transmit` a hotspot that finds no radio at its start ends, too. It then first waits up to
3 s for what the guard says: if the supply is cut, the exit code is 75, and otherwise 1.

With `supply=off` the supply is not switched on, not there yet, or at fault. Then nothing is
transmitted, and the hotspot goes on: it tries to start the radio every 5 s.

Why the radio was on against the guard's will is worth finding out, before you let a script start
everything again: see [what the log says](troubleshooting.md#guard--or-tx--has-to-wait-).

## Command line

```text
hotspot CONFIG [--check] [--iq FILE cs16|cf32 RATE OFFSET_HZ] [--transmit [--tx-iq FILE]]
```

| Argument | Meaning |
|---|---|
| `CONFIG` | The configuration file, always first |
| `--check` | Check the configuration, say what it means, and stop. No radio is used. The exit code is 0 if it is fine, and 1 if it is refused |
| `--iq FILE cs16\|cf32 RATE OFFSET_HZ` | Play an IQ recording in place of the radio: its format, sample rate (10000 or more) and the signal's offset in Hz. Stops after it |
| `--transmit` | Switch the transmitter on when there is something to send; `transmit.enabled` must be set too |
| `--tx-iq FILE` | With `--transmit`: write to a file (cs16, 384,000 samples per second), not to the radio |
| `-h`, `--help` | List the options |
| `--version` | Show the version |

The exit code is 0 after a normal end, 1 after an error, and 75 if
[the board's guard has cut the radio's supply](#when-the-guard-cuts-the-supply).

If a `[reflector]` section is present, the hotspot links to the reflector also
when you play a recording.
