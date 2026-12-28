#!/bin/sh
# Runs on the PC and TRANSMITS with a Pluto, three times for some seconds, to see
# that its transmitter stops when the USB data cable is pulled out meanwhile. Read
# README.md beside this first: the Pluto needs its power from the other socket.
#
# usage: pull.sh cable|dummy-load CALLSIGN hand|software [USER@HOST]
#
# The first argument is what is on the transmit port. The third is who pulls: you,
# when you are told to, or the Pluto itself, which switches its USB port off for 8 s.
# SSH stands in for ssh.
set -eu

usage='usage: pull.sh cable|dummy-load CALLSIGN hand|software [USER@HOST]'
port=${1:-} callsign=${2:-} who=${3:-} host=${4:-root@192.168.2.1}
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
case $who in
hand | software) ;;
*)
    echo "$usage" >&2
    exit 2
    ;;
esac

cd "$(dirname "$0")/../.."
here=${CARGO_TARGET_DIR:-target}/release
for program in "$here/hotspot" "$here/examples/link" "$here/examples/reflector"; do
    [ -x "$program" ] || { echo "$program is missing, see device/bench/README.md" >&2; exit 1; }
done
reflector=127.0.0.1:17555
work=$(mktemp -d)
log=$work/log
ssh=${SSH:-ssh -o ConnectTimeout=8}
on_board() { $ssh "$host" "$1"; }

# From here on, everything here is for the board. It finds the radio, as phy.
# shellcheck disable=SC2016
phy='for n in /sys/bus/iio/devices/*/name; do
        grep -q ad9361-phy "$n" && phy=${n%/name}
    done
    lo=$phy/out_altvoltage1_TX_LO_powerdown'
# It cannot be told anything while the cable is out, so it writes down by itself, in
# hundredths of a second: when a signal starts, when the USB port loses the PC, and
# when the oscillator goes off, with the time of the last samples before.
# shellcheck disable=SC2016
watch="$phy"'
    who=$1 on= gone= last= moved=0
    pull() {
        read -r name <"$gadget"
        echo "" >"$gadget"
        sleep 8
        echo "$name" >"$gadget"
        # The only other way back is to restart.
        for _ in 1 2 3 4 5 6; do
            sleep 5
            grep -q configured /sys/class/udc/*/state && return
        done
        reboot
    }
    gadget=$(echo /sys/kernel/config/usb_gadget/*/UDC)
    while [ -d /tmp/bench ]; do
        read -r now _ </proc/uptime
        now=${now%.*}${now#*.}
        read -r down <"$lo"
        read -r gain _ <"$phy/out_voltage0_hardwaregain"
        read -r usb <"$(echo /sys/class/udc/*/state)"
        while read -r line; do
            case $line in *7c420000.dma*) count=$line ;; esac
        done </proc/interrupts
        [ "$count" = "$last" ] || last=$count moved=$now
        if [ -z "$on" ]; then
            case $down$gain in 0-89.75*) ;; 0*) on=$now; echo "on $now" ;; esac
        elif [ "$down" = 1 ]; then
            echo "off $now $moved"
            on= gone=
        elif [ -z "$gone" ] && [ "$usb" != configured ]; then
            echo "usb $now"
            gone=1
        elif [ "$who" = software ] && [ $((now - on)) -gt 500 ]; then
            who=done gone=1
            echo "usb $now"
            pull >/dev/null 2>&1 &
        fi
        [ -n "$on" ] || [ "$who" != done ] || who=software
        sleep 0.05
    done >>/tmp/bench/times'
# shellcheck disable=SC2016
off="$phy"'
    echo 1 >"$lo"
    for gain in "$phy"/out_voltage[01]_hardwaregain; do
        [ -e "$gain" ] && echo -89.75 >"$gain"
    done
    rm /tmp/bench/installed 2>/dev/null && sh /mnt/jffs2/hotspot.sh start
    rm -rf /tmp/bench
    read -r down <"$lo" && [ "$down" = 1 ]'

