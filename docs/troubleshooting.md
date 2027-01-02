# Troubleshooting

Start with `./hotspot hotspot.toml --check`, or `target/release/hotspot` in place of
`./hotspot` if you built it. It uses no radio and says what
your configuration means. For a Pluto,
[install-hotspot.sh](../device/README.md#hotspot) runs this check there.

On a PC the log is what the program prints. On a Pluto, run
`grep hotspot: /var/log/messages` there.

`...` below stands for text that varies.

## Installing and updating

### `... unknown field ...`, or settings refused after an update

```text
error: hotspot.toml: line 4: radio: unknown field `squelch`, expected one of `uri`, ...
```

The program does not know this setting. It may be a typing mistake, or a setting of
[another version](configuration.md#settings-and-versions): see the changelog. Remove or
rename it as [the configuration](configuration.md) says.

`install-hotspot.sh` then says `The new hotspot refused these settings`. It has changed
nothing on the Pluto, and a hotspot installed before goes on with its old settings.

### The hotspot does not start on the Pluto

`install-hotspot.sh` ends with `The new hotspot is installed, but it does not run`, or
`sh /mnt/jffs2/hotspot.sh status` says `not running`. The log says why. It is kept only
until the power goes off:

```sh
ssh root@192.168.2.1 'grep hotspot: /var/log/messages'
```

- `not started: error: ...`: the settings are refused, and the rest of the line says why.
- `error: ...`, then `ended, starting it again`: the line before says why. With
  `--transmit` in `autorun.sh`, it is often the [watchdog](#error-tx-the-transmit-watchdog-is-not-running-)
  or [`enabled = true`](#error-transmitting-is-off-transmitenabled-is-not-set).
- `cannot unpack the hotspot`: the stored program is missing or damaged. Run
  `install-hotspot.sh` again.

### `... libiio.so.1: cannot open shared object file ...`

On a PC, ADI's libiio 1.0 package is not installed. Ubuntu's own libiio is older and
does not do. Install it as in step 1 of
[From the download](../README.md#from-the-download).

### `... cannot execute binary file: Exec format error`

The program is for another processor. The armv7 archive is for the Pluto: on your
computer, run only its `device/install-hotspot.sh` and `device/install-watchdog.sh`. The x86_64 archive is for a PC. With
`qemu-user` installed, the message is instead about a file in `/lib` that it could not
open.

### ``... version `GLIBC_...' not found ...``

The PC's system is older than the one the program was built on. The x86_64 release is
for Ubuntu 26.04. On another one, [build from source](../README.md#build-from-source).
The libiio package named there is for Ubuntu 26.04 too, so you may have to
[build libiio](https://github.com/analogdevicesinc/libiio) first. Nobody has tried this.

### `device/install-hotspot.sh: No such file or directory`

Run it in the top folder of the armv7 archive or of the source. The x86_64 archive does
not have it.

## The radio

### `radio: connecting to ip:192.168.2.1: ...; trying again`

The Pluto does not answer. Without `--transmit`, the hotspot keeps trying and prints
this advice once. With `--transmit` it exits instead, with `error: TX: connecting to ...`.

```text
radio: try `iio_info -u ip:192.168.2.1`, and check the cable and the Pluto's USB driver on the computer; only one program can use the radio at a time; see docs/troubleshooting.md
```

- Check the cable, and that the Pluto has started.
- Run `iio_info -u ip:192.168.2.1`.
- Use the IP address, not `pluto.local`. Name lookup of `.local` often fails in
  WSL.
- Both ADALM-Pluto and PlutoSky R1 use 192.168.2.1 over USB by default, so two at
  once clash. An R1 also calls itself a Pluto, and all of them have the same serial
  number, so only the address tells them apart.

On Windows with WSL2:

1. Install Analog Devices' PlutoSDR USB driver in Windows. Windows then sees a
   network adapter, and WSL normally reaches the Pluto through it.
2. In Windows, check `ping 192.168.2.1`. If that fails, the problem is the cable
   or the driver.
3. If Windows can reach it but WSL cannot, try mirrored networking: put
   `networkingMode=mirrored` under `[wsl2]` in `.wslconfig` in your Windows user
   folder, then run `wsl --shutdown`.
4. Another way, not tested by this project, is to attach the USB device to WSL
   with `usbipd-win` and set `uri = "usb:"`.

### `... Device or resource busy ...`

Only one program can use the Pluto at a time. Stop SDRangel, a second hotspot or
whatever else has it. On a Pluto with the hotspot installed, stop that one with
`sh /mnt/jffs2/hotspot.sh stop`.

With an SX1255 it says `SX1255_RESET: ... Device or resource busy ...`. Stop the other
program that has the board's reset pin, such as a second hotspot.

### With an SX1255: `radio: ...; trying again`

The hotspot tries again every 5 seconds. No real board has been used yet, so please report
what you see in an [issue](https://github.com/jim-wyatt/m17-pluto/issues). To find out what is
wrong with a board, stop the hotspot and run
[`board_check`](bench-tests.md#what-works-on-a-new-board), which never transmits.

| It says | What to try |
|---|---|
| `/dev/spidev0.0: No such file or directory` | The board's overlay is not loaded. Install it as [the board's own guide](https://github.com/M17-Project/SX1255_HAT-hw/blob/main/sw/README.md) says, and restart |
| `/dev/spidev0.0: Permission denied` | Add your user to the groups: `sudo usermod -aG spi,gpio,audio $USER`, then log in again |
| `there is no pin named SX1255_RESET` | As both above |
| `no SX1255 answers` | Is the board pushed onto all 40 pins? If the system or a guard switches the radio's supply, is it on? |
| `arecord is missing, ...`, `aplay is missing, ...` | `sudo apt install alsa-utils` |
| `arecord: ... audio open error: ...` | `arecord -l` has to list a card `SX1255`. If it is busy, another program records from it |
| `no samples come from the SX1255` | The chip was set up but sends no clock. Restart the Raspberry Pi |
| `the SX1255 sends about ... samples a second and not 125000` | Either the crystal on the board is not one of 32 MHz, or the computer was too busy to measure. It measures again by itself. Until it fits, the hotspot does not transmit |
| `... again and again, so its crystal is not one of 32 MHz` | The same rate twice in a row. This program cannot use such a board: it would receive and transmit far beside the channel. If you are sure that the crystal is right, start the hotspot again |
| `the sample rate of the SX1255 is not measured yet` | That takes about 11 s each time the radio has been started, and longer if samples are lost. After 30 s the line says why, as below. It goes on measuring |
| `...: the computer is too busy`, `... too busy for a sound card's buffer of ... samples` | The hotspot did not get to look at the sound card in time. End other programs, and look for `overrun` in the log. If the buffer is smaller than 65536, the sound card's driver did not grant what was asked for. With one of 4096 samples the hotspot must not be late by more than 0.05 s for 5 s: [let it run ahead of other programs](configuration.md#so-that-no-samples-are-lost) |
| `...: its sound card counts in steps that are too large` | The driver counts whole periods only, and that is too coarse to measure by. Update the Raspberry Pi's system, and report it with its version, `uname -r` |
| `...: its sound card starts anew again and again` | Samples are lost all the time: look for `overrun` in the log. The Raspberry Pi is too busy |
| `...: another program records from its sound card`, `... does not record` | `fuser -v /dev/snd/*` shows who has it. End that program, and start the hotspot again |
| `...: Linux does not count what its sound card records`, `... does not say how large its sound card's buffer is` | While the hotspot runs, `cat /proc/asound/SX1255/pcm0c/sub0/status` has to show `state: RUNNING` and an `hw_ptr`, and `hw_params` in the same place a `period_size` and a `buffer_size`. If not, report it with `uname -r` |
| `register ... of the SX1255 holds ...` | The chip has reset itself. Now and then is no harm. If it goes on, look at the power supply: `vcgencmd get_throttled` should say `0x0` |
| `the reset pin does not reset the SX1255` | The hotspot needs that pin to switch the transmitter off when nothing else works, so it does not start without. Is the board pushed onto all 40 pins, and does `gpioinfo` show `SX1255_RESET` at GPIO25? |
| `the SX1255 had to be held in reset` | The hotspot could not switch the transmitter off over SPI, so it used the reset pin. Look at the power supply and the 40 pins before you transmit again |
| `there is no pin named SX1255_TX_KEEPALIVE` | With `radio.guard_port` the hotspot transmits only on a board [with that line](configuration.md#a-board-with-a-transmit-guard). `gpioinfo` should show it. Receiving goes on |
| `SX1255_TX_KEEPALIVE: ... Device or resource busy ...` | Another program has that line. Stop it, and start the hotspot again |
| `the SX1255 plays from a buffer of ... samples, and only once that is full. ...` | The sound card's driver did not grant the buffer of 16384 samples that was asked for, but a much larger one. The transmitter would be on for too long before the signal begins, so nothing is transmitted. Update the Raspberry Pi's system, and report it with `uname -r`. Receiving goes on |
| `Linux does not say how large the buffer is that the SX1255 plays from` | While something is to be transmitted, `cat /proc/asound/SX1255/pcm1p/sub0/hw_params` has to show a `buffer_size`. The transmitter was not switched on. The next transmission is tried. If it goes on, report it with `uname -r` |
| `TX: ... samples came too late, leaving gaps` | The Raspberry Pi was busy with something else for more than 0.1 s, or for 0.03 s if the sound card's driver grants a small buffer only. [Let the hotspot run ahead of other programs](configuration.md#so-that-no-samples-are-lost) |
| `the hotspot may not run ahead of other programs, ...` | Only a hint, and it is said once. [What to do about it](configuration.md#so-that-no-samples-are-lost) |
| `TX: ... something switched the transmitter off` | The watchdog did, or the chip has reset itself. `journalctl -u sx1255-watchdog` shows which |
| Every transmission ends so after half a second, and that log says `no samples` | Does `findmnt -no OPTIONS /proc` show `hidepid`? Then the watchdog cannot see whose samples they are. Mount `/proc` without it |

### `board_check` says `FAILED`

Most of its lines say themselves what to look at. Begin with the first one that failed. These
need more words:

| It says | What it means |
|---|---|
| `error: another program has the board, ...` | Stop the hotspot. If a script starts it again each time, [stop that](bench-tests.md#what-works-on-a-new-board). If it says `Permission denied`, add your user to the groups as [above](#with-an-sx1255-radio--trying-again) |
| `SPI answers: ... always 00` or `always FF` | The chip does not answer at all. Measure its 3.3 V first, then the reset pin, which must be low. If it adds `it does answer while the reset pin is set high`, the board turns that pin round |
| `SPI answers: ... shifted by one bit` | The two sides count the clock's edges differently: a wrong SPI mode, or a clock wire that rings |
| `SPI patterns: ... single bits wrong` | The wires work, but badly. The same bits each time point to one edge that is too slow, any bits to noise or a bad contact |
| `sample counter: Linux does not count` | The kernel was built without `CONFIG_SND_VERBOSE_PROCFS`. The hotspot receives with such a kernel, but never transmits |
| `sample rate: ... as with a crystal of ... MHz` | The board has another crystal. This program cannot use it |
| `sample format: ...` | The sound driver and the chip do not agree where a sample begins. The device tree has to say I2S |
| `to compare ...` | No failure. It is unusual by a guess of ours, which no datasheet backs. Compare it with other boards before you unsolder anything. For `gain steps`, `I and Q balance` and `sample format`, repeat it with a signal generator and `--carrier`, too |
| `oscillator: the chip does not say that it runs, but the synthesizer locks` | The crystal works. Please report it: nobody knows yet whether that bit of the chip can be trusted |
| `sound buffer: ... That is small` | The kernel's driver grants no more. The board is fine, but the computer loses samples as soon as it is late by more than that. Look at this first if there are `gaps` |
| `lock pin: ... high in standby, too` | No failure, as the datasheet does not say what the pin does there. But a pin that is shorted to 3.3 V looks the same. With the power off, measure from that line to 3.3 V |
| `recording starts anew: the recording failed` | It worked a moment before. So look at the clock wires and at the kernel's log. It says nothing about the player |
| `recording starts anew: the player STALLS` | The kernel's driver stops both directions when one ends. Please report it with `uname -r` |
| `transmitter off: ... WAS HIGH` or `the chip does NOT say that it is off` | **Pull the plug if in doubt.** This program switched nothing on, also not with `--play-silence`. After a failure of SPI it only means that the chip cannot be asked, and it is held in reset |
| `not checked` | What it depends on has failed, the board does not have it, or an option is missing. The line says which |

### The radio is ready, but nothing is heard

- Is the handheld in M17 mode, on the frequency in the `radio: ready` line?
- The Pluto may be [a little off frequency](#the-frequency-is-a-little-off).
- Try a fixed `gain_db`, for example `gain_db = 40`, especially if the handheld
  is very close. An SX1255 never sets it by itself: try values from 0 to 78.
- Real handhelds have not been tested with this receiver yet. A recording of the
  problem is welcome in an issue.

### Nothing works after the computer was asleep

A computer that sleeps can cut the power of a Pluto that it feeds. The Pluto then starts
anew, and as at every power-up its transmitter is on until the watchdog or a hotspot
switches it off. This was seen once, and a few minutes after the wake-up the USB link
went silent: unplug the Pluto and plug it in again. Keep a computer that feeds the
Pluto awake, and a dummy load on the transmit port.

### The frequency is a little off

The [status page](../README.md#status-page) shows the carrier offset of what is
heard. With a transmitter that you know to be accurate, divide the offset in Hz by
the frequency in MHz and add the result to `ppm`. For example, +882 Hz on
441.150 MHz means `ppm = 2.0` if it was 0 before, and -882 Hz means `ppm = -2.0`.

The offset is the difference between the two stations. If your only reference is a
handheld, its own error is part of it, often as much as 2 ppm. `ppm` moves your
own transmissions by the same amount. So the hotspot takes at most 25 for a Pluto and 3 for
an SX1255: what needs more is a mistake, such as `20` for `2.0`.

With a reference much better than 0.5 ppm, such as a generator locked to GPS,
[`calibrate`](bench-tests.md#frequency) measures the value and says how certain
it is.

### `recording: finished, no M17 heard; ...`

The file was read, but nothing in it could be decoded. Check that the format, the
sample rate and the signal's offset after `--iq` are those of the recording.

### `radio: overrun, samples were lost`

The computer did not keep up. Close other programs. With an SX1255,
[let it run ahead of them](configuration.md#so-that-no-samples-are-lost). WSL adds delays and jitter,
so occasional overruns there say little about other machines.

## The reflector

### `reflector: no answer from ..., still trying; ...`

- Check the host, port and module.
- Check that UDP gets out of your network.
- Check your callsign. Reflectors ignore callsigns they dislike.
- On a Pluto, check that `m17-tunnel` runs on the computer.

If the line ends with `it cannot be looked up or reached: check the host name and
your network`, the host name is wrong or there is no network.

### `reflector: link lost (...), trying again`

The link worked and then stopped. The hotspot links again by itself. If it does not, check
your network, and on a Pluto that `m17-tunnel` still runs on the computer.

### `reflector: ... refused the link: check the module, ...`

The reflector said no. Check the module letter and whether your callsign is
allowed there. After a change to `hotspot.toml`, restart the hotspot: it then asks
again at once.

Otherwise it asks again after a minute, then after 2, 4, 8, 16 and 32 minutes, and
then once an hour, so it comes back by itself when the reflector changes its mind.
The log says this once, until there has been a link. The status page shows the
time of the next try.

### `..., not relayed: callsign is not in relay_from`

Only your own callsign is relayed unless `relay_from` lists others.

### `..., not relayed: encrypted` or `unknown kind of stream`

The hotspot relays voice and data that are not encrypted. The other message is for a
kind of stream that the M17 specification does not define yet.

### `..., not relayed: another channel access number`

`radio.can` is set, and the radio uses another number. The line says which one, unless
it is 0. Set the same number in both, or leave `radio.can` out.

### The log says `relaying`, but nobody on the reflector hears it

- The reflector may be an older one, that is urfd, or mrefd before version 1.0. Those
  pass on only what is addressed to them. Set `legacy_destination = true` and `name` in
  the `[reflector]` section. Packets do not get through such a reflector at all.
- Data without voice is passed on, but others need a program or a radio that shows it.

### `..., not relayed: sent by another hotspot or a repeater`

Only hotspots and repeaters add the callsigns of others to a transmission. Passing it
on would bring back to the reflector what came from one, and two hotspots on the same
channel could do so for ever. If you did not expect another hotspot, look for one that
uses your frequency. The log says `RF: stopped relaying: sent by another hotspot or a
repeater` if it showed only in the middle of a transmission.

### `..., not relayed: listen-only link`

`listen_only = true` is set.

### `RF: packet damaged, nothing of it is used`

A packet has a checksum, and one wrong bit is enough to lose all of it: unlike voice,
it cannot have gaps. Send it again. If it happens often, the status page shows how
many frames are lost, and whether the
[frequency is a little off](#the-frequency-is-a-little-off).

### `RF: packet, ..., not relayed: no valid type or nothing in it`

The packet arrived undamaged, but does not say what it is as the M17 specification
wants it, or is empty. Reflectors would not pass it on. The radio that made it is at
fault.

### `RF: stopped relaying: longer than 180 s`

A transmission from your radio is cut off at 180 s, so that a transmitter stuck on
does not hold the reflector. The next transmission is relayed as usual.

### `RF: end, ..., N not sent for want of a link`

The reflector link was not up when those frames came, so they were not sent.
Look for the reflector lines before it.

### Nothing arrives from a reflector that runs on another computer

WSL in its default network mode passes replies, but not packets nobody asked for.
This matters if something on another machine sends to the hotspot first. Use
mirrored networking and allow the port in the Windows firewall.

## Transmitting and ECHO

### ECHO sends nothing back

- The log says `no echo: transmitting is off`: see [Transmitting](../README.md#transmitting).
- The log says `no echo: only for your own callsign`: your radio's callsign is not
  the one in `hotspot.toml`. To echo others, list them in `relay_from`, which
  needs a `[reflector]` section.

### `error: transmitting is off: transmit.enabled is not set`

You gave `--transmit`. Also set `enabled = true` under `[transmit]`. To only receive, take
`--transmit` away instead. On a Pluto it is in `/mnt/jffs2/autorun.sh`.

### `... MHz is not a hotspot channel, so transmitting is not allowed`

Use one of the [ten channels](configuration.md), or leave transmitting off.
`--check` reports this too. On a Pluto the hotspot then does not start at all,
also not to receive: the log says `not started: ...` with the reason.

### `error: TX: the transmit watchdog is not running ...`

Install the [watchdog](../device/README.md#transmit-watchdog). On the Pluto,
`ps | grep tx-watchdog` shows whether it runs. With an SX1255 the hotspot starts without
[its watchdog](configuration.md#transmit-with-the-sx1255-board), but does not transmit, as
below.

### `TX: transmitting is refused until the transmit watchdog passes a check, ...`

After every transmission the hotspot lets the watchdog switch the transmitter off,
to see that it still works. This time it did not, or the radio failed, and the end
of the line says which. The transmitter is off, and nothing is transmitted until the
watchdog passes. The status page shows `Transmitting refused`. Receiving goes on.

- `the transmit watchdog is not running on the board`: it has ended. Run
  `device/install-watchdog.sh`, which also makes the Pluto start it again whenever it
  ends. That restarts the Pluto.
- `the transmitter was switched off, but not by the transmit watchdog, or by an old
  one`: the watchdog is older than the hotspot, and `device/install-watchdog.sh`
  updates it. Or another program is using the same Pluto, such as a hotspot that is
  installed on it: stop that one with `sh /mnt/jffs2/hotspot.sh stop`.
- `the transmit watchdog is not running, see docs/configuration.md`: the one for an
  SX1255 is not installed, has ended, or waits for the board. `systemctl status
  sx1255-watchdog` and `journalctl -u sx1255-watchdog` may say why.
- Anything else is about the radio: see [The radio](#the-radio).

With an SX1255 this can also come while nothing is sent, as the hotspot looks every 4 to 5
minutes. And after each start of that radio the line says `refused until the sample rate has
been measured and fits`. That is normal for about 11 s. After that, see
[what the end of the line means](#with-an-sx1255-radio--trying-again).

The hotspot checks again after 5, 10, 20 and 40 minutes, and then every hour, while
nobody is heard. It also does when the radio is back after it was away. Then the log says `TX: the transmit watchdog works,
transmitting is possible`. If you restart the hotspot before that, it does not
start with `--transmit` and a Pluto.

### `guard: ...` or `TX: ... has to wait: ...`

Only with [`radio.guard_port`](configuration.md#a-board-with-a-transmit-guard): the board's
transmit guard complains, or nothing comes from it. This has not been tried with a real
board. The word in brackets is the guard's own.

- `nothing comes from it on ...`: is it the right port, and may you read it? The groups
  `dialout` or `tty` often may. After 10 s without a report no transmission begins.
- `it switched the transmitter off: ...`: nothing is transmitted until the guard is ready
  again. About 11 s later the hotspot switches the radio's transmitter off once more, in case the
  guard waits for that, but not more often than every 5 minutes. If it repeats, the word says
  where to look. With `heartbeat`, the hotspot or `aplay` stood still, or the Raspberry Pi is too
  busy.
- `it has not noticed the transmission`: 2 s after the start the guard still knew nothing of it, so
  the hotspot ended it. Look at the 40 pins: the guard does not see what is written to the radio.
- `it did not let the transmission out: ...`: the word says why. The hotspot ended it, and tries
  the next one.
- `... That was not the first time, so the next one has to wait`: two in a row did not go out. The
  hotspot tries one after 5 minutes, then after 10, 20 and 40, and then one an hour, until the
  guard lets one out. Once you have found the reason, start the hotspot again.
- `it is in a state that this program does not know`: the guard is newer than the program. Update
  the hotspot. Until then nothing is transmitted.
- `(freq)`: the frequency is not one that the guard allows. The hotspot sends on its ten channels
  only, so the guard is set up for others, or `radio.ppm` is wrong.
- `(clock)`: the guard's own clock is not as it should be. That is a fault of the board.
- `(helper)`: the board's second sign of life is missing. That is about the board and not about the
  hotspot. The hotspot transmits again once the guard says that it is there. If it stays so, look at
  what the board's own description says about it.
- `(budget)`: the transmitter was on too much lately, by the guard's count. Wait.
- `(time)`: one transmission was longer than the guard allows.
- `a reason that this program does not know`: the guard is newer than the program. Update the
  hotspot.
- `it expects a crystal of ...`: the guard is set up for another board than this program.
- `(switch)`: transmitting is switched off on the board, or the wire of its switch is open. The
  switch may be inside the case. The hotspot transmits again as soon as it is switched on.
- `(inhibit)`: something else on the board forbids transmitting. This is over by itself, too, once
  the guard says so.
- `(crystal)`: the guard does not see the clock that it expects. The hotspot measures the crystal
  again, which takes about 11 s, and then may transmit. Each time after that it also waits: 5
  minutes, then 10, 20 and 40, and then an hour.
- `(supply)`, `(reset)`: the radio has no supply, or not the right one, or it is held in reset. The
  hotspot starts the radio anew when it is back. If your system has to switch the supply on, has it
  done so? If it repeats, look at the power supply: `vcgencmd get_throttled` should say `0x0`.
- `(supply=cut)`: the radio was told to transmit although the guard forbade it, for 5 s. So the guard
  has cut the radio's supply, and the hotspot ends
  [with exit code 75](configuration.md#when-the-guard-cuts-the-supply). Switch the supply off and on,
  or the whole board, and start the hotspot again. Find out why before you transmit again. The
  hotspot ends a transmission as soon as the guard forbids it. So either its reports did not
  arrive, or the radio did not do what it was told, or another program used it: look at the lines
  before, at the log of `sx1255-watchdog`, at the serial port and at the 40 pins.
- `(spi)`, `(level)`: the guard did not follow what was written to the radio, or the transmit
  level is above the limit of this board. The hotspot writes it again at once, but not more often
  than every 5 minutes, and then with its usual checks. If it stays so, look at the 40 pins, and
  with `(level)` at `transmit.gain_db`. A single one right after the start of a transmission, with
  `all is well again` after it, is no fault: the guard sent it before it knew what the hotspot had
  just written. The hotspot checks the radio once more after that transmission, as after any such
  report.
- `(open)`: a connection on the board was open. After the first time the hotspot may transmit
  again. After the second since it started it does not until you start it again: look at the
  board first.
- `(stuck)`: the transmitter did not go off, so the guard has cut the radio's supply. The
  hotspot does not try again for as long as the guard says so. Switch the board off and on,
  and find out why before you transmit again.
- `it switched the transmitter off ... more times`, `... more lines are not in the log`: the
  guard changed its mind more than 20 times in a minute. Is it the right port?
- `all is well again` is the end of it.

What came from the reflector while it had to wait is not sent later.

### `TX: streaming with cf-ad9361-dds-core-lpc: Connection timed out`

The link to the Pluto was lost during a transmission, or less than half a minute
ago. The watchdog on the Pluto has switched the transmitter off. Receiving goes on as
soon as the link is back, and transmitting half a minute after the link was lost. If
it takes many minutes, the watchdog is an old one: run `device/install-watchdog.sh`.

### `TX: ... stays off: encrypted` or `stays off: not a plain voice stream`

The hotspot puts unencrypted voice on the air and nothing else.

### `TX: ... stays off: no callsign as its source`

What came from the reflector does not say who is talking, so it is not put on the air.

### `not transmitted: ...`

A packet from the reflector, such as a text message, did not go on the air, or it is not
certain that it did.

- `transmit.packets is off`: this is the default. See
  [Packets from the reflector](configuration.md#packets-from-the-reflector).
- `its type is not in transmit.packet_types`: by default only text messages and APRS go out.
- `no callsign as its source`: the packet does not say who sent it.
- `transmitting is refused`: the watchdog did not pass its check, see
  [above](#tx-transmitting-is-refused-until-the-transmit-watchdog-passes-a-check-), or the
  board's guard [forbids it](#guard--or-tx--has-to-wait-).
- `the transmitter rests`: it was on for 10 of the last 15 minutes.
- `too many are waiting`: four wait already. Somebody sends many, or the channel is busy.
- `it waited for 30 s`: the channel was not free for that long, or others were first.
- `perhaps not transmitted: the transmitter stopped`: something went wrong while it was
  being sent or right after it. Some of it or all of it may have gone out. Look for a line
  with `TX:` before this one. It is not sent again.

### `TX: end, ..., nothing arrives any more`

The reflector stopped sending in the middle of a transmission, or its packets get
lost on the way. The hotspot does not stay on the air for nothing.

### `TX: end, ..., cut off at 180 s`

The time limit. The transmitter then rests for 10 s.

### `TX: end, ..., cut off after 10 minutes on the air in 15`

The transmitter is on for at most 10 minutes in any 15, whoever sends. Then the log
says `TX: on the air for 10 of the last 15 minutes, so nothing is sent for up to 6
minutes`, and the status page shows `Transmitter resting`. Receiving and relaying go
on. `TX: rested, transmitting goes on` is the end of it.

On a busy reflector module this is normal. If nobody you know of was talking, find out
who keeps the module busy, or choose another one. The limit cannot be changed in the
configuration.

### `TX: stopped: the radio took too long to start`

The Pluto took longer than 0.9 s to start transmitting. That transmission is lost,
the next one is tried again.

### `TX: samples came too late, leaving gaps...`

The computer or the USB link did not keep up with the transmission. It went out with a gap,
and the transmitter was switched off as usual. This was seen in two of three one-minute
tests from a PC. Keep the computer awake and idle, or run the hotspot on the Pluto.

## The program ends by itself

### `hotspot: ..., so the program ends here`

A part of the hotspot that works with the radio has hung: a transmission did not
come to an end within 220 s, or the radio's thread sent no sign of life for 30 s.
Only a new start helps. On a Pluto the hotspot is started again after 10 s, or with
`--transmit` after 5 minutes, as it no longer knows how long it was on the air. On a PC,
start it again yourself. If it happens more than once, report it in an issue with
the log.

## On the Pluto

### `REMOTE HOST IDENTIFICATION HAS CHANGED`

The Pluto has a new SSH identity, as it makes one at every power-up unless it is
kept. Keep it: see [Before the first install](../device/README.md#before-the-first-install).
Then remove the old one on the computer, and connect again:

```sh
ssh-keygen -R 192.168.2.1
```

## The status page

### No page

- The start-up summary says `web page: off`: add a `[web]` section.
- `web: ...; trying again`: the port is in use, or the computer does not have
  that address.
- `401 Unauthorized` in the browser: the user name is `m17`, and the password is in
  `hotspot.toml`, below `[web]`. Reload the page to type them.
- The browser never asks for the password: computers that a company manages can forbid
  it for pages without encryption. In Edge, `edge://policy` then shows
  `BasicAuthOverHttpEnabled` as `false`. Use the
  [way through ssh](../device/README.md#web-page-on-the-pluto), which is encrypted and
  needs no password for the page.
- `421 Misdirected Request` in the browser: you used a name the page does not
  know. Add it to `hosts`.

### `The hotspot wants the password: reload this page.`

The user name is `m17`. After five wrong passwords, a computer gets only one try
a second, and the page says `Too many wrong passwords were tried. Waiting.`

### `No contact with the hotspot.`

The hotspot has stopped, or the network or ssh connection to it is gone.

### `The hotspot is not responding.`

The page still answers, but the rest of the hotspot has stood still for more than
2 s, and what is shown is from before that. The message goes away by itself when
it carries on. One cause is a log that is not being read, for example a paused
terminal or `| less`. If it stays, restart the hotspot, and report it in an issue
with the log.

### `The hotspot sent an answer this page does not understand.`

Or `... has a version this page does not know.`, or `... answered with error ...`. Reload
the page: after an update the browser may still run the old one. If it stays, report it in
an issue with the log.

## Configuration errors

The message names the line or the setting, for example:

```text
error: hotspot.toml: callsign: "" is not a callsign
error: hotspot.toml: line 3: radio.frequency_mhz must be a number, without quotes
```

`install-hotspot.sh` stops with `... needs uri = "local:" to run on a Pluto` if
the `uri` line does not start with exactly `uri = "local:"`.
