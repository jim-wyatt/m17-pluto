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

## Firmware for the test radio

[firmware/rt950pro](firmware/rt950pro) builds M17 firmware for the Radtel
RT-950 Pro. Its sources are a separate, optional submodule that an ordinary clone
skips.

## Licence

GPL-3.0-or-later.