pids=
cleanup() {
    status=$?
    trap - EXIT
    trap '' INT TERM HUP
    # The hotspot switches off when it ends, if it can still reach the board.
    # shellcheck disable=SC2086
    kill $pids 2>/dev/null || true
    sleep 1
    if on_board "$off"; then
        echo "the transmitter is off"
    else
        echo "CANNOT TELL WHETHER THE TRANSMITTER IS OFF. Unplug the Pluto." >&2
        status=1
    fi
    rm -rf "$work"
    exit "$status"
}

on_board 'mkdir /tmp/bench' || { echo "is another one of these running?" >&2; exit 1; }
trap cleanup EXIT
trap 'exit 1' INT TERM HUP
on_board 'sh /mnt/jffs2/hotspot.sh status >/dev/null 2>&1 && touch /tmp/bench/installed
    [ ! -e /mnt/jffs2/hotspot.sh ] || sh /mnt/jffs2/hotspot.sh stop'
echo "$watch" | on_board 'cat >/tmp/bench/watch.sh'
on_board "setsid sh /tmp/bench/watch.sh $who </dev/null >/dev/null 2>&1 &"
cat >"$work/hotspot.toml" <<END
callsign = "$callsign"
[radio]
uri = "ip:${host#*@}"
[transmit]
enabled = true
gain_db = -40.0
[reflector]
host = "127.0.0.1"
port = 17555
module = "A"
END
"$here/examples/reflector" "$reflector" A >"$work/reflector.log" &
pids=$!
"$here/hotspot" "$work/hotspot.toml" --transmit >"$log" 2>&1 </dev/null &
pids="$pids $!"

# Waits until this has been in the hotspot's log so often.
seen() {
    tries=0
    until [ "$(grep -c "$2" "$log")" -ge "$1" ]; do
        tries=$((tries + 1))
        [ $tries -lt "$3" ] || { tail -n 5 "$log"; echo "no '$2'" >&2; exit 1; }
        sleep 1
    done
}
# Waits until the hotspot has found the Pluto again by itself, and may transmit. It
# says what went wrong after it has checked the watchdog, or that it is refused.
ready_again() {
    tries=0
    until [ "$(grep -c "listening on" "$log")" -gt "$1" ] &&
        ! grep '^TX: ' "$log" | tail -n 1 | grep -q 'from the reflector\|end,\|stopped:\|refused'; do
        tries=$((tries + 1))
        [ $tries -lt 120 ] || { tail -n 5 "$log"; echo "it does not recover" >&2; exit 1; }
        sleep 1
    done
}
reached() { ping -c 1 -W 1 "${host#*@}" >/dev/null 2>&1; }

echo "transmitting into: $port"
seen 1 "radio: ready" 20
seen 1 "linked to" 20
for round in 1 2 3; do
    echo "transmission $round of 3"
    "$here/examples/link" "$reflector" A "$callsign" --send @ALL 750 --seconds 33 >/dev/null &
    pids="$pids $!"
    sender=$!
    seen $round "from the reflector" 20
    [ "$who" = software ] || { sleep 5; echo "    PULL THE DATA CABLE OUT NOW"; }
    tries=0
    while reached; do
        tries=$((tries + 1))
        [ $tries -lt 300 ] || { tail -n 5 "$log"; echo "still connected after a minute" >&2; exit 1; }
        sleep 0.2
    done
    [ "$who" = software ] || { sleep 5; echo "    and plug it in again"; }
    until reached; do sleep 1; done
    ready_again $round
    # One at a time, and the Pluto needs half a minute to give up the lost connections.
    wait $sender || true
    sleep 15
done

times=$(on_board 'cat /tmp/bench/times') || {
    echo "The Pluto has restarted. Does it get its power from the other socket?" >&2
    exit 1
}
echo "$times" | awk '
    $1 == "on" { on = $2 }
    $1 == "usb" { at = $2; lost = 1 }
    $1 == "off" {
        after = ($2 - $3) / 100
        # A transmission that was not interrupted lasts 30 s.
        good = after <= 3 && $2 - on < 2900 && !(lost && $2 - at > 300)
        bad += !good
        printf "%-7s off %.2f s after the last samples, at most 3", good ? "ok" : "FAILED", after
        if (lost) printf "; %.2f s after the USB port lost the PC", ($2 - at) / 100
        printf "\n"
        lost = 0
        n++
    }
    END { if (n != 3) print "FAILED  " n + 0 " transmissions, not 3"; exit bad || n != 3 }'
