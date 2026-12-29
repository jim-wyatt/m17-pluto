#!/bin/sh
# Before everything else that matters: look after the transmitter, which is on after a
# start, and put the memory card where a Pluto has its flash. This board's own flash is
# never mounted.

[ "$1" = start ] || exit 0

while :; do /usr/sbin/tx-watchdog.sh; sleep 1; done </dev/null >/dev/null 2>&1 &

# The card can take a moment to be found.
for _ in 1 2 3 4 5 6 7 8 9 10; do
    [ ! -b /dev/mmcblk0p1 ] || break
    sleep 1
done
# FAT has no owners or modes. Only root gets in, and chmod is not an error.
if mount -t vfat -o noatime,umask=077,quiet /dev/mmcblk0p1 /mnt/jffs2; then
    echo "Memory card: OK"
else
    echo "Memory card: FAIL"
fi
