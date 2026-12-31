# Bench checks

`sdrangel.py` exchanges files with SDRangel and uses no radio: see
[bench tests](../../docs/bench-tests.md#sdrangel). The rest of this page is about the
two scripts that transmit, and [a program that does](#a-bit-error-rate-test).

**`limits.sh` transmits with a Pluto,** for about four minutes in all, under the
callsign you give it. You need an amateur radio licence that covers that. The tests
of `cargo test` use a pretended radio. This checks the same on a real one, by the
Pluto's own clock:

| Check | Shows |
|---|---|
| Five transmissions, with the receiver on | Each goes out and ends, and none is heard and sent back to the reflector |
| The sender vanishes | The transmitter goes off within 3 s |
| A transmission of 196 s | It is cut off at 180 s |
| The hotspot is killed with `kill -9` | The [watchdog](../README.md#transmit-watchdog) switches off within 3 s |

## What has to be on the transmit port

One of these, and nothing else. Never an antenna.

- `cable`: a cable from the Pluto's transmit port to its own receive port. The
  script transmits at -40 dB, about -31 dBm, which the receiver takes without an
  attenuator. Another program may not be so careful, so 30 dB in the cable is
  better.
- `dummy-load`: a 50 ohm load for 440 MHz. With that, the receiver hardly hears
  the transmitter, so the first check shows less.

## Run it

The Pluto needs the [transmit watchdog](../README.md#transmit-watchdog), and
`m17-tunnel` must not be running. Build the programs for the PC and for the board,
then say what is on the port and who transmits:

```bash
cargo build --release -p hotspot -p m17-net --bins --examples
ci/check.sh cross armv7-unknown-linux-gnueabihf.2.25
device/bench/limits.sh cable YOURCALL
```

The times are those of the transmit oscillator. After each transmission it stays on
for up to 2 s, without a signal, until the watchdog has switched it off.

It takes about five minutes, asks for the Pluto's password once, and ends with a
line for each check. It runs from the Pluto's memory, with a simulated reflector on
the PC, on 441.150 MHz. Nothing goes to the internet.

It switches the transmitter off however it ends, also when you press Ctrl-C, and
says so. If it says that it cannot tell, unplug the Pluto. An installed hotspot is
stopped meanwhile and started again afterwards, but only to receive: for one that
transmits, restart the Pluto.

## The USB cable is pulled

**`pull.sh` transmits too,** three times for up to 30 s, under your callsign and
with the same things on the transmit port. The hotspot runs on the PC here, so
pulling the USB cable cuts it off from a Pluto that is transmitting. The Pluto has
to notice by itself.

```bash
device/bench/pull.sh dummy-load YOURCALL hand
```

It says when to pull the cable and when to plug it in again. **The Pluto needs its
power from its other USB socket meanwhile.** Without that, pulling the cable
switches it off, which proves nothing. It takes about three minutes. With `software` in place of `hand` nobody
has to be there, and the power can stay as it is: the Pluto switches its own USB
port off for 8 s.

It passes if the transmitter is off within 3 s of the last samples, three times of
three. The Pluto measures that itself, because nobody can ask it meanwhile.

## A bit error rate test

**`bert_tx` transmits too,** for as long as you say, up to 179 s. It sends M17's bit error
rate test, for a receiver that counts wrong bits. The test has no callsign in it, so only a
dummy load may be on the transmit port, not even the cable. Afterwards it waits, to keep to
10 minutes on the air in any 15. It has been sent into a dummy load with one Pluto, but no
receiver has counted it. How to run it, and how to write a file with it instead, is in
[bench tests](../../docs/bench-tests.md#send-one-into-a-load).

## Without a licence

This feeds the converter with the transmitter off, and shows whether samples arrive
without gaps. Nothing goes on the air:

```bash
cargo run --release -p m17-radio --example dry_run
```
