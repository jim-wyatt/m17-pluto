# Bench checks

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

## Without a licence

This feeds the converter with the transmitter off, and shows whether samples arrive
without gaps. Nothing goes on the air:

```bash
cargo run --release -p m17-radio --example dry_run
```
