# M17 hotspot in Rust

An M17 (amateur digital voice) hotspot for the ADALM-Pluto, and later the
PlutoSky R1. It is under development: it receives, and its transmitter has not
been tested on the air yet.

## Build

On Ubuntu:

```bash
sudo apt install build-essential pkg-config cmake clang libclang-dev
curl -LO https://github.com/analogdevicesinc/libiio/releases/download/v1.0.0/libiio-1.0.0.g9a92966-Linux-Ubuntu-26.04.deb
sudo apt install ./libiio-1.0.0.g9a92966-Linux-Ubuntu-26.04.deb
curl --proto '=https' -sSf https://sh.rustup.rs | sh    # if you do not have Rust
git clone --recurse-submodules REPOSITORY_URL m17-pluto
cd m17-pluto
cargo test
```

If you cloned without `--recurse-submodules`, run `git submodule update --init`.
The libiio package replaces Ubuntu's older `libiio-dev`, which does not work here.

Before you commit, switch on the checks: formatting, Clippy, the tests and the
ARM build. They take about 20 seconds.

```bash
git config core.hooksPath .githooks
```

[VERSIONS.md](VERSIONS.md) lists the version of every component, and how to check
for newer ones.

## Receive

With a Pluto at 192.168.2.1:

```bash
cargo run --release -p m17-radio --example listen
```

## Hotspot

The `hotspot` program receives, and can pass what it hears to a reflector.
Reflector traffic is logged, and can be turned into an M17 signal in a file.

```bash
cp hotspot.example.toml hotspot.toml    # then set your callsign
cargo run --release -p hotspot -- hotspot.toml
```

Without a `[reflector]` section it only listens to the radio. With one, it relays
only the callsigns in `relay_from`, which is your own if you leave it out. They
match with any suffix or country prefix. The link itself carries your callsign
with an `H` in the ninth place, as other hotspots do; `suffix` changes that. To use
a recording in place of the radio, add `--iq FILE cs16 RATE 0`.

To see what the hotspot would transmit, set `enabled = true` under `[transmit]`
and add `--transmit --tx-iq FILE`. That writes 16-bit IQ at 384 kS/s. It sends
under your callsign and names the original talker in the extended callsign data.
A transmission addressed to `ECHO` is recorded and sent back.

Without `--tx-iq` it transmits with the Pluto. You need an amateur radio licence,
a filter for the band between the Pluto and an antenna, and the
[transmit watchdog](device/README.md) on the Pluto. Only the hotspot channels of
the local band plan are allowed, listed as `CHANNELS_HZ` in
`crates/m17-radio/src/pluto.rs`. The power is limited to about -11 dBm, so that a cable
from the transmitter to the receiver does no harm. Other programs can use more
and damage the receiver, so put 30 dB of attenuation in the cable for them.

## Build for the boards

One program runs on both the Pluto and the PlutoSky R1. It contains its own
libiio, because their firmware has an older one, and is linked for the old C
library in the R1's firmware. On a board, set `uri = "local:"`.

```bash
sudo apt install pipx
pipx install --include-deps cargo-zigbuild
export CARGO_ZIGBUILD_ZIG_PATH=~/.local/bin/python-zig
rustup target add armv7-unknown-linux-gnueabihf
cargo zigbuild --release -p hotspot --target armv7-unknown-linux-gnueabihf.2.25
```

The result is `target/armv7-unknown-linux-gnueabihf/release/hotspot`.

### Internet for a Pluto

A Pluto has no network but its USB cable. `m17-tunnel` lets a hotspot on it reach
one reflector through the computer it is plugged into, inside an ssh connection.
It carries nothing else, and works only while that computer is awake.

```bash
cargo build --release -p m17-net
cargo zigbuild --release -p hotspot -p m17-net --target armv7-unknown-linux-gnueabihf.2.25
for f in hotspot m17-tunnel; do
  ssh root@192.168.2.1 "cat > /tmp/$f && chmod +x /tmp/$f" \
    < target/armv7-unknown-linux-gnueabihf/release/$f
done
target/release/m17-tunnel REFLECTOR -- ssh root@192.168.2.1 /tmp/m17-tunnel --board
```

In the hotspot's configuration on the Pluto, set `uri = "local:"` and the
reflector's `host = "127.0.0.1"`. The Pluto forgets `/tmp` when it restarts.

## Reflectors

`m17-net` links to a reflector. Its tests run against a simulated one. To try it
by hand, run [mrefd](https://github.com/n7tae/mrefd) on your own computer and use
your callsign:

```bash
cargo run -p m17-net --example link -- 127.0.0.1 A CALLSIGN --send PARROT 50
```

## Firmware for the test radio

[firmware/rt950pro](firmware/rt950pro) builds M17 firmware for the Radtel
RT-950 Pro. Its sources are a separate, optional submodule that an ordinary clone
skips.

## Licence

GPL-3.0-or-later.
