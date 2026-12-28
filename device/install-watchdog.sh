#!/bin/sh
# Runs on the PC: puts the transmit watchdog on a Pluto, so that it starts at
# power-up and again if it ends, and restarts the Pluto. Run it again to update.
#
# usage: install-watchdog.sh [USER@HOST]     SSH stands in for ssh
set -eu

host=${1:-root@192.168.2.1}

# The script goes in by a new name first, so that it is never half there. In
# autorun.sh, the line of an older install is replaced where it is. All other lines
# stay. A line that somebody wrote in another way stays too: two watchdogs do no
# harm.
# shellcheck disable=SC2016
${SSH:-ssh} "$host" '
    set -e
    cd /mnt/jffs2
    line="while :; do /mnt/jffs2/tx-watchdog.sh; sleep 1; done </dev/null >/dev/null 2>&1 &"
    cat >tx-watchdog.new
    [ "$(tail -n 1 tx-watchdog.new)" = done ] # all of it has arrived
    chmod +x tx-watchdog.new
    mv tx-watchdog.new tx-watchdog.sh
    touch autorun.sh
    if ! grep -qxF "$line" autorun.sh; then
        cp -p autorun.sh autorun.new
        old="/mnt/jffs2/tx-watchdog.sh </dev/null >/dev/null 2>&1 &"
        found=
        while IFS= read -r l || [ -n "$l" ]; do
            [ "$l" != "$old" ] || { l=$line found=1; }
            printf "%s\n" "$l"
        done <autorun.sh >autorun.new
        [ -n "$found" ] || echo "$line" >>autorun.new
        mv autorun.new autorun.sh
    fi
    sync
    echo "installed, restarting the Pluto"
    reboot
' <"$(dirname "$0")/tx-watchdog.sh"
