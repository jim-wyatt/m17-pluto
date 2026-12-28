#!/bin/sh
# For GitHub's runners: installs a finished program from its makers' release,
# which takes a second instead of the minutes that building it takes.
#
# usage: install-tool.sh cargo-deny|cargo-fuzz
#
# For a new version, take the hash that GitHub shows beside the file in the
# release, and see that `cargo install` gives a program with the same version.
set -eu
case ${1:-} in
cargo-deny)
    file=cargo-deny-0.22.3-x86_64-unknown-linux-musl.tar.gz
    url=https://github.com/EmbarkStudios/cargo-deny/releases/download/0.22.3
    sha256=f035cdae94653ba549241b4ef9e442b35649e9f7f5c1ee462381571763a9ff8c
    ;;
cargo-fuzz)
    file=cargo-fuzz-0.13.2-x86_64-unknown-linux-musl.tar.gz
    url=https://github.com/rust-fuzz/cargo-fuzz/releases/download/0.13.2
    sha256=b5b704018b63e0f151c17a057ac53b5111e1db545d1b9f72fee79f08a545931c
    ;;
*)
    echo "usage: install-tool.sh cargo-deny|cargo-fuzz" >&2
    exit 2
    ;;
esac

cd "$(mktemp -d)"
curl --proto '=https' --retry 3 -sSfLO "$url/$file"
echo "$sha256  $file" | sha256sum -c
tar -xzf "$file"
# Some put it into a folder, some do not.
find . -type f -name "$1" -exec install -D -t "$HOME/.cargo/bin" {} +
"$HOME/.cargo/bin/$1" --version
