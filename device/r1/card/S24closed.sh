#!/bin/sh
# iiod lets everybody who reaches it use the radio, also to transmit, and asks for no
# password. So it is stopped here, before the network is up. The hotspot does not need
# it. `iiod = 1` in settings.txt keeps it.

[ "$1" = start ] || exit 0
[ "$(fw_printenv -n iiod 2>/dev/null)" != 1 ] || exit 0
for _ in 1 2 3 4 5; do
    pid=$(pidof iiod) || exit 0
    # shellcheck disable=SC2086
    kill -9 $pid
    sleep 1
done
echo "iiod does not stop, so the network stays off"
rm -f /etc/init.d/S40network
