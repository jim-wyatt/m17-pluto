#!/bin/sh
# boot.sh HOTSPOT WATCHDOG: runs the aarch64 programs hotspot and sx1255-watchdog on an emulated Raspberry Pi 3, with Raspberry
# Pi's own Linux and the SX1255 board's overlay. There is no SX1255, so "no SX1255 answers"
# is right. The emulator hangs if arecord records or aplay plays, as nothing drives the
# clock.
#
# $M17_SCRATCH/rpi holds, made by hand so far:
#   Image    the kernel of the package linux-image-...-rpi-v8, unpacked
#   pi.dtb   its bcm2710-rpi-3-b.dtb with the board's sx1255-hat.dts put on by fdtoverlay
#   ird/     bin/busybox (static), bin/arecord (Debian's aplay) with its libraries,
#            /etc/h.toml with uri = "sx1255:", and in mods/ the modules spi_bcm2835, spidev,
#            snd_soc_bcm2835_i2s, snd_soc_spdif_rx, snd_soc_spdif_tx, snd_soc_simple_card
#            and what they need, with their names in mods/order in the order to load them
# QEMU is in qemu/, with the libraries of the R1's emulator.
set -eu
here=$(realpath "$(dirname "$0")")
hotspot=$(realpath "$1")
watchdog=$(realpath "$2")
scratch=${M17_SCRATCH:-$HOME/.cache/m17-scratch}
cd "$scratch/rpi"
cp "$hotspot" ird/bin/hotspot
cp "$watchdog" ird/bin/sx1255-watchdog
# One program under two names.
ln -sf arecord ird/bin/aplay
cp "$here/init" ird/init
chmod +x ird/init
(cd ird && find . | cpio -o -H newc --quiet | gzip -1) >ird.gz
export LD_LIBRARY_PATH="$scratch/r1/qemu/root/usr/lib/x86_64-linux-gnu"
timeout -k 2 60 qemu/usr/bin/qemu-system-aarch64 -M raspi3b \
    -L "$scratch/r1/qemu/root/usr/share/qemu" -kernel Image -dtb pi.dtb -initrd ird.gz \
    -append "console=ttyS0,115200 console=ttyAMA1,115200 console=ttyAMA0,115200 rdinit=/init loglevel=3" \
    -display none -monitor none -serial file:console -serial null -no-reboot -nic none || true
cat console
