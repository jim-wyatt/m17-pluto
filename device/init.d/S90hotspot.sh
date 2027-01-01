#!/bin/sh
# Runs the hotspot with an SX1255 where there is no systemd but BusyBox's init. Install it as
# /etc/init.d/S90hotspot, without .sh. The settings are in /etc/m17/hotspot.toml.
#
# usage: S90hotspot start | stop | restart | status

name=hotspot

# This only receives. To transmit, it takes both: `enabled = true` under [transmit] in the
# settings, and --transmit here: options=--transmit. From then on it transmits after every start
# of the computer, so have a dummy load on the board first. S20sx1255-watchdog has to run, too.
options=

# The hotspot is on the air for at most 10 minutes in any 15, but starts to count anew when it is
# started. So if it may have transmitted and has ended by itself, it stays off for 5 minutes. Then
# any 15 minutes with more than one run in them have at least one whole pause in them, too, and so
# at most 10 on the air.
long=300
unknown=", as it does not know how long it was on the air"
pause=$long why=$unknown

# If the board's guard can cut the radio's supply, the hotspot ends with exit code 75 when that has
# happened, and the supply has to be switched off and on. Nothing here does that. The place for it is
# in `launch`, before `exec`: then it happens before every start, whatever the reason was.
# Keep the pause all the same. Otherwise a board that transmits against its guard gets its supply back
# again and again, and nobody is there to see it. Better still, give up after a few tries in a row,
# such as three, until a person has looked at the board.
# shellcheck disable=SC2086
launch() { exec "$root/usr/bin/hotspot" "$root/etc/m17/hotspot.toml" $options; }

# What the hotspot makes of its settings.
# shellcheck disable=SC2086
check() { "$root/usr/bin/hotspot" "$root/etc/m17/hotspot.toml" $options --check 2>&1; }

before() {
    if ! problem=$(check); then
        echo "$name: not started: $problem"
        return 1
    fi
    # Linux may find the chip and the sound card a little later.
    for _ in 1 2 3 4 5 6 7 8 9 10 11 12 13 14 15 16 17 18 19 20 21 22 23 24 25 26 27 28 29 30; do
        missing=
        for file in /dev/spidev0.0 /proc/asound/SX1255; do
            [ -e "$root$file" ] || missing=$file
        done
        [ -n "$missing" ] && [ -z "$over" ] || return 0
        nap 1
    done
    # The hotspot itself tries every 5 s.
    echo "$name: there is no $missing yet, starting all the same"
}

# The pause after this run, by the settings that it has just read. Only settings that allow no
# transmitting at all make it short, wherever somebody wrote --transmit in this file.
started() {
    case $(check) in
    *"transmitter: off, it needs enabled = true"*) pause=10 why= ;;
    *) pause=$long why=$unknown ;;
    esac
}
after() { :; }

# shellcheck source=device/init.d/keep.sh
. "${M17_ROOT:-}/usr/lib/m17/keep.sh"
