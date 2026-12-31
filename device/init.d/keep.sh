#!/bin/sh
# The part that S20sx1255-watchdog.sh and S90hotspot.sh share: it starts a program, starts it
# again when it has ended, and stops it. Install it as /usr/lib/m17/keep.sh.
#
# Whoever reads this has set `name`, the program in /usr/bin, `pause`, the seconds between an end
# and the next start, perhaps `why` for the log if that is long, and has these functions:
#   launch    becomes the program
#   before    before the first start. If it fails, there is none
#   started   after every start, with the program's number in `child`
#   after     after every end
#
# A keeper stays in the background and is the only one that starts the program. To stop, it is
# told to end. It passes that on and waits, as the program switches the transmitter off first.
# When it has done all that, it takes its two files in /run away. If they are still there without
# it, it was killed.
#
# Nothing here notices a program that hangs. M17_ROOT and M17_TICK are for the tests.

name=${name:?} pause=${pause:?} why=${why:-}
root=${M17_ROOT:-}
run=$root/run
lock=$run/$name.lock
over=
child=

# BusyBox does not run a script whose name ends in .sh, but reads it, and then $0 is another.
case ${0##*/} in
*"$name"*) ;;
*)
    echo "$name: its script in /etc/init.d must not have .sh at the end of the name" >&2
    exit 2
    ;;
esac

# Whether the process in this file is ours. A number may have been used again.
alive() {
    read -r pid 2>/dev/null <"$run/$1.pid" &&
        tr '\0' ' ' 2>/dev/null <"/proc/$pid/cmdline" | grep -qF -e "$2"
}
keeper() { alive "$name.keeper" " keep $name "; }
program() { alive "$name" "$root/usr/bin/$name "; }

tick() { sleep "${M17_TICK:-1}"; }

# Waits so many seconds, but not when the keeper has been told to end.
nap() {
    left=$1
    while [ "$left" -gt 0 ] && [ -z "$over" ]; do
        tick
        left=$((left - 1))
    done
}

# Everything that is said from here on goes to syslog, or to the console if there is none.
log() {
    # Without a reader a line is lost, but not the keeper.
    trap '' PIPE
    pipe=$run/$name.pipe
    if [ -S "$root/dev/log" ] && command -v logger >/dev/null && rm -f "$pipe" &&
        mkfifo -m 600 "$pipe"; then
        logger -t "$name" <"$pipe" >/dev/null 2>&1 &
        exec >"$pipe" 2>&1
        rm -f "$pipe"
    elif (: >>"$root/dev/console") 2>/dev/null; then
        exec >>"$root/dev/console" 2>&1
    fi
}

keep() {
    # `start` has looked already, but not whoever calls this by hand.
    ! keeper || exit 1
    echo $$ >"$run/$name.keeper.pid"
    trap 'over=1; [ -z "$child" ] || kill "$child" 2>/dev/null' TERM INT
    log
    cd /
    before || over=1
    while [ -z "$over" ]; do
        launch &
        child=$!
        echo "$child" >"$run/$name.pid"
        # If it was told to end before it knew the number.
        [ -z "$over" ] || kill "$child" 2>/dev/null
        started
        # A signal ends `wait`, but not the program.
        while kill -0 "$child" 2>/dev/null; do wait "$child"; done
        child=
        after
        [ -n "$over" ] || echo "$name: ended, starting it again in $pause s$why"
        nap "$pause"
    done
    rm -f "$run/$name.pid" "$run/$name.keeper.pid"
}

# One start or stop at a time. The link names the process that is at it. If that is gone, or
# takes longer than any of them can, another one takes its place.
lock() {
    n=0
    until ln -sn $$ "$lock" 2>/dev/null || [ "$(readlink "$lock")" = $$ ]; do
        if [ "$n" -ge 70 ]; then
            echo "$name: cannot write to $run" >&2
            return 1
        fi
        owner=$(readlink "$lock")
        if [ "$n" -lt 60 ] && tr '\0' ' ' 2>/dev/null <"/proc/$owner/cmdline" | grep -qF -e "$name"; then
            tick
        elif [ -n "$owner" ]; then
            replace "$owner"
        fi
        n=$((n + 1))
    done
    trap unlock EXIT
}

# Takes the place of an owner that is gone. Many may try, but only the one that has the claim to
# this owner's place changes the link, and only if nobody has done so before.
replace() {
    if ln -sn $$ "$lock.$1" 2>/dev/null; then
        [ "$(readlink "$lock")" != "$1" ] ||
            { ln -sfn $$ "$lock.new" && mv "$lock.new" "$lock"; }
        rm -f "$lock.$1"
    else
        tick
        # Whoever had the claim was killed, too.
        [ "$n" -lt 60 ] || rm -f "$lock.$1"
    fi
}

# Not if another one has taken its place.
unlock() { [ "$(readlink "$lock")" != $$ ] || rm -f "$lock"; }

stop() {
    n=0
    while keeper || program; do
        if [ "$n" -ge 16 ]; then
            echo "$name: does not stop" >&2
            return 1
        fi
        # The keeper last, so that it still does what comes after the end.
        if [ "$n" -ge 13 ] && keeper; then kill -9 "$pid" 2>/dev/null; fi
        if [ "$n" -ge 10 ] && program; then
            kill -9 "$pid" 2>/dev/null
        elif [ $((n % 5)) = 0 ] && { keeper || program; }; then
            kill "$pid" 2>/dev/null
        fi
        tick
        n=$((n + 1))
    done
    # Only a keeper that was killed leaves this, and has not done what comes after the end.
    [ ! -e "$run/$name.keeper.pid" ] || after
    rm -f "$run/$name.pid" "$run/$name.keeper.pid"
}

start() {
    if keeper; then
        echo "$name: already running"
        return
    fi
    # A program that lost its keeper ends first, so that there are never two.
    stop || return 1
    setsid sh "$0" keep "$name" </dev/null >/dev/null 2>&1 &
    n=0
    while [ "$n" -lt 50 ]; do
        if keeper; then
            echo "$name: starting"
            return
        fi
        sleep 0.2
        n=$((n + 1))
    done
    kill $! 2>/dev/null
    echo "$name: not started" >&2
    return 1
}

case ${1:-} in
start) lock && start ;;
# At the end of the system it has to stop, whoever else is at it.
stop)
    lock
    stop
    ;;
restart) lock && stop && start ;;
keep) keep ;;
status)
    if program; then
        echo "$name: running"
    elif keeper; then
        echo "$name: not running at the moment, but it will be started"
        exit 1
    else
        echo "$name: not running"
        exit 1
    fi
    ;;
*)
    echo "usage: $0 start | stop | restart | status" >&2
    exit 2
    ;;
esac
