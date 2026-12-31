#!/bin/sh
# Tries the finished files of a release as somebody who downloads them would. Run it on
# the files of the draft before you publish it, see CONTRIBUTING.md. It changes nothing
# in FOLDER, and unpacks into a new folder that it deletes at the end.
#
# usage: try-release.sh [--tag vX.Y.Z] [--with-build] FOLDER
#
#   --tag         check the signatures too, which have to be for this tag. Without a `gh`
#                 newer than Ubuntu's, and a login, that is a failure
#   --with-build  build the source archive too, without a network, and let the hotspot
#                 answer an echo into a file. That needs the tools to build, see README.md
#
# It uses no radio. The programs only play recordings, without a network if this computer
# allows that, and their settings have an address that belongs to nobody. Only
# --check, which opens no radio, gets `local:` for armv7, as its README.txt says. The x86_64
# programs need ADI's libiio 1.0. The armv7 one runs only with qemu-user, and with
# libc6-armhf-cross or another folder with ARM libraries in QEMU_LD_PREFIX.
#
# The end is a table. "not checked" is not "passed": read why.
#
# `start` runs most of the functions, which ShellCheck cannot see.
# shellcheck disable=SC2329
set -eu
usage='usage: try-release.sh [--tag vX.Y.Z] [--with-build] FOLDER'
repository=jim-wyatt/m17-pluto
# The oldest glibc that the ARM program has to run with, see VERSIONS.md.
oldest_glibc=2.25
export LC_ALL=C
here=$(dirname "$(realpath "$0")")

tag=
with_build=
while :; do
    case ${1:-} in
    --tag)
        tag=${2:?$usage}
        shift 2
        ;;
    --with-build)
        with_build=yes
        shift
        ;;
    *) break ;;
    esac
done
[ $# = 1 ] && [ -d "$1" ] || {
    echo "$usage" >&2
    exit 2
}
folder=$(realpath "$1")

work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
mkdir "$work/results"

# What was found. Each part has a file of its own, as they run at the same time.
part=0
passed() { echo "$*" >>"$work/results/$part.passed"; }
failed() { echo "$*" >>"$work/results/$part.failed"; }
not_checked() { echo "$*" >>"$work/results/$part.not"; }

# start COMMAND...: runs a part beside the others.
running=
start() {
    part=$((part + 1))
    "$@" &
    running="$running $!:$part:$1"
}

# A part that breaks off has not passed.
finish() {
    for job in $running; do
        wait "${job%%:*}" || failed "${job##*:} broke off, see above"
    done
    running=
    part=$((part + 1))
}

