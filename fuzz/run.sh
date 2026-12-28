#!/bin/sh
# Fuzz the parsers, all targets at once. See README.md here.
#
# usage: run.sh [SECONDS]
set -eu
cd "$(dirname "$0")/.."
seconds=${1:-60}
mkdir -p fuzz/logs
jobs=$(($(nproc) / 8))
[ "$jobs" -ge 1 ] || jobs=1

# libm17 is checked as well: stop on undefined behaviour, and on bad memory
# accesses except in `receiver`. That one runs mostly safe Rust and would be too
# slow, while `frames` gives the same decoders worse input.
traps=undefined,float-cast-overflow
export CC=clang
fuzz() {
    target=$1 sanitizer=$2
    export CFLAGS="-g -fsanitize=fuzzer-no-link,$traps$3 -fsanitize-trap=$traps"
    shift 3
    cargo +nightly fuzz build --sanitizer "$sanitizer" \
        --target-dir "fuzz/target/$sanitizer" "$target" &&
        cargo +nightly fuzz run --sanitizer "$sanitizer" \
            --target-dir "fuzz/target/$sanitizer" "$target" -- \
            -max_total_time="$seconds" -max_len=4096 -timeout=10 \
            -rss_limit_mb=1024 -fork="$jobs"
}
fuzz reflector address ,address >fuzz/logs/reflector 2>&1 &
reflector=$!
fuzz frames address ,address >fuzz/logs/frames 2>&1 &
frames=$!
fuzz receiver none "" >fuzz/logs/receiver 2>&1 &
receiver=$!
fuzz relay address ,address >fuzz/logs/relay 2>&1 &
relay=$!

bad=0
for target in reflector frames receiver relay; do
    eval "pid=\$$target"
    if wait "$pid"; then
        echo "$target: fine. $(grep -E '^#[0-9]+: cov' "fuzz/logs/$target" | tail -n 1)"
    else
        echo "$target: FOUND SOMETHING, see fuzz/logs/$target"
        bad=1
    fi
done
exit $bad
