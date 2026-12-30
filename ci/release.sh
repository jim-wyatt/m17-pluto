#!/bin/sh
# Makes the files of a release in OUTDIR, which must not exist. It publishes
# nothing: .github/workflows/release.yml does, for a tag.
#
# usage: release.sh VERSION OUTDIR
#        release.sh --dry-run OUTDIR    any commit, with or without a changelog
#
# Two runs give the same files if the commit and the tools are the same.
set -eu
usage='usage: release.sh VERSION|--dry-run OUTDIR'
version=${1:?$usage}
out=$(realpath -m "${2:?$usage}")
cd "$(dirname "$0")/.."
PATH=$PATH:$HOME/.cargo/bin:$HOME/.local/bin

# One archive each, named after the processor. To leave one out of a release,
# delete its line. The number is the oldest glibc the programs will run with.
targets='
    armv7-unknown-linux-gnueabihf.2.25
    aarch64-unknown-linux-gnu.2.31
    x86_64-unknown-linux-gnu
'
repository=jim-wyatt/m17-pluto

# What the user has to know about each. Say only what has been tried.
about() {
    case $1 in
    armv7)
        echo "For the ADALM-Pluto itself. It has run on one, with firmware v0.40, and on no other board."
        ;;
    aarch64)
        echo "For a 64-bit ARM board with the radio on it, and glibc 2.31 or newer. It has never run on any hardware."
        ;;
    x86_64)
        echo "For a PC with Ubuntu 26.04 and ADI's libiio 1.0 package, with a Pluto plugged in. It has run on one PC, in WSL2."
        ;;
    *)
        fail "about() does not know $1"
        ;;
    esac
}

fail() {
    echo "release.sh: $*" >&2
    exit 1
}
in_cargo=$(sed -n 's/^version = "\(.*\)"$/\1/p' Cargo.toml)
if [ "$version" = --dry-run ]; then
    version=$in_cargo-dry-run
    section="## [$in_cargo]"
    tree=main
    grep -qF "$section" CHANGELOG.md || section='## [Unreleased]'
else
    [ "$version" = "$in_cargo" ] || fail "Cargo.toml has version $in_cargo"
    section="## [$version]"
    tree=v$version
    grep -qF "$section" CHANGELOG.md || fail "CHANGELOG.md has no section for $version"
fi
[ -z "$(git status --porcelain)" ] || fail "commit your changes first"

mkdir "$out"
SOURCE_DATE_EPOCH=$(git log -1 --format=%ct)
export SOURCE_DATE_EPOCH
name=m17-hotspot-$version
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT

# pack NAME: folder NAME in $work becomes an archive that depends on nothing but
# what is in it.
pack() {
    XZ_OPT='-9 -T1' tar -C "$work" --sort=name --owner=0 --group=0 --numeric-owner \
        --format=gnu --mode=u+w,go-w,a+rX --mtime="@$SOURCE_DATE_EPOCH" \
        -cJf "$out/$1.tar.xz" "$1"
}

