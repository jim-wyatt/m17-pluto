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
| 1.4 **TRANSMITS**: the same, hotspot on the Pluto | As 1.3; hotspot on the Pluto with `--transmit`, fed through `m17-tunnel` ([how](#feeding-the-hotspot-from-a-simulated-reflector)) | Send 60 s, pull the data cable after 10 s, plug it in again after a minute, then on the Pluto `grep hotspot: /var/log/messages` and `cat /sys/bus/iio/devices/iio:device*/out_altvoltage1_TX_LO_powerdown` | The `TX: end` line says at most 12 s, and the file reads `1` |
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

**`bert_tx` TRANSMITS with a Pluto.** The test carries no callsign, so it is for a dummy
load and never for an antenna. It takes the
hotspot's configuration, with `enabled = true` under `[transmit]`, and a time of 1 to 179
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
the transmit oscillator on for 0.5 to 0.8 s, and nobody knows yet what leaks out.

| Step | Run | Pass |
|---|---|---|
| 4.1 The board is found | `ls /dev/spidev0.0`; `gpioinfo \| grep SX1255`; `arecord -l`; `aplay -l` | Each shows the board. The card is called `SX1255`, with recording as device 0 and playing as device 1 |
| 4.2 Receive | The hotspot without `--transmit` | `radio: SX1255, ...`, which also means that its registers read back and that the reset pin works. No `overrun` in an hour |
| 4.3 A handheld | Steps 3.1 and 3.2 with the hotspot | Your callsign, and not a mirror image: a wrong order of I and Q decodes nothing. Write down the best `gain_db` |
| 4.4 The watchdog alone | Start it, stop the hotspot, reset the chip: with `gpioset`, set the pin `SX1255_RESET` to 1 and then back to 0, as the chip does nothing while it is 1. Then set register 0x00 to 0x05 with the board's own tool | It reads 0x01 again within a second. In the log is no line, as nothing was on the air |
| 4.5 **TRANSMITS**, by mistake at most: the check | `--transmit`, and nothing to send. Another receiver at the load, or close to it | The hotspot starts. Write down what is heard on the channel during the check, 0.5 to 0.8 s at the start and every 4 to 5 minutes. The datasheet does not say how much the switched-off amplifier lets through |
| 4.6 Receive during the check | As 4.5, with a handheld that begins to send just then | Its callsign appears as usual |
| 4.7 **TRANSMITS**: the first time | `gain_db = -39.0`, one echo of 15 s | `TX: end`, no `samples came too late`, no `something switched the transmitter off` |
| 4.8 **TRANSMITS**: another receiver | As 4.7, received by SDRangel or a handheld | It decodes. Write down the frequency error with `ppm = 0.0`, the deviation, the level of the other sideband, of the carrier in the middle, at 125 kHz and its multiples, and of the harmonics |
| 4.9 **TRANSMITS**: the carrier | As 4.7. Look at the first 0.13 s, before the signal begins | Its level below the signal is written down. The datasheet gives 8 dB below a signal at -10 dBFS, before a calibration that the hotspot does not do. That would be about 15 dB below ours, and may cost others some range |
| 4.10 **TRANSMITS**: power | `gain_db` at -39, -30 and -20, a power meter in place of the load | Written down. -20 should be about -15 dBm, and no more than -10 |
| 4.11 **TRANSMITS**: something hangs or is killed | During a transmission: `kill -9` the hotspot; `kill -STOP` the hotspot; `kill -STOP` its `aplay` | Off within a second, 3 times of 3, and the log of the watchdog says `no samples` |
| 4.12 **TRANSMITS**: the watchdog is stopped | With the hotspot running and nothing sent or heard: `systemctl stop sx1255-watchdog`, and wait for the refusal. Then `systemctl start sx1255-watchdog`, and wait again. Then `kill -STOP` the watchdog, and wait 10 s | The log says that transmitting is refused, before anything is sent. That can take until the next check, about 5 minutes; a transmission before it would run without a watchdog. After the start, up to 5 minutes later: `the transmit watchdog works again`. After `kill -STOP`, `systemctl status` shows that systemd has started it again |
| 4.13 **TRANSMITS**: the system goes down | During a transmission: `systemctl reboot`; then `reboot -f` | The first ends in silence. For the second, write down how long the carrier stays |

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
