#!/bin/sh
# boot.sh INITRD CARD.img SECONDS CONSOLE: the R1's own kernel and programs on an emulated
# Zynq, without its radio. $M17_SCRATCH/r1/qemu holds zImage and test.dtb from the maker's
# firmware, and QEMU's packages unpacked in root/.
cd "${M17_SCRATCH:-$HOME/.cache/m17-scratch}/r1/qemu" || exit
export LD_LIBRARY_PATH="$PWD/root/usr/lib/x86_64-linux-gnu"
forward=hostfwd=tcp:127.0.0.1:2222-:22,hostfwd=tcp:127.0.0.1:2431-:30431
forward=$forward,hostfwd=tcp:127.0.0.1:2480-:80,hostfwd=tcp:127.0.0.1:2817-:8017
timeout "$3" root/usr/bin/qemu-system-arm -M xilinx-zynq-a9 -m 1024 -L root/usr/share/qemu \
    -kernel zImage -dtb test.dtb -initrd "$1" \
    -append "console=ttyPS0,115200 maxcpus=1 rootfstype=ramfs root=/dev/ram0 rw clk_ignore_unused" \
    -drive "file=$2,if=sd,format=raw" -serial null -serial "${SER:-file:$4}" \
    -display none -monitor none -nic "user,$forward"
