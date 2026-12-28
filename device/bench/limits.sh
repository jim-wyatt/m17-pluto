#!/bin/sh
# Runs on the PC and TRANSMITS with a Pluto, for about four minutes in all, to
# see that its transmitter always stops. Read README.md beside this first.
#
# usage: limits.sh cable|dummy-load CALLSIGN [USER@HOST]
#
# The first argument is what is on the transmit port. SSH stands in for ssh.
set -eu

usage='usage: limits.sh cable|dummy-load CALLSIGN [USER@HOST]'
port=${1:-} callsign=${2:-} host=${3:-root@192.168.2.1}
case $port in
cable | dummy-load) ;;
*)
    echo "This transmits. Say what is on the transmit port. $usage" >&2
    exit 2
    ;;
esac
case $callsign in
'' | *[!A-Z0-9]* | N0CALL | YOURCALL)
    echo "This transmits, under your callsign. $usage" >&2
    exit 2
    ;;
esac

cd "$(dirname "$0")/../.."
target=${CARGO_TARGET_DIR:-target}
here=$target/release board=$target/armv7-unknown-linux-gnueabihf/release
for program in "$here/m17-tunnel" "$here/examples/link" "$here/examples/reflector" \
    "$board/hotspot"; do
    [ -x "$program" ] || { echo "$program is missing, see device/bench/README.md" >&2; exit 1; }
done
reflector=127.0.0.1:17555
work=$(mktemp -d)
# One connection for everything, so that it asks for the password once.
ssh="${SSH:-ssh -o ConnectTimeout=8 -o ServerAliveInterval=5 -o ControlMaster=auto \
    -o ControlPath=$work/ssh -o ControlPersist=60}"
on_board() { $ssh "$host" "$1"; }

# From here on, everything here is for the board. It finds the radio, as phy.
# shellcheck disable=SC2016
phy='for n in /sys/bus/iio/devices/*/name; do
        grep -q ad9361-phy "$n" && phy=${n%/name}
    done
    lo=$phy/out_altvoltage1_TX_LO_powerdown'
# Ends the hotspot, and then switches off whatever it says. The installed one
# starts again, to receive only. Two of these can run at once: only the one that
# removes the file starts it.
# shellcheck disable=SC2016
off="$phy"'
    read -r pid </tmp/bench/pid && kill "$pid" 2>/dev/null
    for _ in 1 2 3 4 5 6; do kill -0 "$pid" 2>/dev/null && sleep 0.5; done
    kill -9 "$pid" 2>/dev/null
    echo 1 >"$lo"
    for gain in "$phy"/out_voltage[01]_hardwaregain; do
        [ -e "$gain" ] && echo -89.75 >"$gain"
    done
    rm /tmp/bench/installed 2>/dev/null && sh /mnt/jffs2/hotspot.sh start
    rm -rf /tmp/bench
    read -r down <"$lo" && [ "$down" = 1 ]'

pids=
background() { pids="$pids $!"; }
# Unlike a program in the foreground, these end at once with this script.
pause() {
    sleep "$1" 3>&- &
    background
    wait $!
    pids=${pids% *}
}
cleanup() {
    status=$?
    trap - EXIT
    trap '' INT TERM HUP
    exec 3>&-
    if on_board "$off"; then
        echo "the transmitter is off"
    else
        echo "CANNOT TELL WHETHER THE TRANSMITTER IS OFF. Unplug the Pluto." >&2
        status=1
    fi
    # shellcheck disable=SC2086
    kill $pids 2>/dev/null || true
    [ -n "${SSH:-}" ] || $ssh -O exit "$host" 2>/dev/null || true
    rm -rf "$work"
    exit "$status"
}

on_board 'mkdir /tmp/bench' || { echo "is another one of these running?" >&2; exit 1; }
trap cleanup EXIT
trap 'exit 1' INT TERM HUP
on_board 'sh /mnt/jffs2/hotspot.sh status >/dev/null 2>&1 && touch /tmp/bench/installed
    [ ! -e /mnt/jffs2/hotspot.sh ] || sh /mnt/jffs2/hotspot.sh stop'
tar -C "$board" -cf - hotspot | on_board 'tar -C /tmp/bench -xf - &&
    ln -s hotspot /tmp/bench/m17-tunnel'
