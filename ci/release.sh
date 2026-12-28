#!/bin/sh
# Makes the files of a release in OUTDIR, which must not exist. It publishes
# nothing: .github/workflows/release.yml does, for a tag.
#
# usage: release.sh VERSION OUTDIR
#
# Two runs give the same files if the commit, the tools and the home folder are
# the same.
set -eu
version=${1:?usage: release.sh VERSION OUTDIR}
out=$(realpath -m "${2:?usage: release.sh VERSION OUTDIR}")
cd "$(dirname "$0")/.."
PATH=$PATH:$HOME/.cargo/bin:$HOME/.local/bin

fail() {
    echo "release.sh: $*" >&2
    exit 1
}
grep -qxF "version = \"$version\"" Cargo.toml || fail "Cargo.toml has another version"
[ -z "$(git status --porcelain)" ] || fail "commit your changes first"
grep -qF "## [$version]" CHANGELOG.md || fail "CHANGELOG.md has no section for $version"

mkdir "$out"
# This version's part of the changelog, without its heading.
awk -v start="## [$version]" 'index($0, start) == 1 { on = 1; next } /^## / { on = 0 } on' \
    CHANGELOG.md >"$out/notes.md"

SOURCE_DATE_EPOCH=$(git log -1 --format=%ct)
export SOURCE_DATE_EPOCH
name=m17-hotspot-$version
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT

# pack NAME: folder NAME in $work becomes an archive that depends on nothing but
# what is in it.
pack() {
    tar -C "$work" --sort=name --owner=0 --group=0 --numeric-owner --format=gnu \
        --mode=u+w,go-w,a+rX --mtime="@$SOURCE_DATE_EPOCH" -cf - "$1" |
        xz -9 -T1 >"$out/$1.tar.xz"
}

# The source, with the C code that is compiled in. GitHub's own archives lack it.
# The test radio's firmware is not part of the hotspot.
source=$name-source
git archive --prefix="$source/" HEAD ':!firmware/rt950pro/OpenRTX' | tar -C "$work" -xf -
for part in crates/m17-sys/libm17 crates/iio/libiio; do
    git -C "$part" archive --prefix="$source/$part/" HEAD | tar -C "$work" -xf -
done
pack "$source"

# The programs for the Pluto, and what is needed to install them.
target=armv7-unknown-linux-gnueabihf
ci/check.sh cross "$target.2.25"
board=$name-armv7
mkdir "$work/$board"
cp "${CARGO_TARGET_DIR:-target}/$target/release/hotspot" \
    "${CARGO_TARGET_DIR:-target}/$target/release/m17-tunnel" "$work/$board"
cp --parents device/*.sh device/README.md hotspot.example.toml CHANGELOG.md \
    LICENSE THIRD-PARTY.md crates/m17-sys/libm17/LICENSE \
    crates/iio/libiio/COPYING.txt crates/iio/libiio/COPYING_MIT.txt "$work/$board"
pack "$board"

ci/sbom.py "$work/$source" "$target" >"$out/$name.cdx.json"

cd "$out"
sha256sum "$name"* >SHA256SUMS
cat SHA256SUMS
