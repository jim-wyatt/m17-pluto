# M17 hotspot in Rust

An M17 (amateur digital voice) hotspot for the ADALM-Pluto, and later the
PlutoSky R1. It is under development: it receives, and does not transmit yet.

## Build

On Ubuntu:

```bash
sudo apt install build-essential pkg-config clang libclang-dev libiio-dev
curl --proto '=https' -sSf https://sh.rustup.rs | sh    # if you do not have Rust
git clone --recurse-submodules REPOSITORY_URL m17-pluto
cd m17-pluto
cargo test
```

If you cloned without `--recurse-submodules`, run `git submodule update --init`.

## Receive

With a Pluto at 192.168.2.1:

```bash
cargo run --release -p m17-radio --example listen
```

## Hotspot

The `hotspot` program receives, and can pass what it hears to a reflector. It has
no transmit code yet, so reflector traffic is only logged.

```bash
cp hotspot.example.toml hotspot.toml    # then set your callsign
cargo run --release -p hotspot -- hotspot.toml
```

Without a `[reflector]` section it only listens to the radio. With one, it relays
only the callsigns in `relay_from`, which is your own if you leave it out. To use
a recording in place of the radio, add `--iq FILE cs16 RATE`.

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
