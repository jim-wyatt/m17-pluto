#!/bin/sh
# Runs on the Pluto and switches its transmitter off when nobody looks after it.
#
# The hotspot switches it off itself, but cannot do that once it has been killed
# or the USB cable is out. So this does, when the transmit oscillator is on and
#   - no samples have reached the converter for half a second, or
#   - it has been on for longer than the hotspot's limit of 180 s.
# It also catches the oscillator being on after every boot.
#
# After each transmission the hotspot sets the largest attenuation and leaves the
# oscillator to this script, to see that it still works. That is not worth a line
# in the log, so a line there means that something else was the matter.
#
# Programs that repeat one buffer for ever make no progress that is visible here,
# so their transmissions are cut as well.
#
# usage: tx-watchdog.sh [ROOT]     ROOT stands in for / in the tests

root=${1:-}
limit=${LIMIT_CS:-18500} # hundredths of a second, like all times here
stalled=50

phy=
for name in "$root"/sys/bus/iio/devices/*/name; do
    read -r n <"$name" && [ "$n" = ad9361-phy ] && phy=${name%/name}
done
if [ -z "$phy" ]; then
    echo "tx-watchdog: no ad9361-phy" >&2
    exit 1
fi
power=$phy/out_altvoltage1_TX_LO_powerdown

off() {
    echo 1 >"$power"
    quiet=1
    for gain in "$phy"/out_voltage[01]_hardwaregain; do
        [ -e "$gain" ] || continue
        db=
        read -r db <"$gain"
        case $db in -89.75*) ;; *) quiet= ;; esac
        echo -89.75 >"$gain"
    done
    [ -n "$quiet" ] || logger -t tx-watchdog "transmitter switched off: $1" 2>/dev/null
    on= # whatever is on the next time is a new transmission
}

# The line that counts finished transfers to the converter. Without it nothing
# seems to move, which is the safe way to be wrong.
transfers() {
    count=
    while read -r line; do
        case $line in *7c420000.dma*) count=$line ;; esac
    done <"$root/proc/interrupts"
}

on=
while :; do
    down=
    read -r down <"$power"
    if [ "$down" = 1 ]; then
        on=
    else
        read -r now _ <"$root/proc/uptime"
        now=${now%.*}${now#*.}
        transfers
        if [ -z "$on" ]; then
            on=$now moved=$now last=$count
        elif [ "$count" != "$last" ]; then
            moved=$now last=$count
        fi
        if [ $((now - moved)) -ge $stalled ]; then
            off "no samples"
        elif [ $((now - on)) -ge "$limit" ]; then
            off "on for too long"
        fi
    fi
    sleep 0.2
done
