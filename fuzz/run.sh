#!/bin/sh
# Fuzz the parsers, all targets at once. See README.md here.
#
# usage: run.sh [SECONDS]
set -eu
cd "$(dirname "$0")/.."
seconds=${1:-60}
mkdir -p fuzz/logs

# A nightly compiler, as libFuzzer needs one. This is the only place that sets
# it: put a newer date here now and then.
nightly="nightly-2026-12-27"
rustup toolchain list | grep -q "^$nightly-" ||
    rustup toolchain install --profile minimal "$nightly"
export RUSTUP_TOOLCHAIN=$nightly

jobs=$(($(nproc) / 10))
[ "$jobs" -ge 1 ] || jobs=1

# libm17 is checked as well: stop on undefined behaviour, and on bad memory
# accesses except in `receiver` and `http`. `receiver` runs mostly safe Rust and
# would be too slow, while `frames` gives the same decoders worse input. `http`
# has nothing hostile for libm17.
traps=undefined,float-cast-overflow
export CC=clang
fuzz() {
    target=$1 sanitizer=$2
    export CFLAGS="-g -fsanitize=fuzzer-no-link,$traps$3 -fsanitize-trap=$traps"
    shift 3
    cargo fuzz build --sanitizer "$sanitizer" \
        --target-dir "fuzz/target/$sanitizer" "$target" &&
        cargo fuzz run --sanitizer "$sanitizer" \
            --target-dir "fuzz/target/$sanitizer" "$target" -- \
            -max_total_time="$seconds" -max_len=4096 -timeout=10 \
            -rss_limit_mb=1024 -fork="$jobs"
}
running=
start() {
    fuzz "$@" >"fuzz/logs/$1" 2>&1 &
    running="$running $1:$!"
}
start reflector address ,address
start frames address ,address
start receiver none ""
start relay address ,address
start http none ""

bad=0
for job in $running; do
    target=${job%:*}
    if wait "${job#*:}"; then
        echo "$target: fine. $(grep -E '^#[0-9]+: cov' "fuzz/logs/$target" | tail -n 1)"
    else
        echo "$target: FOUND SOMETHING, see fuzz/logs/$target"
        bad=1
    fi
done
exit $bad
