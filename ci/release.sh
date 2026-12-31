#!/bin/sh
# Makes the files of a release in OUTDIR, which must not exist. It publishes
# nothing: .github/workflows/release.yml does, for a tag.
#
# usage: release.sh VERSION OUTDIR
#        release.sh --dry-run OUTDIR    any commit, with or without a changelog
#
# VERSION is X.Y.Z, or X.Y.Z-alpha.N, -beta.N or -rc.N for a preview.
#
# Two runs, each in a fresh clone, give the same files if the commit and the tools are the
# same. In a clone that was built in before, the armv7 program may differ.
set -eu
usage='usage: release.sh VERSION|--dry-run OUTDIR'
version=${1:?$usage}
out=$(realpath -m "${2:?$usage}")
cd "$(dirname "$0")/.."
PATH=$PATH:$HOME/.cargo/bin:$HOME/.local/bin

# One archive each, named after the processor. To leave one out of a release,
# delete its line. The number is the oldest glibc the programs will run with.
# Left out, as it has never run on any hardware: aarch64-unknown-linux-gnu.2.31
targets='
    armv7-unknown-linux-gnueabihf.2.25
    x86_64-unknown-linux-gnu
'
repository=jim-wyatt/m17-pluto

# What the user has to know about each. Say only what has been tried.
about() {
    case $1 in
    armv7)
        echo "For the ADALM-Pluto itself. It has run on one, with firmware v0.40, and on no other board. It is also for a 32-bit system on a Raspberry Pi 2, 3, 4 or Zero 2 W with M17's SX1255 board, which nobody has tried."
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

# How README.txt starts, and the text of a preview. Say only what is true, and the most
# dangerous first.
experimental() {
    cat <<'END'
It is experimental.

END
    dangers
}

preview() {
    cat <<'END'
This is a preview, for tests with a cable or a dummy load. It has never been tried with
a real M17 radio.

END
    dangers
    cat <<'END'
- In the USA it is open whether a hotspot may transmit voice unattended (47 CFR
  97.109(d)). Listen to it while it can transmit, and be able to switch it off. Other
  countries have other rules.
END
}

please() {
    cat <<END

### Please try

Nobody has tried these yet. A report helps, whether it worked or not:
https://github.com/$repository/issues/new/choose

- Receive a real M17 handheld.
- Ubuntu 26.04 without WSL2.
- Another Pluto, or one with other firmware.
END
}

dangers() {
    cat <<'END'
- Never connect a handheld's antenna socket to the Pluto. It destroys the input.
- Never transmit into an antenna without a 70 cm filter. One Pluto's own receiver heard
  the third harmonic only about 5 dB below the signal. Nobody has measured it with an
  instrument.
- It can transmit only on ten channels of one US region's band plan (SERA, 440.925 to
  441.175 MHz). If that plan is not yours, do not transmit. You can still receive.
- The hotspot does not transmit unless you switch that on in two places. But the Pluto
  switches its own transmitter on at every power-up, until the hotspot or the watchdog
  switches it off. Keep a dummy load on the transmit port. device/README.md has the
  watchdog.
END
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
    # Not X.Y.Z-dev, which is what main has between two releases.
    number='(0|[1-9][0-9]*)'
    printf '%s\n' "$version" |
        grep -qxE "$number\.$number\.$number(-(alpha|beta|rc)\.[1-9][0-9]*)?" ||
        fail "$version is not the version of a release"
    [ "$version" = "$in_cargo" ] || fail "Cargo.toml has version $in_cargo"
    section="## [$version]"
    tree=v$version
    grep -qF "$section" CHANGELOG.md || fail "CHANGELOG.md has no section for $version"
fi
[ -z "$(git status --porcelain)" ] || fail "commit your changes first"

# A version with a hyphen is a preview.
case $in_cargo in *-*) start=preview ;; *) start=experimental ;; esac

mkdir "$out"
SOURCE_DATE_EPOCH=$(git log -1 --format=%ct)
export SOURCE_DATE_EPOCH
name=m17-hotspot-$version
files_on_github=https://github.com/$repository/blob/$tree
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

# put FOLDER PATH...: copies from the commit, so that nothing git ignores comes along.
put() {
    to=$1
    shift
    git archive HEAD "$@" | tar -C "$to" -xf -
}

# readme NAME: what is in an archive, and how to start.
readme() {
    cat <<END
M17 hotspot $version, $1

$(about "$1")

$($start)

Read README.md first. You need not build anything: the programs are here.
docs/configuration.md lists every setting, and docs/troubleshooting.md helps if
something does not work.

END
    case $1 in
    armv7)
        cat <<'END'
You need a computer with Linux, or WSL2 on Windows, that has ssh and xz. Plug the Pluto
into it and unpack this there.

1. Copy hotspot.example.toml to hotspot.toml, and in it set your callsign and
   `uri = "local:"`.
2. Before the first install, do the first step of device/README.md, so that ssh goes on
   knowing the Pluto after a restart. The Pluto's usual password is `analog`.
3. Put the hotspot on the Pluto, to start at every power-up:

       device/install-hotspot.sh hotspot.toml

It only receives, unless you allow more. If a hotspot on the Pluto was allowed to
transmit before, this one is, too: `--transmit` in /mnt/jffs2/autorun.sh stays.
device/README.md says how to update, go back and remove it.

To reach a reflector, the Pluto also needs a program on that computer, m17-tunnel,
because it has no network but the USB cable. In hotspot.toml, `[reflector]`, `host` and
`module` are commented out: remove the `#` before each, set `host = "127.0.0.1"` and the
module, and do step 3 again.

