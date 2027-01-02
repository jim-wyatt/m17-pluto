#!/bin/sh
# The checks that must pass. GitHub (.github/workflows) and the pre-commit hook
# run them through this script, so each can be repeated here.
#
# usage: check.sh lint              formatting, Clippy, shell scripts and licences
#        check.sh test              needs no radio
#        check.sh cross [TARGET]    the programs for the boards, all by default
#        check.sh arm-test          some tests as armv7, under qemu-user
#        check.sh deny              known holes and licences of the crates
#        check.sh fuzz [SECONDS [address|none]]    see fuzz/README.md
#        check.sh site [--draft]    the website, into target/site; needs only Python
set -eu
cd "$(dirname "$0")/.."
PATH=$PATH:$HOME/.cargo/bin:$HOME/.local/bin

case ${1:-} in
lint)
    cargo fmt --check
    cargo clippy --all-targets --locked -- -D warnings
    # fuzz/ is a workspace of its own.
    cargo fmt --check --manifest-path fuzz/Cargo.toml
    cargo clippy --manifest-path fuzz/Cargo.toml --all-targets --locked -- -D warnings
    scripts=$(git ls-files --cached --others --exclude-standard '*.sh' .githooks)
    # No file name here has a space.
    # shellcheck disable=SC2086
    shellcheck $scripts
    reuse lint
    ;;
test)
    # Built once. Then the files below crates/*/tests run side by side, as many of their
    # tests mostly wait. Only half as many as there are processors: others look at the
    # clock, and fail if they get no time. `cargo test` runs the same, one after another.
    cargo test --locked --no-run
    # In memory, as the files are that Linux tells about a sound card in. Some tests look at
    # the clock, and GitHub's disk may be slow.
    # In a container, no program may be started there, and some tests do.
    if [ -w /dev/shm ] && ! grep -q ' /dev/shm .*noexec' /proc/mounts; then
        export TMPDIR=/dev/shm
    fi
    logs=$(mktemp -d)
    trap 'rm -r "$logs"' EXIT
    TMPDIR=$logs/tmp
    mkdir "$TMPDIR"
    export logs TMPDIR
    at_once=$(($(nproc) / 2))
    bad=0
    {
        echo units --workspace --lib --bins --examples
        # Files with the same name in two crates are run together.
        for file in crates/*/tests/*.rs; do basename "$file" .rs; done | sort -u |
            sed 's/.*/& --test &/'
        echo doc --workspace --doc
    } >"$logs/all"
    # shellcheck disable=SC2016 # for the inner shell
    xargs -L 1 -P $((at_once > 0 ? at_once : 1)) sh -c '
        name=$1
        shift
        cargo test --locked "$@" >"$logs/$name.log" 2>&1' sh <"$logs/all" || bad=1
    cat "$logs"/*.log
    python3 device/r1/test_make_card.py || bad=1
    python3 ci/test_release.py || bad=1
    python3 device/bench/test_loop_check.py || bad=1
    exit $bad
    ;;
cross)
    # The number after each target is the oldest glibc the programs will run with.
    : "${CARGO_ZIGBUILD_ZIG_PATH:=$(command -v python-zig)}"
    export CARGO_ZIGBUILD_ZIG_PATH
    for target in ${2:-armv7-unknown-linux-gnueabihf.2.25 aarch64-unknown-linux-gnu.2.31}; do
        cargo zigbuild --release --locked -p hotspot -p m17-net --target "$target"
    done
    ;;
arm-test)
    # The DSP, libm17 and the SX1255 board on the Pluto's kind of processor. It needs
    # qemu-user and libc6-armhf-cross.
    : "${CARGO_ZIGBUILD_ZIG_PATH:=$(command -v python-zig)}"
    : "${QEMU_LD_PREFIX:=/usr/arm-linux-gnueabihf}"
    export CARGO_ZIGBUILD_ZIG_PATH QEMU_LD_PREFIX
    export CARGO_TARGET_ARMV7_UNKNOWN_LINUX_GNUEABIHF_RUNNER=qemu-arm
    target=armv7-unknown-linux-gnueabihf.2.25
    cargo-zigbuild test --locked --target "$target" -p m17-sys -p m17-phy
    # Without one that takes minutes there, and does the same on any processor.
    cargo-zigbuild test --locked --target "$target" -p m17-radio --lib --test replay \
        --test hat --test sx1255 --test channels -- \
        --skip no_delay_makes_a_wrong_crystal_look_right
    ;;
deny)
    cargo deny --locked check
    cargo deny --locked --manifest-path fuzz/Cargo.toml check
    ;;
fuzz)
    fuzz/run.sh "${2:-60}" "${3:-}"
    ;;
site)
    shift
    python3 site/build.py "$@"
    ;;
*)
    sed -n 's/^# usage: /usage: /p; s/^#        check/       check/p' "$0" >&2
    exit 2
    ;;
esac
