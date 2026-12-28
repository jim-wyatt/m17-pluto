#!/bin/sh
# The checks that must pass. GitHub (.github/workflows) and the pre-commit hook
# run them through this script, so each can be repeated here.
#
# usage: check.sh lint              formatting, Clippy and the shell scripts
#        check.sh test              needs no radio
#        check.sh cross [TARGET]    the programs for the boards, all by default
#        check.sh deny              known holes and licences of the crates
#        check.sh fuzz [SECONDS]    see fuzz/README.md
#        check.sh site [--draft]    the website, into target/site; needs only Python
set -eu
cd "$(dirname "$0")/.."
PATH=$PATH:$HOME/.cargo/bin:$HOME/.local/bin

case ${1:-} in
lint)
    cargo fmt --check
    cargo clippy --all-targets --locked -- -D warnings
    scripts=$(git ls-files --cached --others --exclude-standard '*.sh' .githooks)
    # No file name here has a space.
    # shellcheck disable=SC2086
    shellcheck $scripts
    ;;
test)
    cargo test --locked
    ;;
cross)
    # The number after each target is the oldest glibc the programs will run with.
    : "${CARGO_ZIGBUILD_ZIG_PATH:=$(command -v python-zig)}"
    export CARGO_ZIGBUILD_ZIG_PATH
    for target in ${2:-armv7-unknown-linux-gnueabihf.2.25 aarch64-unknown-linux-gnu.2.31}; do
        cargo zigbuild --release --locked -p hotspot -p m17-net --target "$target"
    done
    ;;
deny)
    cargo deny --locked check
    cargo deny --locked --manifest-path fuzz/Cargo.toml check
    ;;
fuzz)
    fuzz/run.sh "${2:-60}"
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
