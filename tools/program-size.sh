#!/bin/sh
# program-size.sh WORKTREE: builds the Pluto's programs there, and prints their sizes in
# bytes, plain and as compressed for the Pluto.
set -eu
cd "$1"
ci/check.sh cross armv7-unknown-linux-gnueabihf.2.25 >&2
for program in hotspot m17-tunnel; do
    file=${CARGO_TARGET_DIR:-target}/armv7-unknown-linux-gnueabihf/release/$program
    echo "$program $(wc -c <"$file") $(xz -9e -c "$file" | wc -c)"
done
