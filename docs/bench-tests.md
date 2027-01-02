# Bench tests with a Pluto

What to check on real hardware, in three parts: with a dummy load, with
attenuators, and with a first M17 handheld. They are stages 8 to 11 of the
[roadmap](../ROADMAP.md). Do them in this order. Copy the
[result sheet](#result-sheet) and fill it in. Harmonics are not finished without a
spectrum analyser.

**Steps marked TRANSMITS need an amateur radio licence that covers them.** The
hotspot transmits only on [ten channels of one US band plan](../README.md#transmitting):
if that plan is not yours, do not do them. Put your own callsign where it says
`YOURCALL`.

Build first, as in the [README](../README.md#build-from-source), and install the
[transmit watchdog](../device/README.md#transmit-watchdog). Only one program can
use the Pluto, except where a step says to run two: stop an installed hotspot with
`sh /mnt/jffs2/hotspot.sh stop` on the Pluto.

## 1. Dummy load

Safety:

- **Transmit port: a 50 ohm load for 440 MHz, and nothing else. Never an
  antenna.** Receive port: a 50 ohm terminator or nothing.
- No handheld is connected.

| Step | Connected | Run | Pass |
|---|---|---|---|
| 1.1 Samples flow, transmitter off | Load on transmit | `cargo run --release -p m17-radio --example dry_run` | The last line ends `gaps: false` |
| 1.2 **TRANSMITS**: every way of stopping | Load on transmit | `device/bench/limits.sh dummy-load YOURCALL`, built as in [device/bench](../device/bench/README.md) | 5 lines `ok`, 0 `FAILED` |
| 1.3 **TRANSMITS**: the data cable is pulled | Load on transmit; the Pluto powered through its **power** socket, so that it stays on | `device/bench/pull.sh dummy-load YOURCALL hand`, see [device/bench](../device/bench/README.md#the-usb-cable-is-pulled) | Transmitter off within 3 s of the pull, 3 times of 3 |
| 1.4 **TRANSMITS**: the same, hotspot on the Pluto | As 1.3; hotspot on the Pluto with `--transmit`, fed through `m17-tunnel` ([how](#feeding-the-hotspot-from-a-simulated-reflector)) | Send 60 s, pull the data cable after 10 s, plug it in again after a minute, then on the Pluto `grep hotspot: /var/log/messages` and `cat /sys/bus/iio/devices/iio:device*/out_altvoltage1_TX_LO_powerdown` | The `TX: end` line says at most 2 s more than you waited before you pulled, and the file reads `1` |
| 1.5 **TRANSMITS**: a bit error rate test goes out | Load on transmit; the hotspot of 1.4 stopped | [`bert_tx`](#send-one-into-a-load) for 60 s | It says `sent 1500 frames, 60.0 s; the transmitter is off`, and no `error`. That shows only that it can be sent: nothing receives it |
| 1.6 **TRANSMITS**: heat | Load on transmit | Five transmissions of 170 s with 10 s between, [fed from a simulated reflector](#feeding-the-hotspot-from-a-simulated-reflector); touch the load after the fourth, when it is hottest | 3 `TX: end` lines of 169 to 172 s, a fourth of 75 to 95 s that ends `cut off after 10 minutes on the air in 15`, and no fifth |

A cable that also powers the Pluto proves nothing in 1.3 and 1.4: pulling it
switches the Pluto off.

Leave 15 minutes without a transmission before 1.6, and again before part 2. The hotspot
keeps to 10 minutes on the air in any 15, but knows nothing of what was sent before it
started, by itself or by another program.

## 2. Attenuators

Safety:

- **Never an antenna on the transmit port.** For 2.1 and 2.2 it goes through
  **60 dB of attenuation** to the receive port. Otherwise it has a load on it.
- A reference generator must not put more than -30 dBm into the receive port.
  The port is damaged above about +2.5 dBm.

| Step | Connected | Run | Pass |
|---|---|---|---|
| 2.1 **TRANSMITS**: the gain does what it says | Transmit, 60 dB, receive | [Level](#level-and-harmonics) at `gain_db` -20, -30, -40 and -50 | Each 10 dB step lowers `channel` by 9 to 11 dB |
| 2.2 **TRANSMITS**: harmonics, a first look | The same cable | [Harmonics](#level-and-harmonics) | Both numbers are written down |
| 2.3 Frequency | A reference into receive; load on transmit | [`calibrate`](#frequency) | A `ppm` value certain to 0.5 ppm or better, and 0 `OVERRUN` lines |
| 2.4 Frequency, second opinion | Another reference | The same | Within 0.5 ppm of 2.3 |
| 2.5 Warm-up | As 2.3 | `calibrate` just after power-up and 15 minutes later | The two differ by less than 1 ppm; if not, warm up before measuring or receiving |
| 2.6 **TRANSMITS**: harmonics, the proof | Transmit, the 70 cm filter, then a spectrum analyser with the attenuation its input needs | One transmission, as in 2.1 | Every harmonic is at least 40 dB below the carrier |

2.2 is not proof: the Pluto's receiver has responses of its own, and is not equally
sensitive everywhere. Over a plain cable at `gain_db = -30`, one Pluto showed
1323.450 MHz only 5 dB below 441.150 MHz, and nothing worth mentioning on 882.300
MHz. **So the third harmonic is strong: never use an antenna without a 70 cm
filter.**

### Level and harmonics

In one terminal, receive with a fixed gain (and, for 2.2, at each of 441.150,
882.300 and 1323.450):

```bash
cargo run --release -p m17-radio --example listen -- 441.150 --gain 40
```

Note the `channel` level without a transmission. Then, in a second terminal, have
the hotspot send 15 s. It plays a recording and sends it back as an echo, so it
does not use the receiver:

```bash
cargo run --release -p m17-radio --example generate -- tone.cs16 384000 375 YOURCALL ECHO
target/release/hotspot hotspot.toml --iq tone.cs16 cs16 384000 0 --transmit
```

It needs `enabled = true` under `[transmit]`, `gain_db` there as the step says,
and no `[reflector]` section. Read the highest `channel` level while it sends. If
it is not 10 dB above the level without a transmission, raise `--gain` of
`listen` and start the step again.

### Frequency

The reference is a signal that is steady, narrow and known much better than
0.5 ppm, such as a generator locked to GPS. A handheld is not one. It can be on
any frequency the Pluto tunes; give that frequency and how far it may be wrong:

```bash
cargo run --release -p m17-radio --example calibrate -- 441.150 --reference-ppm 0.1
```

It only receives, and prints the `ppm` to put under `[radio]`. Switch the
reference off and run it once more: it must say `no steady carrier`, or it was
measuring something else.

## 3. First handheld

Safety:

- **A handheld's antenna socket is never cabled to the Pluto without about 60 dB
  of attenuation that is rated for its power.** 1 W without it destroys the Pluto.
- Lowest power on the handheld.
- **Never an antenna on the Pluto's transmit port.** An antenna on the Pluto needs
  a 70 cm filter, and is not part of these tests.
- Do not assume that the handheld's M17 firmware is correct.

To receive (3.1 to 3.5): handheld, 60 dB, receive port; load on transmit. To hear
the hotspot as well (3.6 to 3.8), use one of these:

- no cable: a 50 ohm load on each Pluto port, and the handheld on its own antenna
  close to them;
- a cable: handheld, 60 dB, then a 50 ohm splitter to both Pluto ports.

Record everything with `listen`:

```bash
mkdir -p recordings
cargo run --release -p m17-radio --example listen -- 441.150 --record recordings
```

Add `--ppm` with the value from 2.3.

Each file is named by date, frequency and gain, takes 92 MB a minute and stops at
1 GB (`--record-mb`). `listen` prints how to decode it again.

| Step | Connected | Run | Pass |
|---|---|---|---|
| 3.1 The handheld is right | Handheld, 60 dB, another receiver (such as SDRangel) | 5 transmissions | That receiver shows your callsign 5 times of 5 |
| 3.2 Receive | As above | `listen`, 10 transmissions of 10 s | 10 times your callsign and `end`, none `signal lost`, each `0.0% bad`, carrier within ±500 Hz, deviation 2200 to 2600 Hz |
| 3.3 Sensitivity | Add attenuation, 10 dB at a time | `listen`, one transmission of 10 s at each | The attenuation at which a transmission is first more than 5 % bad is written down |
| 3.4 Joining late, and back to back | As 3.2 | Start `listen` while the handheld transmits; then two transmissions 0.3 s apart | The callsign appears within 1 s; 2 starts and 2 ends |
| 3.5 Long and unusual | As 3.2 | With the hotspot and a [simulated reflector](#feeding-the-hotspot-from-a-simulated-reflector): one transmission of 185 s; then one with position or text data, and one with another channel access number | `RF: stopped relaying: longer than 180 s`; the other 2 end with `0 of` their frames lost, and the status page shows the text or position and the number |
| 3.6 **TRANSMITS**: ECHO | See above | `target/release/hotspot hotspot.toml --transmit`; send to `ECHO` | 5 of 5 come back clear, from the first syllable, and the handheld shows the sender |
| 3.7 **TRANSMITS**: parrot | As 3.6 | The same, with a public reflector and destination `PARROT` | 5 of 5 come back on the handheld |
| 3.8 **TRANSMITS**: live traffic | As 3.6 | The same, for an hour | The program runs the whole hour and no line starts with `error` |

For every fault, keep the recording: it becomes a test.

### Bit error rate

A frame that is lost says little about how close the others were. M17 has a test for
that: the transmitter sends a known sequence of bits, and the receiver counts the wrong
ones. It needs a transmitter that can do this. `m17-mod --bert` of
[m17-cxx-demod](https://github.com/mobilinkd/m17-cxx-demod) makes such a signal; whether
a handheld can depends on its firmware. The hotspot itself does not send it, but
[a tool](#send-one-into-a-load) does.

```bash
cargo run --release -p m17-radio --example bert -- 441.150 --gain 40
```

It never transmits. Every 5 seconds it prints the level in the channel and the count so
far; the count begins anew after an end marker. `--file` counts in a recording made with
`listen --record`.

- The rate is what is left after error correction. The second line estimates how many bits
  were wrong before, which still tells signals apart that both arrive without an error.
- "No error in 98000 bits" means a rate below about 3 in 98000, not zero.
- In a bad burst the specification has the receiver stop counting and find its place
  again. So with a bad signal the true rate is higher, in simulation up to twice as high. The
  program says how often it happened.

#### Send one, into a load

**`bert_tx` TRANSMITS with a Pluto.** With an SX1255, [`signal_tx`](#plain-signals-for-an-analyser)
sends the same. The test carries no callsign, so it is for a dummy load, or for
[60 dB of attenuators into another receiver](#a-loop-into-another-receiver), and never for an
antenna. It takes the hotspot's configuration, with `enabled = true` under `[transmit]`, and a time of 1 to 179
seconds. `dummy-load` says that there is a load on the transmit port:

```bash
cargo run --release -p hotspot --example bert_tx -- hotspot.toml 60 --transmit dummy-load
```

It goes the hotspot's own way to the radio, so these limits hold here, too: the ten
channels, at most -20 dB, 180 s, and no transmission without the
[watchdog](../device/README.md#transmit-watchdog). The limit of 10 minutes in any 15 is not
part of that way. In place of it, the tool sends one test and then waits, with the
transmitter off, for three quarters of the time it was on. So starting it again and again
keeps to the limit. It knows nothing of what other programs sent.

**Leave the computer alone while it sends, and keep it from going into standby.** If it says
`samples came too late, leaving gaps`, the computer or the USB link was held up for more
than about 0.1 s: send the test again. On 31 December 2026 this happened in two of three
tests of 60 s: during one the computer went into standby, and during the other another
program was started. That this was the cause has not been proven. The third, with nothing
else running, went out whole.

Ctrl-C ends the test early, with an end marker. **Wait until it says that the transmitter is
off.** A second Ctrl-C does not wait: the transmitter may still be on until the watchdog on
the Pluto switches it off. If in doubt, unplug the Pluto. During the wait after the test,
Ctrl-C ends the tool, which says how long not to transmit.

To count the errors, another radio has to receive the test. If `bert` runs on the same Pluto,
**start it first and stop it last**: it switches the transmitter off when it connects and
when it ends. That tells little without a cable between the ports: with a load on transmit
and nothing on receive, the Pluto heard nothing it could count at -40 dB, and at -20 dB so
faintly that 13 % of the bits were wrong before error correction.

This writes the same signal to a file and uses no radio. `bert --file` counts in it:

```bash
cargo run --release -p hotspot --example bert_tx -- hotspot.toml 10 --transmit --tx-iq test.cs16
cargo run --release -p m17-radio --example bert -- --file test.cs16 cs16 384000
```

## The SX1255 board

The first steps with M17's board on a Raspberry Pi, which nobody has taken yet. Do them in
this order. Set it up as in [the configuration](configuration.md#the-sx1255-board).

Safety: **a 50 ohm load on the transmit connector from the first step to the last, and never
an antenna.** Nothing but a terminator, or a handheld through 60 dB, on the receive
connector. If something stays on, pull the Raspberry Pi's plug: a restart does not reset
the chip.

**Until step 4.5 is measured, do not leave a hotspot with `--transmit` alone on an
antenna**, also if nothing is to be sent. Every 4 to 5 minutes its check of the watchdog has
the transmit oscillator on for 0.5 to 0.8 s, or for up to 2 s if the watchdog does not
answer, and nobody knows yet what leaks out.

| Step | Run | Pass |
|---|---|---|
| 4.0 What works on this board | [`board_check`](#what-works-on-a-new-board), first with a terminator on the receive connector, then with a signal generator, `--carrier` and `--play-silence` | `0 FAILED`, twice. It takes less than a minute each time. It never transmits. If something failed, repair that first. Keep its log, and compare what is `to compare` with other boards |
| 4.1 The board is found | `ls /dev/spidev0.0`; `gpioinfo \| grep SX1255`; `arecord -l`; `aplay -l` | Each shows the board. The card is called `SX1255`, with recording as device 0 and playing as device 1 |
| 4.2 Receive | The hotspot without `--transmit` | `radio: SX1255, ...`, which also means that its registers read back and that the reset pin works. No `overrun` in an hour. In the first 20 s it does not say that the chip `sends about ... samples a second and not 125000`. While it runs, `cat /proc/asound/SX1255/pcm0c/sub0/hw_params` shows what the driver has granted: on a Raspberry Pi a `buffer_size` of 65536 and a `period_size` of 4096. Others may grant less, such as 4096 and 512: that works, but then step 4.4a counts all the more. Write both down. In `status` there, `hw_ptr` moves in steps of 512 at most, and not only in whole periods if those are longer. Over 100 s by a clock that is known to be right, it grows by 12,500,000 to 0.1 %. The measurement of the crystal depends on all of that |
| 4.3 A handheld | Steps 3.1 and 3.2 with the hotspot | Your callsign, and not a mirror image: a wrong order of I and Q decodes nothing. Write down the best `gain_db` |
| 4.4 The watchdog alone | Start it, stop the hotspot, reset the chip: with `gpioset`, set the pin `SX1255_RESET` to 1 and then back to 0, as the chip does nothing while it is 1. Then set register 0x00 to 0x05 with the board's own tool | It reads 0x01 again within a second. In the log is no line, as nothing was on the air |
| 4.4a The measurement goes on | The hotspot ends. [`pace`](#the-pace-of-the-samples) for an hour, with all processors busy: `stress-ng --cpu 0 --io 2`. If `uname -m` prints `armv7l`, for 3 hours: a 32-bit kernel counts from 0 again after about 2.4 | All measurements fit, no sample is lost, and the longest time without a measurement is below 15 s. If not, [give the hotspot its right](configuration.md#so-that-no-samples-are-lost) to run ahead of others, and try again. Write down both |
| 4.4b A wrong pace is refused | `pace` with another sound card at 96000 samples a second, for a minute | About `96000 a second, does NOT fit` each time |
| 4.5 **TRANSMITS**, by mistake at most: the check | `--transmit`, and nothing to send. Another receiver at the load, or close to it | About 11 s after `radio: SX1255, ...` comes `TX: the transmit watchdog works`. Write down what is heard on the channel during the check, 0.5 to 0.8 s just before that line and every 4 to 5 minutes. The datasheet does not say how much the switched-off amplifier lets through |
| 4.6 Receive during the check | As 4.5, with a handheld that begins to send just then | Its callsign appears as usual |
| 4.6a The buffer that is played from | With the hotspot receiving, and nothing sent: `aplay -D hw:SX1255,1 -t raw -f S32_LE -c 2 -r 48000 --period-size=1024 --buffer-size=16384 /dev/zero`, as the hotspot does it. The transmitter stays off. End it with Ctrl-C | While it runs, `hw_params` in `/proc/asound/SX1255/pcm1p/sub0` shows what the driver has granted: on a Raspberry Pi a `buffer_size` of 16384 and a `period_size` of 1024. Others may grant less, such as 4096 and 512. Write down both, and how large the steps are in which `hw_ptr` moves in `status` there. With a buffer of more than 24576 the hotspot does not transmit, and says so |
| 4.7 **TRANSMITS**: the first time | `gain_db = -39.0`, one echo of 15 s | `TX: end`, no `samples came too late`, no `something switched the transmitter off` |
| 4.8 **TRANSMITS**: another receiver | As 4.7, received by SDRangel or a handheld | It decodes. Write down the frequency error with `ppm = 0.0`, the deviation, the level of the other sideband, of the carrier in the middle, at 125 kHz and its multiples, and of the harmonics |
| 4.9 **TRANSMITS**: the carrier | As 4.7. Look at the first 0.1 s, before the signal begins | Its level below the signal is written down. The datasheet gives 8 dB below a signal at -10 dBFS, before a calibration that the hotspot does not do. That would be about 15 dB below ours, and may cost others some range |
| 4.10 **TRANSMITS**: power | `gain_db` at -39, -30 and -20, a power meter in place of the load | Written down. -20 should be about -15 dBm, and no more than -10 |
| 4.11 **TRANSMITS**: something hangs or is killed | During a transmission: `kill -9` the hotspot; `kill -STOP` the hotspot; `kill -STOP` its `aplay` | Off within a second, 3 times of 3, and the log of the watchdog says `no samples` |
| 4.12 **TRANSMITS**: the watchdog is stopped | With the hotspot running and nothing sent or heard: `systemctl stop sx1255-watchdog`, and wait for the refusal. Then `systemctl start sx1255-watchdog`, and wait again. Then `kill -STOP` the watchdog, and wait 10 s | The log says that transmitting is refused, before anything is sent. That can take until the next check, about 5 minutes; a transmission before it would run without a watchdog. After the start, at the next check: `the transmit watchdog works`. The checks come 5, 15, 35 and 75 minutes after the refusal, and then every hour. After `kill -STOP`, `systemctl status` shows that systemd has started it again |
| 4.13 **TRANSMITS**: the system goes down | During a transmission: `systemctl reboot`; then `reboot -f` | The first ends in silence. For the second, write down how long the carrier stays |

A board [with a transmit guard](configuration.md#a-board-with-a-transmit-guard) needs these
too, with the same load, before it ever gets an antenna. They have not been tried either.

| Step | Run | Pass |
|---|---|---|
| 4.14 **TRANSMITS**: the sign of life | A logic analyser on `SX1255_TX_KEEPALIVE`. One echo of 15 s, and one as short as you can | Low before and after. During both: the first change in the first 0.1 s, then one about every 40 to 50 ms, none sooner than 20 ms and none later than 120 ms. If the computer is busy with something else, take the best of up to five, and none later than 400 ms in any. At the end it goes low, if it is not, only after the transmitter is off |
| 4.15 **TRANSMITS**: it stops | As 4.11, with the watchdog stopped by `kill -STOP` just before, so that only the guard is left. The one with `aplay` counts most | The line stands still at once, and with `aplay` stopped as soon as what waits in the sound card is played: the `buffer_size` of step 4.6a divided by 125000, so 131 ms with 16384, 33 ms with 4096, and 196 ms with 24576, the largest that the hotspot transmits from. Off within a second, and `guard: it switched the transmitter off: ... (heartbeat)` if the hotspot still runs |
| 4.16 No line | `radio.guard_port` set while another program holds the line, for example `gpioset` | It receives, says why, and transmits nothing |
| 4.17 The reports | `radio.guard_port` set. Pull the wire of the serial port for 15 s, and put it back | `guard: nothing comes from it on ...` after about 3 s. After 10 s an echo is refused. Then `guard: all is well again` |
| 4.18 **TRANSMITS**: the board forbids it | If the board has a switch for that: off, and an echo. Then on, and another. Then off during one | The first is refused with `(switch)`, the second goes out, and the third ends within 2 s |
| 4.18a **TRANSMITS**: the guard notices | Ten echoes, the second right after the first. Write down when the line goes high for the first time in each, and when the guard's first report with `state=on` comes, from a copy of the serial port | The report comes well below 2 s after the start each time, and no transmission ends by itself. The hotspot ends one that the guard has not noticed after 2 s |
| 4.18b **TRANSMITS**: each word | Bring about each reason that the guard has, one at a time, as its own description says | The log and the status page name it as in [this list](troubleshooting.md#guard--or-tx--has-to-wait-), and nothing goes out |

If the guard can cut the radio's supply, take this step, too:

| Step | Run | Pass |
|---|---|---|
| 4.18c **MAY TRANSMIT**: the guard cuts the supply | As the guard's own description says, bring it to cut the supply. Once with a hotspot that only receives, and once with `--transmit`. Then start the hotspot with `--transmit` while the supply is still cut. At last switch the supply off and on, and start it again | Each time the log names `(supply=cut)`, and the hotspot ends within 10 s with exit code 75, which `echo $?` shows. After the last start it receives, and after about 11 s an echo goes out. The log of `sx1255-watchdog` has one line about it at most every 5 minutes, and not one every second |

### What works on a new board

`board_check` tells in about half a minute what works on a board with an SX1255, and what does
not. **It never transmits**: the first thing that it does to the chip is to switch the
transmitter off, and it can neither switch any part of it on nor raise its gain above the lowest.
It plays nothing, unless you say `--play-silence`: then it plays zeros, and only zeros, and the
transmitter stays off all the same. It has not been tried with a real chip yet. The hotspot must
not run at the same time.

**Stop a hotspot that is started again when it ends**, or it comes back in the middle:

- With the [scripts for BusyBox's init](configuration.md#the-sx1255-board),
  `/etc/init.d/S90hotspot stop`, and afterwards `start`. `kill` is not enough: the script starts it
  again, after 10 s if its settings do not allow transmitting, and otherwise after 5 minutes.
  `/etc/init.d/S90hotspot status` has to say `not running`, and not that it will be started.
- With systemd, stop the service that you have made for it.

The watchdog can go on: it leaves a chip alone whose transmitter is off.

```bash
cargo run --release -p hotspot --example board_check
cargo run --release -p hotspot --example board_check -- --label "board 3" --json boards.jsonl --carrier 441000000
```

It looks for what the overlay of M17's board brings: `/dev/spidev0.0`, a GPIO line named
`SX1255_RESET`, and a sound card named `SX1255`. An evaluation kit needs its wires on the same
pins. Any other computer needs a device tree that gives these names. A Raspberry Pi with little memory builds this slowly. On another computer with the
[tools for that](../CONTRIBUTING.md), this makes the program for a 64-bit system, as
`target/aarch64-unknown-linux-gnu/release/examples/board_check`:

```bash
cargo zigbuild --release -p hotspot --example board_check --target aarch64-unknown-linux-gnu.2.31
```

For a 32-bit system, take `armv7-unknown-linux-gnueabihf.2.25`.

| Option | What it adds |
|---|---|
| `--label NAME` | A name for this board, for the log |
| `--json FILE` | Adds one line to the file, with every check and every number. So one file can have all boards |
| `--carrier HZ` | Looks for a signal generator's plain carrier at that frequency, 400020000 to 510000000. **About -60 dBm on the receive connector. Above 0 dBm nothing is right, and above +6 dBm the chip may break**, by its datasheet. Never a handheld |
| `--guard PORT` | Listens to the [transmit guard](configuration.md#a-board-with-a-transmit-guard) of a board that has one, such as `/dev/ttyS1` |
| `--hours N` | Goes on receiving for so long, and gives each gap, each loss of lock and each reset of the chip a line with its time |
| `--play-silence` | Plays zeros for about 5 seconds, as the hotspot plays what it transmits. See [below](#play-silence) |

Each check prints one line. After `FAILED` and `to compare` comes what to look at, the most likely
first.

| A line begins with | Meaning |
|---|---|
| `ok` | As it should be |
| `FAILED` | Not as the datasheet says, or the hotspot cannot work with it. **Begin with the first line that failed**: what comes later often follows from it |
| `to compare` | Unusual, but only by a guess: no datasheet has a number for it, and nobody has measured good boards. It is no failure. Compare it with other boards |
| `note` | Only a number, for the log. Nobody knows yet what is usual, so nothing judges it, and the totals at the end do not count it |
| `not checked` | What it depends on has failed, the board does not have it, or an option is missing. The line says which |

The exit code is 0 if nothing failed, 1 if something did, and 2 if it could not begin or was
stopped with Ctrl-C. After one Ctrl-C it puts the chip to sleep and ends. After a second one, or
`kill -9`, it cleans up nothing: the chip may go on receiving. The transmitter is off then, too,
as it was all the time.

| It says | What was tried |
|---|---|
| `SPI device`, `GPIO lines`, `sound card`, `sound programs`, `kernel's counts`, `bits` | What Linux shows of the board, and whether `arecord` and `aplay` are installed |
| `SPI answers`, `SPI patterns` | The chip's version, and 4000 values written and read back. It tells apart: always 00, always FF, always the same, moved by one bit, turned round, and single wrong bits |
| `reset pin` | A register is back at the value that the datasheet gives |
| `transmit registers` | Those of the transmitter's frequency and filters hold what is written, while the transmitter is off. Afterwards 441.150 MHz is in the chip, and not the 385.778 MHz that a reset leaves |
| `oscillator`, `receive PLL` | The chip's own signs, at 14 frequencies from 400.02 to 510 MHz, with up to three tries at each. If the chip does not say that its oscillator runs, a lock proves it all the same |
| `supply` | The chip's own sign while it receives. The datasheet does not say below how many volts it calls the supply low, so a low one is only `to compare` |
| `lock pin` | The line `RADIO_PLL_LOCK_RX`, if there is one, against the chip's register while it receives. Then once in standby, where nothing can be locked: a pin that is high there may always be high. The datasheet does not say what it is in standby, so that is only `to compare` |
| `transmitter's lock pin` | Nothing: `RADIO_PLL_LOCK_TX` shows something only while something is transmitted |
| `guard's reports`, `guard ready` | Only with a transmit guard. If it says something about the board's second sign of life, `guard ready` shows its word: `idle`, `seen`, `miss` or `live`. If it says something about the radio's supply, that word is there, too: `on`, `off` or `cut`. Only the reason that the guard gives decides whether that is a fault, and `cut`, which always is one |
| `sign-of-life pin`, `sign-of-life wire` | The first is only what Linux sees at its own end of the line. The second is `ok` if the guard's reports say `beat=alive` while the line changes and did not before. **Else it is `not checked`, and the wire may be broken.** A guard may count the changes only while the transmitter's amplifier is on, which is bit 3 of register 0x00. This program never switches that on, so with such a guard the wire is always `not checked`. It is then first proven by the first transmission into a load, step 4.7: with a broken wire the guard ends that one if it lasts longer than half a second, and the hotspot says `(heartbeat)`. Step 4.14 shows the rest |
| `samples`, `sample counter`, `sample rate`, `gaps` | Whether they come, evenly and at 125000 a second |
| `sound buffer` | How much the sound driver has granted. With less than 100 ms the computer loses samples sooner. That is the kernel's limit and not the board's: some sound drivers grant only small buffers, such as 4096 samples, or 33 ms, in periods of 512. What helps is in [the configuration](configuration.md#so-that-no-samples-are-lost) |
| `I and Q alive`, `sample format`, `level`, `clipping`, `DC offset`, `I and Q balance` | What the samples look like. The DC offset is judged at a gain of 24 dB, which the hotspot has unless you change it, and the log has it for all |
| `single spikes` | Samples that fit to neither neighbour, as after a bit that was read wrongly |
| `gain steps` | With a carrier, each step to 3 dB. Without one, only that the noise rises. If it hardly does, by less than 3 dB, the chip may hear nothing at all: use `--carrier` |
| `receive path` | Always `not checked`, and only there without `--carrier`: the chip's own noise says nothing about the way from the connector to the chip |
| `carrier`, `order of I and Q`, `word position`, `image` | Only with `--carrier`. The receiver is also tuned 5 kHz lower, to see to which side the carrier moves. `word position` needs a carrier that is too strong at the highest gain. If it says that none was, raise the level, but stay far below 0 dBm |
| `chip stays set up`, `transmitter off` | At the end. `transmitter off` also covers the line `SX1255_TX_STATE`, if there is one. An open wire there looks the same as a transmitter that is off |
| `processor` | The hotspot's receiver on made-up samples. Below 20 % of one core is enough and up to 40 % is tight: a Raspberry Pi that is hot or short of power goes down to 600 MHz, and then needs up to 2.5 times as much |

These can say `FAILED`:

- By the datasheet: `reset pin`, `transmit registers`, `oscillator`, `receive PLL`, `lock pin` while
  it receives, `image`, and `I and Q balance` with a carrier.
- As gross faults, for which no datasheet is needed: a wrong bit in `SPI answers` or `SPI patterns`,
  a dead or very weak channel in `I and Q alive`, bits in the wrong place in `sample format`,
  `clipping` at a gain of 24 dB or less, no `carrier` at all, a wrong `order of I and Q`, and a
  `sign-of-life pin` that is not as it was set.
- As needs of the hotspot: what Linux shows of the board, `samples`, `sample counter`,
  `sound buffer` if Linux does not say how large it is, `sample rate`, `gaps`, `chip stays set up`,
  `soak`, fewer than three good `guard's reports`, `guard ready`, `transmitter off`, a `processor`
  that is too slow in any case, and [with `--play-silence`](#play-silence) `playing silence`,
  `player's counter`, `sign-of-life logic` with no change at all or more than 400 ms from one to the
  next, and `recording starts anew` if there is no recording at all.
- **Any check that needs samples, if they stop in the middle:** the first one that is still missing
  then says `FAILED`, and why no samples come. That is no fault of what it is named after.

These can only say `to compare`: `supply`, `DC offset`, `gain steps`, `single spikes`,
`word position`, `I and Q balance` if there is only noise, and how far off the `carrier` is, as nobody
knows how much of that is the generator's.

Some that can fail can also say `to compare`, if it is less bad: `lock pin` if it is high in standby,
`oscillator` if the chip does not say that it runs but the synthesizer locks, `guard's reports` with a
bad line among good ones, `processor` above 40 %, `soak` if one measurement of the rate did not fit,
`sign-of-life logic` above 120 ms, and `recording starts anew` if the player stalls, or if either of
the two fails then.

**What it cannot see:** anything of the transmitter but its registers, so neither its power, its
filters, its lock nor its connector; without `--carrier`, whether anything gets from the connector to
the chip; how sensitive the receiver is, as the level of the generator is not known
to it; harmonics and other signals that the board itself makes, if they are not on the channel; a
crystal that is off by less than the generator is; samples that get lost without Linux noticing;
without a strong carrier, words that begin one bit early, which only doubles every value; and the
real speed of SPI, of which Linux tells only the limit that was set.

#### Play silence

With `--play-silence` the program also uses the part of the sound card that would feed the
transmitter, the way the hotspot does. **The transmitter stays off, its gain stays at the lowest,
and only zeros are played.**

| It says | What was tried |
|---|---|
| `playing silence` | Zeros for 3 seconds without a gap, and how large a buffer the driver has granted, as in [step 4.6a](#the-sx1255-board). With more than 24576 samples the hotspot does not transmit, so that is a failure |
| `player's counter` | Linux counts what is played, `hw_ptr`, and how large its steps are |
| `sign-of-life logic` | The hotspot's own code would change the line of a transmit guard in time with that count. The line itself is not touched |
| `recording starts anew` | The recording ends and begins again while the zeros are played. The player goes on, or it stalls, or there is an error. That is up to the kernel's driver and not to the board, so write it down. The zeros come from a thread of their own, so a recorder that begins slowly does not let the player run dry. It is `FAILED` only if the recording fails before that, and then nothing is said about the player |

**It does not show that the data wire into the chip works.** The chip does not say what it hears
there. Only [step 4.7](#the-sx1255-board) and those after it can.

### The pace of the samples

`pace` measures how fast the samples of an SX1255 come, as the hotspot does before it may
transmit, and prints each result. It never transmits. The hotspot must not run at the same time.

```bash
cargo run --release -p m17-radio --example pace -- 3600
cargo run --release -p m17-radio --example pace -- 60 CARD 96000
```

The second one records from another sound card. `arecord -l` shows its name.

### Plain signals for an analyser

**`signal_tx` TRANSMITS with an SX1255.** It sends one steady signal, so that an analyser can
show what the board adds to it. Nothing in it says who sends, so it is for a dummy load and
**never for an antenna**. It has not been tried with a chip yet. The hotspot must not run at
the same time.

```bash
cargo run --release -p hotspot --example signal_tx -- hotspot.toml 30 tone --transmit dummy-load
```

It takes the hotspot's configuration, with `uri = "sx1255:"` and `enabled = true` under
`[transmit]`, a time of 1 to 179 seconds, and one of these:

| Signal | On an analyser |
|---|---|
| `carrier` | One line on the channel. **The chip's own oscillator is on the channel, too, and leaks out there.** Nobody can tell the two apart: leakage 15 dB below the carrier would make its level wrong by up to 1.4 dB one way or 1.7 dB the other. It is for the frequency, the power, the harmonics and the noise beside the carrier, and says nothing about the leakage |
| `tone` | One line 1.6 kHz above the channel, as strong as the `carrier`. What is on the channel is the leakage. What is 1.6 kHz below it is the image, which comes from I and Q that are not quite equal, or not quite 90 degrees apart |
| `m17` | M17's bit error rate test, which [`bert`](#bit-error-rate) counts errors in |

The tone itself has weaker lines beside it, every 4.8 kHz and 74 dB or more below it. The
nearest are 3.2 kHz below the channel and 6.4 kHz above it. Anything stronger, or elsewhere,
comes from the board. All three signals have the
same amplitude as the hotspot's, 0.7 of what the chip takes, and `gain_db` sets the power.

It goes the hotspot's own way to the radio, with the ten channels, at most -20 dB, 180 s, the
[watchdog](configuration.md#transmit-with-the-sx1255-board) and the sign of life for a
transmit guard. So it also waits about 11 s until the sample rate is measured and the watchdog
checked. If anything refuses, it says `error: ...` and ends with exit code 1, and
nothing has been sent. A guard that cuts the radio's supply ends the signal, too, and the error
says so. The exit code is 1 then as well: nobody starts this tool again by itself. The limit of
10 minutes in any 15 is not part of that way. In place of it, the tool waits after sending for
three quarters of the time that the transmitter was on. If it is not sure that the transmitter
is off, it says so before and after that wait, and Ctrl-C ends it at once.

Ctrl-C ends the signal early. **Wait until it says that the transmitter is off.** A second
Ctrl-C does not wait: the transmitter may still be on until the watchdog switches it off. If
in doubt, pull the Raspberry Pi's plug.

With `--transmit --tx-iq FILE` in place of `--transmit dummy-load` it writes the signal to a
file, as `bert_tx` does, and uses no radio.

For these steps an analyser with a 50 ohm input, and the attenuation that it needs, takes the
place of the load. Do steps 4.1 to 4.7 first.

| Step | Run | Pass |
|---|---|---|
| 4.19 **TRANSMITS**: a plain carrier | `carrier` for 30 s, with `gain_db = -39.0` | It says `sent 30.0 s; the transmitter is off`, and the analyser shows nothing after that. Write down the frequency, which has steps of 30.5 Hz, and the level of the carrier and its harmonics |
| 4.20 **TRANSMITS**: leakage and image | `tone` for 30 s, at `gain_db` -39, -30 and -20, with a resolution of 300 Hz or less | Written down for each, in dB below the line: what is on the channel, what is 1.6 kHz below it, and any other line within 12.5 kHz. The leakage should be about what step 4.9 found |
| 4.21 **TRANSMITS**: it ends when it has to | `carrier` for 60 s, Ctrl-C after 5 s. Then the same with `systemctl stop sx1255-watchdog` before it | The first: off at once, and it says so. The second: `error: transmitting is refused: the transmit watchdog is not running`, and nothing on the analyser |
| 4.22 **TRANSMITS**: bits | `m17` for 60 s, received by another radio with [`bert`](#bit-error-rate) | Written down: the errors, and the level at which they begin |

## A loop into another receiver

A second receiver shows what the Pluto really sends, without an antenna. Any software radio
receiver that tunes the channel and records to a file will do.

**This TRANSMITS.** It needs an amateur radio licence, like the other steps that do, and the
[transmit watchdog](../device/README.md#transmit-watchdog).

- **Connect everything while the Pluto has no power**, with both of its USB cables out. It
  transmits by itself for some seconds at every power-up, also if you only want to receive.
- Screw two 30 dB attenuators to the Pluto's transmit port, then a cable, then the receiver.
  **The 60 dB must be there before the Pluto gets power, and stay until it has none.** Without
  them the Pluto can overload or damage the receiver. They are also the load for the transmit
  port.
- Use 50 ohm attenuators made for 441 MHz and for 2.45 GHz, where the Pluto transmits at
  power-up. This is for a Pluto alone, which is weak, and not for a handheld or a board with a
  transmit amplifier.
- If the receiver can feed an antenna amplifier through its socket (a "bias tee"), switch that
  off.
- **Never connect an antenna anywhere in this loop.** Leave the Pluto's receive port empty, or
  put a 50 ohm terminator on it.

Put the receiver's centre beside the channel, not on it. Record the transmissions, for example
[from a simulated reflector](#feeding-the-hotspot-from-a-simulated-reflector), and let programs
that are not ours read the file, such as SDRangel or dsd-neo.
[`loop_check.py`](../device/bench/README.md#judging-a-test-loop) can then compare a list of what
was sent with a report of what was received.

Done on 1 January 2027 with one ADALM-Pluto and a USB receiver, which recorded at 960 kS/s
around 440.950 MHz. The channel was 441.150 MHz, and the level setting -40 dB unless said
otherwise. The readers were SDRangel 8.4.0, dsd-neo and m17-demod. m17-demod has the same
M17 code as SDRangel, so the two count as one.

| Sent | Result |
|---|---|
| Blind test: 3 voice transmissions and 2 text messages, random contents, random order, not told to the receiving side before its report | All right. Every voice frame was right in m17-demod; dsd-neo damaged or lost 3 of 674. Only SDRangel read the texts: dsd-neo does not take the metadata that the hotspot puts into a packet's link setup, which the specification allows |
| 170 s of voice, and 20 transmissions of 1 s | 4750 of 4750 frames read right by at least one of the programs |
| Bit error rate test of 60 s | m17-demod: 295,500 bits, 0 wrong. dsd-neo counted 667 wrong bits in the same recording: 558 by a known fault of its own, the rest in 6 frames that m17-demod read without an error |
| Bit error rate test of 10 s at each of -40, -35, -30, -25 and -20 dB | m17-demod: 246,250 bits, 0 wrong. dsd-neo counted 420 wrong bits, 84 at each setting, in the pattern of its known fault. The steps measured 4.95 to 5.08 dB. Deviation 2394 to 2395 Hz |
| 181 s of voice | Ended by itself after 179.96 s with an end marker, 4496 of 4496 voice frames right, nothing of the rest. One try |
| A reflector stream that stops without an end, after 125 frames | 25 frames of silence and an end marker. One try |
| The hotspot killed with `kill -9` while it transmits | The signal stopped about 0.3 s later, at the end of a frame. A bare carrier 29 dB below it stayed for 0.7 s, until the watchdog had switched it off. One try |
| A power cut, after which the hotspot started by itself | Nothing on the channel or near it. A burst would be at least 51 dB weaker than [the one fixed](../CHANGELOG.md). One power cut |
| The first voice after that power cut | 250 of 250 frames right, deviation 2395 Hz. The image was 35 dB below the signal |

Quality of the signal:

- Modulation error 1.1 % at -20 dB. That includes the receiver's own noise, so the
  transmitter's own is not more.
- Carrier left over in the signal: 29 dB below it at -40 dB, 39 to 40 dB below it at -25 and
  -20 dB.
- Image: 47 to 54 dB below the signal at the settings where it could be seen. Before the
  power cut it was more than 41 dB below at the setting of the first voice after it; after it,
  35 dB. The probable reason is that the chip then has only a calibration made for 2.45 GHz.
  That is concluded from the driver's source, not measured. No frame was lost by it, and the
  image lies inside the channel.

Not measured: output power in dBm, harmonics, frequency accuracy (the receiver itself may be
220 Hz off), a real M17 radio, anything into an antenna, and the receiving direction. What
the Pluto sends by itself at 2.45 GHz while it starts was not seen: the receiver cannot tune
there.

## SDRangel

[SDRangel](https://github.com/f4exb/sdrangel) has an M17 transmitter and receiver that
are not ours. It can check the hotspot's signal, and make signals for it, in files and
without a radio. On Ubuntu 26.04, use the package from its release page: its
documentation says that the M17 parts exist only on Linux.

**It plays what it receives. Turn the sound down first.** Start it with its log in a
file, and use another terminal in the same folder:

```bash
sdrangel --scratch -a 127.0.0.1 -p 8091 >sdrangel.log 2>&1
```

Let it receive the hotspot's answer to an echo, `reply.cs16` from
[the README](../README.md#first-into-a-file):

```bash
device/bench/sdrangel.py rx reply.cs16 384000
```

A line with `decode_lsf` has your callsign, and `EOS` is the end. Let it transmit, and
decode that:

```bash
device/bench/sdrangel.py text sdrangel.cs16 384000 YOURCALL "" "Hello"
cargo run --release -p m17-radio --example replay -- sdrangel.cs16 cs16 384000
```

`generate` makes speech, text messages and bit error rate tests to receive with it:

```bash
cargo run --release -p m17-radio --example generate -- text.cs16 384000 "text:Hello" YOURCALL @ALL
```

Done on 28 December 2026 with SDRangel 8.4.0, both ways:

| Sent | By the hotspot's code, received by SDRangel | By SDRangel, received by ours |
|---|---|---|
| Voice | Callsigns, checksum and end are right. 11.7 s of speech, sent back by the hotspot, sound as from the reference decoder all the way | 125 frames, none lost |
| Text message | Word for word | Word for word |
| Bit error rate test | Recognised. It shows the count only in its window, which was not looked at | No error in 24,607 bits |

"Sound as" means that the energy in bands of 200 Hz follows that of `c2dec`, Codec2's own
decoder, with a correlation of 0.86. The same speech shifted by 2 s has 0.25.

A file from [`bert_tx`](#send-one-into-a-load) was tried on 29 December 2026: SDRangel
recognised the test at once and stayed with it for all of its 10 s.

What to know about version 8.4.0:

- It ends (`Assertion 'synced' failed`) when it takes noise for a bit error rate test,
  often within seconds. A squelch prevents that, but then it can miss the first frame,
  and with it a text message.
- It turns the destination `@ALL` into ` ALL`. Leave it empty to call everyone.
- Its last voice frame does not say that it is the last. The hotspot takes the end marker
  that follows.
- Its outer deviation is about 2310 Hz in place of 2400.
- It has no channel list and no time limit. Before it transmits with a Pluto, put a load
  or attenuators on the transmit port, and install the
  [watchdog](../device/README.md#transmit-watchdog), which also stops SDRangel after
  185 s.

## Feeding the hotspot from a simulated reflector

In `hotspot.toml`, add:

```toml
[reflector]
host = "127.0.0.1"
module = "A"
```

Then, in two terminals beside the hotspot, run the reflector and send from
another callsign (4250 frames are 170 s; this is 1.6):

```bash
cargo run --release -p m17-net --example reflector
```

```bash
for i in 1 2 3 4 5; do
    cargo run --release -p m17-net --example link -- 127.0.0.1 A AB1CD --send @ALL 4250 --seconds 180
done
```

For 1.4, send once, with `1500` frames. The hotspot runs on the Pluto there, so
link the two with `m17-tunnel`, as in
[Internet for a Pluto](../README.md#internet-for-a-pluto), with `127.0.0.1` as
`REFLECTOR`.

## Result sheet

```markdown
| Step | Result (number) | Pass | Notes |
|---|---|---|---|
| 1.1 Samples flow | gaps: | | |
| 1.2 limits.sh | ok/FAILED: | | |
| 1.3 Cable pulled | off after s, s, s | | |
| 1.4 Cable pulled, on the Pluto | s | | |
| 1.5 Bit error rate test sent | frames: | | |
| 1.6 Heat | ends of 170 s: /3, then s | | |
| 2.1 Gain steps | dB, dB, dB | | |
| 2.2 Harmonics, first look | dB, dB below | | |
| 2.3 Frequency | ppm ± | | reference: |
| 2.4 Second reference | ppm ± | | reference: |
| 2.5 Warm-up | ppm, ppm | | |
| 2.6 Harmonics, analyser | dB below | | |
| 3.1 Handheld proved | /5 | | firmware: |
| 3.2 Receive | /10, Hz, Hz deviation | | |
| 3.3 Sensitivity | dB | | |
| 3.4 Late, back to back | s; /2 | | |
| 3.5 Long and unusual | | | |
| 3.6 ECHO | /5 | | |
| 3.7 Parrot | /5 | | |
| 3.8 Live hour | | | |
```