# licences TARGET FOLDER: the licence texts of what is compiled into the programs,
# but for libm17 and libiio.
licences() {
    mkdir "$2"
    cp "$(rustc --print sysroot)/share/doc/rust/COPYRIGHT-library.html" \
        "$2/rust-standard-library.html"
    texts=$(rustc --print sysroot)/share/doc/rust/licenses
    # Our own crates are the ones with a path.
    cargo tree --locked -p hotspot -p m17-net --target "$1" -e normal,no-proc-macro \
        --prefix none --format '{p}' >"$work/crates"
    sed -e '/^$/d' -e '/ (\//d' -e 's/ (\*)$//' -e 's/ v/-/' "$work/crates" | sort -u |
        while read -r crate; do
            mkdir "$2/$crate"
            find "${CARGO_HOME:-$HOME/.cargo}"/registry/src/*/"$crate" -maxdepth 1 -type f \
                \( -iname 'licen[cs]e*' -o -iname 'copying*' -o -iname 'copyright*' \
                -o -iname 'notice*' \) -exec cp -t "$2/$crate" {} +
            # These may be had under Apache-2.0, but come without its text.
            case $crate in
            gpiocdev-[0-9]* | gpiocdev-uapi-[0-9]* | ioctl-sys-[0-9]*)
                cp "$texts/Apache-2.0.txt" "$2/$crate/"
                ;;
            esac
            [ -n "$(ls "$2/$crate")" ] || fail "no licence text in $crate"
        done
    case $1 in
    x86_64-*) ;;
    *)
        # cargo-zigbuild links in some of Zig's own code.
        zig=$(python-zig env | sed -n 's/^ *\.lib_dir = "\(.*\)",$/\1/p')
        mkdir "$2/zig"
        cp "$zig/../LICENSE" "$2/zig/LICENSE"
        cp "$zig/libunwind/LICENSE.TXT" "$2/zig/libunwind.txt"
        cp "$zig/libc/glibc/LICENSES" "$2/zig/glibc.txt"
        ;;
    esac
}

# readme NAME: what is in an archive, and how to start.
readme() {
    cat <<END
M17 hotspot $version, $1

$(about "$1")

It is experimental. Read this first:
https://github.com/$repository/blob/$tree/README.md

END
    case $1 in
    armv7)
        cat <<'END'
Plug the Pluto into your computer and unpack this there. Copy
hotspot.example.toml to hotspot.toml, and in it set your callsign and
`uri = "local:"`. This puts the hotspot on the Pluto, to start at every power-up:

    device/install-hotspot.sh hotspot.toml

More in device/README.md.
END
        ;;
    aarch64)
        cat <<'END'
It can only use the radio of the board it runs on. Copy hotspot.example.toml to
hotspot.toml, and in it set your callsign. For M17's SX1255 board on a Raspberry Pi
set `uri = "sx1255:"`: nobody has tried that yet. For a radio like the Pluto's set
`uri = "local:"`. Then:

    ./hotspot hotspot.toml --check     # uses no radio
    ./hotspot hotspot.toml

It only receives, unless you allow more. To transmit with an SX1255 it needs
sx1255-watchdog, which is here, too. docs/configuration.md in the repository says how.
END
        ;;
    x86_64)
        cat <<'END'
Install ADI's package first, as Ubuntu's own libiio is too old:
https://github.com/analogdevicesinc/libiio/releases/tag/v1.0.0

Copy hotspot.example.toml to hotspot.toml, and set your callsign in it. Then:

    ./hotspot hotspot.toml --check     # uses no radio
    ./hotspot hotspot.toml

To run the hotspot on the Pluto itself, take the armv7 archive instead.
END
        ;;
    esac
    cat <<END

It does not transmit unless you switch that on in two places.

The programs are under the GNU GPL, version 3 or later: see LICENSE. Their source
is in $name-source.tar.xz, published beside this archive. It
includes the source of libm17, libiio and the Rust crates.
THIRD-PARTY.md lists the parts by others. Their licence texts are in licences/.
END
}

# The source, with the C code and the Rust crates that are compiled in. GitHub's
# own archives lack them, and the licences ask for them. It builds without the
# internet. The test radio's firmware is not part of the hotspot.
source=$name-source
git archive --prefix="$source/" HEAD ':!firmware/rt950pro/OpenRTX' \
    ':!crates/m17-radio/tests/data/m17-conformance' | tar -C "$work" -xf -
for part in crates/m17-sys/libm17 crates/iio/libiio; do
    git -C "$part" archive --prefix="$source/$part/" HEAD | tar -C "$work" -xf -
done
(
    cd "$work/$source"
    echo >>.cargo/config.toml
    # It prints the settings that make Cargo use the folder, but not with --quiet.
    cargo vendor --locked --versioned-dirs >>.cargo/config.toml
    grep -q '^directory = "vendor"' .cargo/config.toml || fail "no settings from cargo vendor"
)
pack "$source"

# The programs, with what is needed to install them.
triples=
table=
for target in $targets; do
    triple=${target%%.*}
    arch=${target%%-*}
    folder=$work/$name-$arch
    triples="$triples $triple"
    table="$table| \`$name-$arch.tar.xz\` | $(about "$arch") |
"
    mkdir "$folder"
    readme "$arch" >"$folder/README.txt"
    cp hotspot.example.toml CHANGELOG.md LICENSE THIRD-PARTY.md "$folder"
    licences "$triple" "$folder/licences"
    cp crates/m17-sys/libm17/LICENSE "$folder/licences/libm17.txt"
    if [ "$arch" = x86_64 ]; then
        # It uses the libiio that is installed.
        cargo build --release --locked -p hotspot -p m17-net --target "$triple"
        cp --parents device/tx-watchdog.sh device/install-watchdog.sh device/README.md "$folder"
    else
        ci/check.sh cross "$target"
        cp crates/iio/libiio/COPYING.txt "$folder/licences/libiio.txt"
        cp crates/iio/libiio/COPYING_MIT.txt "$folder/licences/libiio-mit.txt"
    fi
    [ "$arch" != armv7 ] || cp -R --parents device/*.sh device/r1 device/README.md "$folder"
    built=${CARGO_TARGET_DIR:-target}/$triple/release
    cp "$built/hotspot" "$built/m17-tunnel" "$folder"
    if [ "$arch" = aarch64 ]; then
        cp "$built/sx1255-watchdog" "$folder"
        cp --parents device/sx1255-watchdog.service "$folder"
    fi
    # The build must not carry the folder names of who made it.
    ! grep -d skip -qF "$HOME" "$folder"/* || fail "the $arch programs contain $HOME"
    pack "$name-$arch"
done

# shellcheck disable=SC2086
ci/sbom.py "$work/$source" $triples >"$out/$name.cdx.json"

# The text of the release: this version's part of the changelog, and the files.
{
    awk -v start="$section" 'index($0, start) == 1 { on = 1; next } /^## / { on = 0 } on' \
        CHANGELOG.md
    cat <<END

### Files

| File | What it is |
|---|---|
$table| \`$name-source.tar.xz\` | The source, with libm17, libiio and the Rust crates. GitHub's own source archives lack those. |
| \`$name.cdx.json\` | The list of parts of the programs (SBOM, CycloneDX) |
| \`$name.intoto.jsonl\` | The signatures |
| \`SHA256SUMS\` | The checksums |

### Check a download

\`\`\`bash
sha256sum --check --ignore-missing SHA256SUMS
gh attestation verify FILE --repo $repository --source-ref refs/tags/v$version
\`\`\`

What this shows, and how to do it without a GitHub login:
https://github.com/$repository/blob/$tree/SECURITY.md#check-a-download
END
} >"$out/notes.md"

cd "$out"
sha256sum "$name"* >SHA256SUMS
cat SHA256SUMS
