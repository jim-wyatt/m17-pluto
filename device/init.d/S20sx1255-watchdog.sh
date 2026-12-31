#!/bin/sh
# Runs sx1255-watchdog where there is no systemd but BusyBox's init: it switches the
# transmitter of an SX1255 off when nobody looks after it. Install it as
# /etc/init.d/S20sx1255-watchdog, without .sh. The number is smaller than the hotspot's, so
# that it starts before the hotspot and ends after it.
#
# usage: S20sx1255-watchdog start | stop | restart | status
#
# It does what sx1255-watchdog.service does, but for one thing: systemd also notices when the
# watchdog hangs.

name=sx1255-watchdog
pause=1

launch() { exec "$root/usr/bin/sx1255-watchdog"; }

# It waits by itself until Linux has found the chip.
before() { :; }

# Ahead of the hotspot, whose threads for the samples have 20.
started() {
    chrt -r -p 30 "$child" >/dev/null 2>&1 ||
        echo "$name: runs, but not ahead of other programs"
}

# The chip goes into reset, unless a hotspot has the reset pin.
after() { "$root/usr/bin/sx1255-watchdog" --reset; }

# shellcheck source=device/init.d/keep.sh
. "${M17_ROOT:-}/usr/lib/m17/keep.sh"