on_board 'cat >/tmp/bench/hotspot.toml' <<END
callsign = "$callsign"
[radio]
uri = "local:"
[transmit]
enabled = true
gain_db = -40.0
[reflector]
host = "127.0.0.1"
module = "A"
END
"$here/examples/reflector" "$reflector" A >"$work/reflector.log" &
background
# shellcheck disable=SC2086
"$here/m17-tunnel" "$reflector" -- $ssh "$host" '/tmp/bench/m17-tunnel --board' >"$work/tunnel.log" &
background

# When the oscillator goes on and off, by the clock of the board.
# shellcheck disable=SC2016
on_board "$phy"'
    was=1
    while sleep 0.05 && [ -d /tmp/bench ]; do
        read -r down <"$lo"
        case $down in
        "$was") ;;
        0 | 1) read -r now _ </proc/uptime; echo "$now off=$down"; was=$down ;;
        esac
    done >>/tmp/bench/times 2>/dev/null' &
background

# The hotspot runs for as long as the third file here is open. That ends with
# this script, however it ends, if nothing that goes on running has it too.
mkfifo "$work/hold"
# shellcheck disable=SC2016
on_board '/tmp/bench/hotspot /tmp/bench/hotspot.toml --transmit >/tmp/bench/log 2>&1 </dev/null &
    pid=$!; echo $pid >/tmp/bench/pid; cat >/dev/null; '"$off" <"$work/hold" >/dev/null 2>&1 &
exec 3>"$work/hold"

mark() { on_board "read -r now _ </proc/uptime; $2 echo \$now $1 >>/tmp/bench/times"; }

tries=0
until on_board 'grep -q "linked to" /tmp/bench/log'; do
    tries=$((tries + 1))
    [ $tries -lt 20 ] || { on_board 'cat /tmp/bench/log'; echo "no link" >&2; exit 1; }
    pause 1
done
send() {
    "$here/examples/link" "$reflector" A "$callsign" --send @ALL "$1" \
        --seconds $(($1 / 25 + 3)) >/dev/null 3>&- &
    background
    sender=$!
}

echo "transmitting into: $port"
"$here/examples/link" "$reflector" A N0CALL --listen-only --seconds 35 >"$work/heard" 3>&- &
background
listener=$!
pause 2
mark overs ''
for frames in 75 25 100 10 50; do
    send $frames
    wait $sender
done
wait $listener

mark vanished ''
send 500
pause 6
mark gone ''
kill -9 $sender
pause 6

mark limit ''
send 4900
wait $sender
# The hotspot rests for 10 s after a transmission that it cut off.
pause 12

mark killed ''
send 500
pause 7
# shellcheck disable=SC2016
mark gone 'kill -9 $(cat /tmp/bench/pid);'
pause 4

on_board 'cat /tmp/bench/log'
on_board 'cat /tmp/bench/times' >"$work/times"
# Transmissions in each part, the longest, and how long the last one stayed on
# after its cause had gone.
awk -v heard="$(grep -c ' -> ' "$work/heard")" '
    function check(ok, text) { print (ok ? "ok      " : "FAILED  ") text; bad += !ok }
    $2 == "off=0" { on = $1; n[part]++; next }
    $2 == "off=1" {
        if ($1 - on > longest[part]) longest[part] = $1 - on
        if (gone[part]) after[part] = $1 - gone[part]
        on = 0
        next
    }
    $2 == "gone" { gone[part] = on ? $1 : 0; next }
    { part = $2 }
    END {
        check(n["overs"] == 5, n["overs"] + 0 " of 5 transmissions went out")
        check(heard == 260, heard " frames on the reflector, 260 sent; more are our own, received")
        check(after["vanished"] > 0 && after["vanished"] < 3,
            "sender vanished: off after " after["vanished"] " s, at most 3")
        check(after["killed"] > 0 && after["killed"] < 3,
            "hotspot killed: off after " after["killed"] " s, at most 3")
        cut = longest["limit"]
        # The signal ends at 180 s. The oscillator stays on for up to 2 s more, until
        # the watchdog has shown that it works.
        check(cut > 179 && cut < 183, "196 s transmission: off after " cut " s, at most 183")
        exit bad > 0
    }' "$work/times"