# Prints the table, and ends. Only a run that got to its end can pass.
complete=
table() {
    [ -n "$complete" ] || grep -rqs '' "$work"/results/*.failed || failed "the test ended too early"
    for kind in passed failed not; do
        case $kind in
        passed) word='passed     ' ;;
        failed) word='FAILED     ' ;;
        not) word='not checked' ;;
        esac
        find "$work/results" -name "*.$kind" | sort -V | xargs -r cat | sed "s/^/$word  /"
    done >"$work/table"
    echo
    cat "$work/table"
    if grep -q '^FAILED' "$work/table"; then
        echo
        echo "Do not publish these files."
        exit 1
    fi
    exit 0
}

# list TEXT: its lines as one, for the table.
list() { printf '%s\n' "$1" | head -n 8 | paste -sd' '; }

# The files and their checksums. Nothing else is looked at if these are wrong.
cd "$folder"
name=$(find . -maxdepth 1 -name 'm17-hotspot-*-source.tar.xz' -printf '%f\n')
name=${name%-source.tar.xz}
version=${name#m17-hotspot-}
if ! printf '%s\n' "$version" | grep -qxE '[0-9]+\.[0-9]+\.[0-9]+(-[a-z0-9.-]+)?' ||
    [ "$(printf '%s\n' "$version" | wc -l)" != 1 ]; then
    failed "files: there is not one source archive with a version in its name"
    table
fi
[ -z "$tag" ] || [ "$tag" = "v$version" ] || failed "files: they are of $version, not $tag"
# The names first, as programs get them on their command lines.
if [ ! -f SHA256SUMS ]; then
    failed "checksums: there is no SHA256SUMS"
    table
fi
pattern=$(printf '%s\n' "$name" | sed 's/\./\\./g')
foreign=$(grep -vE "^[0-9a-f]{64} [ *]${pattern}[-.][a-z0-9_.-]+$" SHA256SUMS || true)
if [ -n "$foreign" ]; then
    failed "files: should not be in SHA256SUMS: $(list "$foreign")"
    table
fi
if sha256sum --check --strict --quiet SHA256SUMS >&2; then
    sed 's/^[0-9a-f]* [ *]//' SHA256SUMS | sort -u >"$work/listed"
    passed "checksums: $(wc -l <"$work/listed") files"
else
    failed "checksums: a file is damaged or missing"
    table
fi
for file in "$name-source.tar.xz" "$name-x86_64.tar.xz" "$name-armv7.tar.xz" "$name.cdx.json"; do
    grep -qxF "$file" "$work/listed" || failed "files: SHA256SUMS does not list $file"
done
# The signatures are made after the checksums. The text is not one of a release's files,
# but release.sh leaves it there.
printf '%s\n' SHA256SUMS notes.md "$name.intoto.jsonl" | cat - "$work/listed" >"$work/known"
unknown=$(find . -mindepth 1 -maxdepth 1 -printf '%f\n' | grep -vxFf "$work/known" || true)
[ -z "$unknown" ] || failed "files: not in SHA256SUMS: $(list "$unknown")"
! grep -rqs '' "$work"/results/*.failed || table

# signed FILE [OPTION...]: as in SECURITY.md, "Check a download".
signed() {
    file=$1
    shift
    timeout -k 5 120 gh attestation verify "./$file" "$@" --repo "$repository" \
        --source-ref "refs/tags/$tag" >/dev/null
}

# Each file, with the signatures that GitHub has and with those among the files.
signature() {
    signed "$1" || failed "signatures: GitHub has none for $1 from $tag"
    signed "$1" --bundle "./$name.intoto.jsonl" ||
        failed "signatures: $name.intoto.jsonl has none for $1 from $tag"
    case $1 in
    *-source.tar.xz | *.json) ;;
    *)
        signed "$1" --predicate-type https://cyclonedx.org/bom ||
            failed "signatures: the list of parts is not signed for $1"
        ;;
    esac
}

if [ -z "$tag" ]; then
    not_checked "signatures were NOT checked: no --tag was given"
elif ! command -v gh >/dev/null; then
    failed "signatures: not checked, as there is no gh"
elif ! timeout -k 5 60 gh attestation verify --help 2>/dev/null | grep -q -e --source-ref; then
    failed "signatures: not checked, as gh is too old"
elif ! timeout -k 5 60 gh auth status >/dev/null 2>&1; then
    failed "signatures: not checked, as gh has no login"
elif [ ! -f "$name.intoto.jsonl" ]; then
    failed "signatures: $name.intoto.jsonl is missing"
else
    while read -r file; do
        start signature "$file"
    done <"$work/listed"
    finish
    grep -rqs '' "$work"/results/*.failed || passed "signatures: every file, for $tag"
fi

# Nothing is unpacked or run if these are not the files that they should be.
! grep -rqs '' "$work"/results/*.failed || table

# unpack ARCH: into $work/ARCH, if nothing in it could land elsewhere.
unpack() {
    archive=$folder/$name-$1.tar.xz
    if ! tar --quoting-style=escape -tJf "$archive" >"$work/$1.names" ||
        ! tar -tvJf "$archive" >"$work/$1.long"; then
        failed "$1 archive: cannot be read"
        return
    fi
    odd=$(awk -v top="$name-$1/" \
        'index($0, top) != 1 || /\\/ || /(^|\/)\.\.(\/|$)/ || seen[$0]++' "$work/$1.names")
    [ -z "$odd" ] || failed "$1 archive: names that lead elsewhere or are odd: $(list "$odd")"
    # Only plain files and folders: no links, devices or programs that run as somebody else.
    kinds=$(grep -vE '^[d-][rwx-]{9} ' "$work/$1.long" || true)
    [ -z "$kinds" ] || failed "$1 archive: not a plain file or folder: $(list "$kinds")"
    [ -z "$odd$kinds" ] || return 0
    mkdir "$work/$1"
    tar --no-same-owner -xJf "$archive" -C "$work/$1"
    if [ ! -d "$work/$1/$name-$1" ]; then
        failed "$1 archive: has no folder $name-$1"
        return
    fi
    passed "$1 archive: plain files, all in one folder"
}

while read -r file; do
    case $file in
    *.tar.xz)
        file=${file#"$name-"}
        start unpack "${file%.tar.xz}"
        ;;
    esac
done <"$work/listed"
finish
source=$work/source/$name-source
recorded=$source/crates/m17-radio/tests/data/jancona_voice_125k.cs16
[ -d "$source" ] || table

# Programs run without a network, where that is allowed.
alone=yes
if ! unshare -rn true 2>/dev/null; then
    alone=
    not_checked "that the programs do without a network: \`unshare -rn\` is not allowed here"
fi
apart() {
    if [ -n "$alone" ]; then
        unshare -rn "$@"
    else
        "$@"
    fi
}

# run COMMAND...: sets `said` and the exit `code`. A program that hangs has failed.
run() {
    code=0
    said=$(apart timeout -k 5 60 "$@" 2>&1) || code=$?
}

# markdown ARCH TREE: makes $work/ARCH.linked, where the Markdown files are the source's
# with their links changed by our own links.py, as release.sh does it.
markdown() {
    cp -R "$work/$1/$name-$1" "$work/$1.linked"
    python3 -I -B - "$here" "$source" "$work/$1.linked" \
        "https://github.com/$repository/blob/$2" <<'END'
import re
import shutil
import sys
from pathlib import Path

sys.path.insert(0, sys.argv[1])
import links

source, linked = Path(sys.argv[2]), Path(sys.argv[3])
for page in linked.rglob("*.md"):
    path = page.relative_to(linked)
    if path.parts[0] != "licences" and (source / path).is_file():
        shutil.copyfile(source / path, page)
# What git knows: a submodule is one name for it, and vendor/ is not there.
modules = source / ".gitmodules"
modules = re.findall(r"^\s*path = (.+)$", modules.read_text(), re.M) if modules.is_file() else []
files = {str(file.relative_to(source)) for file in source.rglob("*") if file.is_file()}
files = {file for file in files if not file.startswith(("vendor/", *(m + "/" for m in modules)))}
files |= set(modules)
folders = {str(up) for file in files for up in Path(file).parents} - {"."}
links.ROOT = source
links.in_repository = lambda: (files, folders)
if wrong := links.convert(linked, sys.argv[4]):
    sys.exit("\n".join(wrong))
END
}

# contents ARCH: is everything there, and from this source?
contents() {
    cd "$work/$1/$name-$1"
    programs=hotspot
    case $1 in
    armv7)
        programs='hotspot sx1255-watchdog'
        device='device/*.sh device/r1 device/sx1255-watchdog.service device/init.d'
        ;;
    aarch64)
        programs='hotspot m17-tunnel sx1255-watchdog'
        device='device/sx1255-watchdog.service device/init.d'
        ;;
    *)
        programs='hotspot m17-tunnel recording.cs16'
        device='device/tx-watchdog.sh device/install-watchdog.sh'
        ;;
    esac
    [ "$1" = aarch64 ] || device="$device device/README.md"
    # shellcheck disable=SC2086
    {
        printf '%s\n' $programs README.txt
        cd "$source"
        find hotspot.example.toml CHANGELOG.md LICENSE README.md THIRD-PARTY.md docs $device -type f
    } | sort >"$work/$1.wanted"
    find . -path ./licences -prune -o -type f -printf '%P\n' | sort >"$work/$1.there"
    missing=$(comm -23 "$work/$1.wanted" "$work/$1.there")
    more=$(comm -13 "$work/$1.wanted" "$work/$1.there")
    tree=v$version
    case $version in *-dry-run) tree=main ;; esac
    markdown "$1" "$tree"
    changed=$(comm -12 "$work/$1.wanted" "$work/$1.there" | while read -r file; do
        case $file in
        *.md) cmp -s "$file" "$work/$1.linked/$file" ;;
        recording.cs16) cmp -s "$file" "$recorded" ;;
        *) [ ! -f "$source/$file" ] || cmp -s "$file" "$source/$file" ;;
        esac || echo "$file"
    done)
    if [ -n "$missing$more$changed" ]; then
        [ -z "$missing" ] || failed "$1 archive: missing: $(list "$missing")"
        [ -z "$more" ] || failed "$1 archive: should not be there: $(list "$more")"
        [ -z "$changed" ] || failed "$1 archive: not as in the source: $(list "$changed")"
    else
        passed "$1 archive: complete, and as in the source. README.txt was not compared"
    fi

    # The words of README.txt that are files, and the links of the Markdown files.
    sed 's/[`(),]/ /g' README.txt | tr -s ' ' '\n' | sed 's/[.:;]*$//; s|^\./||' | sort -u >"$work/$1.words"
    lost=$(while read -r word; do
        case $word in
        # A file on the Pluto, and the one that the reader makes.
        https://* | /* | hotspot.toml) ;;
        m17-hotspot-*) [ -f "$folder/$word" ] || echo "README.txt: $word" ;;
        # README.txt says to run this one from the other archive.
        m17-tunnel) [ -f "$work/x86_64/$name-x86_64/$word" ] || echo "README.txt: $word" ;;
        */* | *.md | *.txt | *.toml | *.sh | LICENSE)
            [ -e "$word" ] || echo "README.txt: $word"
            ;;
        esac
    done <"$work/$1.words")
    # Only a link to the repository or within the archive can be looked up here.
    lost=$lost$(find . -path ./licences -prune -o -name '*.md' -print | while read -r page; do
        grep -oE '\]\([^)#]+' "$page" | sed 's/^](//' | while read -r link; do
            path=${link#"https://github.com/$repository/"}
            case $path in
            blob/"$tree"/* | tree/"$tree"/*) [ -e "$source/${path#*/"$tree"/}" ] ;;
            blob/* | tree/*) false ;;
            http*://* | mailto:*) ;;
            *) [ "$path" != "$link" ] || [ -e "$(dirname "$page")/$link" ] ;;
            esac || echo "$page: $link"
        done
    done)
    if [ -n "$lost" ]; then
        failed "$1 archive: names what is not there: $(list "$lost")"
    else
        passed "$1 archive: the files of ours that its texts name are there. Links to other sites were not followed"
    fi

    # The build must not carry the folder names of who made it.
    personal=$(grep -rl '/home/[[:alnum:]]' . | grep -v '^\./licences/' || true)
    if [ -n "$personal" ]; then
        failed "$1 archive: somebody's folder is named in: $(list "$personal")"
    else
        passed "$1 archive: names nobody's folder"
    fi
}

# licences ARCH: a text for everything that THIRD-PARTY.md says is in the programs, in the
# version that the list of parts has.
licences() {
    cd "$work/$1/$name-$1"
    others='rust-standard-library.html libm17.txt'
    [ "$1" = x86_64 ] ||
        others="$others libiio.txt libiio-mit.txt zig/LICENSE zig/libunwind.txt zig/glibc.txt"
    python3 -I - "$1" "$folder/$name.cdx.json" "$source/THIRD-PARTY.md" >"$work/$1.crates" <<'END'
import json
import re
import sys

arch, parts, table = sys.argv[1:]
text = open(table, encoding="utf-8").read()
rows = text.split("\nIn the programs:\n")[1].split("\nUsed only")[0].splitlines()
names = set()
for row in rows:
    cell = row.split("|")[1] if row.startswith("|") else "---"
    if "---" in cell or cell.strip() == "Crates":
        continue
    cell, _, note = cell.partition("(")
    if arch != "armv7" or "not in the Pluto" not in note:
        names |= {name.strip() for name in cell.split(",")}
for part in json.load(open(parts, encoding="utf-8"))["components"]:
    targets = [p["value"] for p in part.get("properties", []) if p["name"] == "m17-pluto:target"]
    if part["name"] in names and (not targets or any(t.startswith(arch) for t in targets)):
        print(f"{part['name']}-{part['version']}")
        names.discard(part["name"])
if names or not rows:
    sys.exit(f"not in the list of parts for {arch}: {sorted(names)}")
END
    lacking=$(
        grep -q 'GNU GENERAL PUBLIC LICENSE' LICENSE || echo LICENSE
        for text in $others; do
            [ -s "licences/$text" ] || echo "licences/$text"
        done
        while read -r crate; do
            [ -n "$(find "licences/$crate" -type f -size +0 2>/dev/null)" ] || echo "licences/$crate"
        done <"$work/$1.crates"
    )
    if [ -n "$lacking" ]; then
        failed "$1 archive: no licence text: $(list "$lacking")"
    else
        passed "$1 archive: licence texts of $(wc -l <"$work/$1.crates") crates, and of the rest"
    fi
    # The licences also ask for the source of what is in the programs.
    absent=$(find licences -mindepth 1 -maxdepth 1 -type d ! -name zig -printf '%f\n' |
        while read -r crate; do
            [ -d "$source/vendor/$crate" ] || echo "$crate"
        done)
    [ -z "$absent" ] || failed "source archive: lacks crates of $1: $(list "$absent")"
}

# settings FILE URI: the packed example, with a callsign put in.
settings() {
    sed "s/^callsign = \"\"/callsign = \"W1AW\"/; s/^uri = \"[^\"]*\"/uri = \"$2\"/" \
        hotspot.example.toml >"$1"
    grep -qF "uri = \"$2\"" "$1"
}

# worked LINE...: whether the last `run` ended well, with all of these lines. Shows what the
# program said if not.
worked() {
    if [ "$code" != 0 ]; then
        printf 'the exit code is %s, and the program said:\n%s\n' "$code" "$said" >&2
        return 1
    fi
    for line; do
        printf '%s\n' "$said" | grep -qxF -e "$line" || {
            printf 'expected: %s\nbut the program said:\n%s\n' "$line" "$said" >&2
            return 1
        }
    done
}

off='transmitter: off, it needs enabled = true under [transmit] and also --transmit'

# try_program ARCH URI [RUNNER...]: the program itself, with a recording for a radio.
try_program() {
    arch=$1 uri=$2
    shift 2
    cd "$work/$arch/$name-$arch"
    # --version of a dry run is the one in Cargo.toml.
    run "$@" ./hotspot --version
    if worked "hotspot ${version%-dry-run}"; then
        passed "$arch program: --version says ${version%-dry-run}"
    else
        failed "$arch program: --version does not say ${version%-dry-run}: $(list "$said"), exit code $code"
    fi
    settings "$work/$arch.toml" "$uri"
    run "$@" ./hotspot "$work/$arch.toml" --check
    if worked "$work/$arch.toml is fine" "W1AW on 441.1500 MHz, radio at $uri" "$off"; then
        passed "$arch program: --check accepts the example settings"
    else
        failed "$arch program: --check does not accept the example settings"
    fi
    settings "$work/$arch-file.toml" ip:192.0.2.1
    recording=$recorded
    # The PC's archive has its own, as README.md names it.
    [ "$arch" != x86_64 ] || recording=recording.cs16
    run "$@" ./hotspot "$work/$arch-file.toml" --iq "$recording" cs16 125000 0
    if worked "$off" "recording: playing $recording, not listening to a radio" \
        'RF: N0CALL -> @ALL' 'RF: end, 0.8 s, 0 of 20 frames lost' 'recording: finished'; then
        passed "$arch program: decodes a recording, 0 of 20 frames lost"
    else
        failed "$arch program: does not decode a recording"
    fi
}

x86_64() {
    if [ "$(uname -m)" != x86_64 ]; then
        not_checked "x86_64 program: it was NOT run, as this is not such a computer"
        return
    fi
    try_program x86_64 ip:192.0.2.1
    # It has no --version.
    run ./m17-tunnel
    case $code:$said in
    1:*'usage: m17-tunnel '*) passed "x86_64 program: m17-tunnel starts" ;;
    *) failed "x86_64 program: m17-tunnel does not start: $(list "$said"), exit code $code" ;;
    esac
}

armv7() {
    if command -v readelf >/dev/null; then
        wrong=
        newest=
        for program in hotspot sx1255-watchdog; do
            file=$work/armv7/$name-armv7/$program
            readelf -hl "$file" >"$work/elf"
            grep -q 'Machine: *ARM$' "$work/elf" || wrong="$wrong $program is not for ARM;"
            grep -q 'interpreter: /lib/ld-linux-armhf.so.3]' "$work/elf" ||
                wrong="$wrong $program does not start with /lib/ld-linux-armhf.so.3;"
            needs=$(readelf -d "$file" | sed -n 's/.*(NEEDED).*\[\(.*\)\]$/\1/p' |
                grep -vxE 'lib(c\.so\.6|m\.so\.6|pthread\.so\.0|dl\.so\.2)|ld-linux-armhf\.so\.3' || true)
            [ -z "$needs" ] || wrong="$wrong the system may lack $(list "$needs") for $program;"
            glibc=$(readelf -V "$file" | grep -o 'GLIBC_[0-9.]*' | sed 's/GLIBC_//' | sort -uV | tail -n 1)
            [ "$(printf '%s\n' "${glibc:-none}" "$oldest_glibc" | sort -V | tail -n 1)" = "$oldest_glibc" ] ||
                wrong="$wrong $program needs glibc ${glibc:-of an unknown version}, not $oldest_glibc;"
            newest="$newest $program needs glibc $glibc,"
        done
        if [ -n "$wrong" ]; then
            failed "armv7 programs:$wrong"
        else
            passed "armv7 programs: for ARM,$newest and $oldest_glibc is allowed"
        fi
    else
        not_checked "armv7 programs: what they need, as there is no readelf"
    fi
    libraries=${QEMU_LD_PREFIX:-/usr/arm-linux-gnueabihf}
    if command -v qemu-arm >/dev/null && [ -e "$libraries/lib/ld-linux-armhf.so.3" ]; then
        try_program armv7 local: qemu-arm -L "$libraries"
    else
        not_checked "armv7 program: it was NOT run, as qemu-arm or the ARM libraries are missing"
    fi
}

# The source archive, but for building it.
source_archive() {
    cd "$source"
    absent=$(
        for file in crates/m17-sys/libm17/LICENSE crates/iio/libiio/COPYING.txt Cargo.lock \
            rust-toolchain.toml LICENSE; do
            [ -s "$file" ] || echo "$file"
        done
        grep -q '^directory = "vendor"' .cargo/config.toml || echo ".cargo/config.toml"
        # The crates that do not come from this repository are the ones with a checksum.
        awk -F'"' '/^name = /{ n = $2 } /^version = /{ v = $2 } /^checksum = /{ print n "-" v }' Cargo.lock |
            while read -r crate; do
                [ -f "vendor/$crate/.cargo-checksum.json" ] || echo "vendor/$crate"
            done
    )
    if [ -n "$absent" ]; then
        failed "source archive: missing: $(list "$absent")"
    else
        passed "source archive: has the C libraries and every crate"
    fi
    # The parts by others name folders in their documents.
    personal=$(grep -rl '/home/[[:alnum:]]' . |
        grep -vE '^\./(vendor|crates/iio/libiio|crates/m17-sys/libm17)/' || true)
    if [ -n "$personal" ]; then
        failed "source archive: somebody's folder is named in: $(list "$personal")"
    else
        passed "source archive: names nobody's folder"
    fi
}

# The web addresses in README.txt, as without them the PC's program cannot start.
web() {
    cat "$work"/*.words | grep '^https://' | sort -u | while read -r address; do
        answer=0
        curl --proto '=https' -sSfIL --max-time 20 "$address" >/dev/null || answer=$?
        case $answer in
        0) passed "web: $address is there" ;;
        22) failed "web: $address is not there" ;;
        *) not_checked "web: $address, as it could not be reached" ;;
        esac
    done
}

# build: with an empty Cargo folder, so that nothing can come from this computer's.
build() {
    cd "$source"
    # This may fetch the compiler that rust-toolchain.toml names. After it, nothing may.
    timeout -k 5 600 cargo --version >/dev/null
    export CARGO_HOME="$work/cargo" CARGO_TARGET_DIR="$work/target"
    if ! apart timeout -k 5 1800 cargo build --release --locked --offline -p hotspot >"$work/build.log" 2>&1 ||
        ! apart timeout -k 5 1800 cargo build --release --locked --offline -p m17-radio --example generate \
            >>"$work/build.log" 2>&1; then
        tail -n 40 "$work/build.log" >&2
        failed "source archive: does not build"
        return
    fi
    if [ -n "$alone" ]; then
        passed "source archive: builds without a network"
    else
        passed "source archive: builds with cargo --offline and an empty CARGO_HOME"
    fi
    settings "$work/built.toml" ip:192.0.2.1
    run "$work/x86_64/$name-x86_64/hotspot" "$work/built.toml" --check
    packed=$code:$said
    run "$CARGO_TARGET_DIR/release/hotspot" "$work/built.toml" --check
    if worked "$work/built.toml is fine" && [ "$code:$said" = "$packed" ]; then
        passed "source archive: its --check says the same as the packed program"
    else
        failed "source archive: its --check does not say the same as the packed program"
    fi

    # README.md, "First into a file". --tx-iq is what keeps this off the air, so it is
    # always there, and nothing is run if the program could reach a radio.
    if [ -z "$alone" ]; then
        not_checked "echo into a file, as the network cannot be switched off for it"
        return
    fi
    settings "$work/echo.toml" ip:192.0.2.1
    sed -i 's/^enabled = false/enabled = true/' "$work/echo.toml"
    apart timeout -k 5 60 "$CARGO_TARGET_DIR/release/examples/generate" "$work/echo.cs16" 384000 75 W1AW ECHO >&2
    run "$work/x86_64/$name-x86_64/hotspot" "$work/echo.toml" \
        --iq "$work/echo.cs16" cs16 384000 0 --transmit --tx-iq "$work/reply.cs16"
    if worked "TX: writing to $work/reply.cs16, not to a radio" 'RF: W1AW -> ECHO, echo' \
        'RF: end, 3.0 s, 0 of 75 frames lost' 'TX: end, 3.1 s, 0 frames replaced by silence' &&
        [ -s "$work/reply.cs16" ]; then
        passed "x86_64 program: answers an echo into a file"
    else
        failed "x86_64 program: does not answer an echo into a file"
    fi
}

while read -r file; do
    case $file in
    *-source.tar.xz) start source_archive ;;
    *.tar.xz)
        arch=${file#"$name-"}
        arch=${arch%.tar.xz}
        [ -d "$work/$arch/$name-$arch" ] || continue
        start contents "$arch"
        start licences "$arch"
        case $arch in
        x86_64 | armv7) start "$arch" ;;
        *) not_checked "$arch program: it was NOT run" ;;
        esac
        ;;
    esac
done <"$work/listed"
if [ -z "$with_build" ]; then
    not_checked "source archive: whether it builds, and an echo into a file (--with-build)"
elif [ -d "$work/x86_64/$name-x86_64" ]; then
    start build
fi
finish
web
complete=yes
table
