#!/bin/sh
# Runs on the Pluto: unpacks the hotspot into memory, starts it, and starts it
# again when it ends. autorun.sh calls it at power-up.
#
# usage: hotspot.sh start [HOTSPOT OPTION...] | stop | status
#
# It only receives, unless `start` is given --transmit and the configuration
# allows it too. STORE, RUN, PAUSE and LONG_PAUSE are for the tests.

store=${STORE:-/mnt/jffs2}
run=${RUN:-/tmp/hotspot.run}
config=$store/hotspot.toml

say() { logger -t hotspot "$*"; }

# Whether the process in this file is ours. A number may have been used again.
alive() {
    read -r pid 2>/dev/null <"$run/$1.pid" &&
        tr '\0' ' ' 2>/dev/null <"/proc/$pid/cmdline" | grep -q "$2"
}

unpack() {
    xz -dc "$store/$1.xz" >"$run/$1.new" && chmod +x "$run/$1.new" &&
        mv "$run/$1.new" "$run/$1"
}

case ${1:-} in
start)
    shift
    alive keeper 'hotspot.sh keep' && { echo "already running"; exit 0; }
    mkdir -p "$run"
    STORE=$store RUN=$run setsid sh "$0" keep "$@" </dev/null >/dev/null 2>&1 &
    ;;
keep)
    shift
    echo $$ >"$run/keeper.pid"
    unpack hotspot || { say "cannot unpack the hotspot"; exit 1; }
    # Under this name it is the other half of m17-tunnel, which the PC starts
    # over ssh.
    ln -sf hotspot "$run/m17-tunnel"
    if ! problem=$("$run/hotspot" "$config" --check 2>&1); then
        say "not started: $problem"
        exit 1
    fi
    pause=${PAUSE:-10} why=
    # A new run does not know how long the last one was on the air. Any 15 minutes with
    # more than one run in them have a whole pause in them, too. With 5 minutes, at most
    # 10 are left to transmit.
    case " $* " in
    *" --transmit "*)
        pause=${LONG_PAUSE:-300}
        why=", as it does not know how long it was on the air"
        ;;
    esac
    while :; do
        # The inner shell becomes the hotspot, so that is whose number it writes.
        sh -c 'echo $$ >"$0/hotspot.pid"; exec "$0/hotspot" "$@"' \
            "$run" "$config" "$@" 2>&1 | logger -t hotspot
        say "ended, starting it again in $pause s$why"
        sleep "$pause"
    done
    ;;
stop)
    alive keeper 'hotspot.sh keep' && kill "$pid"
    alive hotspot "$run/hotspot" && kill "$pid"
    # It switches the transmitter off first.
    for _ in 1 2 3 4 5; do
        alive hotspot "$run/hotspot" || break
        sleep 1
    done
    alive hotspot "$run/hotspot" && kill -9 "$pid"
    rm -f "$run"/*.pid
    ;;
status)
    if alive hotspot "$run/hotspot"; then
        echo "running"
    else
        echo "not running"
        exit 1
    fi
    ;;
*)
    echo "usage: $0 start [HOTSPOT OPTION...] | stop | status" >&2
    exit 2
    ;;
esac
