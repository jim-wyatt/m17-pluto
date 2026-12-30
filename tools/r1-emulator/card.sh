#!/bin/sh
# card.sh FOLDER OUT.img: a memory card with one FAT32 partition, for boot.sh.
set -eu
from=$(realpath "$1")
image=$(realpath -m "$2")
cd "${M17_SCRATCH:-$HOME/.cache/m17-scratch}/r1/qemu"
export LD_LIBRARY_PATH="$PWD/root/usr/lib/x86_64-linux-gnu"
rm -f "$image"
truncate -s 256M "$image"
echo '2048,,c,*' | /usr/sbin/sfdisk -q "$image"
root/usr/bin/mformat -i "$image@@1M" -F -T 522240 -h 255 -s 63 ::
root/usr/bin/mcopy -s -Q -i "$image@@1M" "$from"/* ::
root/usr/bin/mdir -i "$image@@1M" ::