END
        cat <<END
m17-tunnel is not in this archive but in $name-x86_64.tar.xz,
for a PC with Ubuntu 26.04. Unpack that, and in its folder run this, with the real
END
        cat <<'END'
host name of the reflector in place of REFLECTOR:

    ./m17-tunnel REFLECTOR -- ssh root@192.168.2.1 /tmp/hotspot.run/m17-tunnel --board

The hotspot has the reflector only while this runs.

On a Raspberry Pi with a 32-bit system and M17's SX1255 board, do none of this. Set
`uri = "sx1255:"` in hotspot.toml, and run `./hotspot hotspot.toml` there. Nobody has tried
that yet. To transmit it needs sx1255-watchdog, which is here, too: see
docs/configuration.md. That program is not for a Pluto, which has a watchdog of its own:
see device/README.md.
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
sx1255-watchdog, which is here, too. docs/configuration.md says how.
END
        ;;
    x86_64)
        cat <<'END'
Install ADI's package first, as Ubuntu's own libiio is too old:
https://github.com/analogdevicesinc/libiio/releases/tag/v1.0.0
Take libiio-1.0.0.g9a92966-Linux-Ubuntu-26.04.deb from there, and install it with
`sudo apt install ./FILE`, its name in place of FILE.

Copy hotspot.example.toml to hotspot.toml, and set your callsign in it. Then:

    ./hotspot hotspot.toml --check     # uses no radio
    ./hotspot hotspot.toml --iq recording.cs16 cs16 125000 0     # neither does this
    ./hotspot hotspot.toml

The second line decodes a recording, made by another M17 program. It should say
"0 of 20 frames lost".

To run the hotspot on the Pluto itself, take the armv7 archive. It then reaches a
reflector through m17-tunnel, which is here: README.txt in the armv7 archive says how.
END
        ;;
    esac
    cat <<END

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
    put "$folder" hotspot.example.toml CHANGELOG.md LICENSE README.md THIRD-PARTY.md docs
    licences "$triple" "$folder/licences"
    cp crates/m17-sys/libm17/LICENSE "$folder/licences/libm17.txt"
    if [ "$arch" = x86_64 ]; then
        # It uses the libiio that is installed.
        cargo build --release --locked -p hotspot -p m17-net --target "$triple"
        put "$folder" device/tx-watchdog.sh device/install-watchdog.sh device/README.md
        # To try it without a radio.
        cp crates/m17-radio/tests/data/jancona_voice_125k.cs16 "$folder/recording.cs16"
    else
        ci/check.sh cross "$target"
        cp crates/iio/libiio/COPYING.txt "$folder/licences/libiio.txt"
        cp crates/iio/libiio/COPYING_MIT.txt "$folder/licences/libiio-mit.txt"
    fi
    [ "$arch" != armv7 ] || put "$folder" ':(glob)device/*.sh' device/r1 device/README.md
    built=${CARGO_TARGET_DIR:-target}/$triple/release
    cp "$built/hotspot" "$folder"
    # On a Pluto the hotspot is m17-tunnel, too. It would only be mistaken for the PC's.
    [ "$arch" = armv7 ] || cp "$built/m17-tunnel" "$folder"
    if [ "$arch" != x86_64 ]; then
        cp "$built/sx1255-watchdog" "$folder"
        put "$folder" device/sx1255-watchdog.service device/init.d
    fi
    # The build must not carry the folder names of who made it.
    ! grep -d skip -qF "$HOME" "$folder"/* || fail "the $arch programs contain $HOME"
    ci/links.py "$folder" "$files_on_github"
    pack "$name-$arch"
done

# shellcheck disable=SC2086
ci/sbom.py "$work/$source" $triples >"$out/$name.cdx.json"

# The text of the release: this version's part of the changelog, and the files.
mkdir "$work/notes"
{
    [ "$start" != preview ] || preview
    awk -v start="$section" 'index($0, start) == 1 { on = 1; next } /^## / { on = 0 } on' \
        CHANGELOG.md
    [ "$start" != preview ] || please
    cat <<END

### How to start

https://github.com/$repository/blob/$tree/README.md#quick-start-receive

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
} >"$work/notes/notes.md"
ci/links.py "$work/notes" "$files_on_github"
cp "$work/notes/notes.md" "$out"

cd "$out"
sha256sum "$name"* >SHA256SUMS
cat SHA256SUMS

# Look at the result, as only a complete run has one. The text lists the files that
# there are, and the signatures.
ls "$name"* SHA256SUMS >"$work/there"
echo "$name.intoto.jsonl" >>"$work/there"
sort "$work/there" >"$work/expected"
sed -n "s/^| \`\([^ ]*\)\` |.*/\1/p" notes.md | sort | diff "$work/expected" - ||
    fail "notes.md does not list the files that there are"

# Only a preview says that it is one, and nobody gets a program without the warnings.
case $in_cargo in *-*) previews=1 ;; *) previews=0 ;; esac
starts_right() {
    [ "$(grep -c '^This is a preview, for tests' "$1")" = $previews ] || fail "wrong start: $1"
}
starts_right notes.md
for target in $targets; do
    arch=${target%%-*}
    tar -xJOf "$name-$arch.tar.xz" "$name-$arch/README.txt" >"$work/$arch.txt"
    starts_right "$work/$arch.txt"
    for warning in "handheld's antenna socket" 'without a 70 cm filter' 'ten channels'; do
        grep -qF "$warning" "$work/$arch.txt" || fail "README.txt for $arch lacks: $warning"
    done
done
