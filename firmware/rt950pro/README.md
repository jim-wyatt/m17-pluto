# M17 firmware for the Radtel RT-950 Pro

The test radio runs Wojciech Kaczmarski's (SP5WWP) OpenRTX fork, branch
`rt950pro-next`, pinned here as the `OpenRTX` submodule. OpenRTX's main branch
does not support this radio. The hotspot does not need any of this to build.

## Build

```bash
./build.sh
```

This needs x86_64 Linux with `git`, `curl`, `cmake`, `tar` and `xz`. It downloads
the compiler, Zephyr and Python packages into this folder (about 2 GB) and writes
`build/openrtx_rt950pro.BTF`. It never touches a radio.

## Flash

Nobody on this project has flashed this yet. Read
[the fork's instructions](https://github.com/sp5wwp/OpenRTX/blob/rt950pro-next/platform/targets/rt950pro/README.md)
first. They warn that flashing may brick the radio.

1. Download Radtel's stock firmware and update tool first. They are the way back.
2. Fit a dummy load.
3. With the radio off, hold both side keys and switch it on.
4. Connect the programming cable and run, with your own serial port:

```bash
.tools/venv/bin/python OpenRTX/scripts/rt950_flash.py upload /dev/ttyUSB0 build/openrtx_rt950pro.BTF --ptt
```

## Test signal

`tx-signal/generate.sh OUTPUT.s16` runs the firmware's transmit code on a PC and
writes the FM deviation the radio should produce. The hotspot's receiver tests
use its output, `crates/m17-radio/tests/data/rt950pro_48k.s16`.

## Check the hotspot's transmitter

`rx-check/check.py` has the firmware's M17 receiver decode, on a PC, what the hotspot
sends. The hotspot writes its signal to a file, so no radio is involved. It needs
`g++`, takes a minute, and says `FAIL` where something is wrong. With `--limits` it
also spoils the signal, to show where the receiver stops. `--openrtx DIR` uses the
firmware's source from another folder.

The receiver is the firmware's. Only the FM demodulator before it is ours, because
the radio does part of that job in a chip. It is in `rx-check/openrtx.cpp`.

As of 28 December 2026 everything it decodes is as sent: callsigns, frame numbers,
voice and end markers. It rejects 6 of the 661 voice frames although they are
undamaged, and the same 6 when its own encoder makes them. The cause is its filter
against a carrier error: with that ten times slower, it gets every bit of every frame.
Since 29 December 2026 the check also has five packets of 8 to 823 bytes, and the
receiver gets every byte of them.

`crates/hotspot/tests/transmit_signal.rs` compares the transmitter with one over of
that signal. After a change that is meant to alter the signal, run
`rx-check/check.py --update`.

## Update the firmware

```bash
git -C OpenRTX fetch origin rt950pro-next
git -C OpenRTX checkout FETCH_HEAD
git add OpenRTX
./build.sh
```

`build.sh` checks out the commit recorded in the index, hence the `git add`. Then run
`rx-check/check.py`: it uses the new receiver.
