#!/bin/sh
# Runs on the PC: puts the hotspot on a Pluto, so that it starts at power-up.
# Run it again to update. Build for the board first, see README.md. An unpacked
# release has the programs already.
#
# usage: install-hotspot.sh CONFIG [USER@HOST]     SSH stands in for ssh
set -eu

config=${1:?usage: install-hotspot.sh CONFIG [USER@HOST]}
host=${2:-root@192.168.2.1}
cd_to=$(dirname "$0")
built=$cd_to/../target/armv7-unknown-linux-gnueabihf/release
[ ! -f "$cd_to/../hotspot" ] || built=$cd_to/..
pack=$(mktemp -d)
trap 'rm -rf "$pack"' EXIT

grep -q '^uri = "local:"' "$config" || {
    echo "$config needs uri = \"local:\" to run on a Pluto" >&2
    exit 1
}
[ -f "$built/hotspot" ] || {
    echo "$built/hotspot is missing. Build it first: ci/check.sh cross armv7-unknown-linux-gnueabihf.2.25" >&2
    exit 1
}
# The numbers suit ARM code, whose instructions are four bytes long.
xz --lzma2=preset=9e,lc=1,lp=2,pb=2 -c "$built/hotspot" >"$pack/hotspot.xz"
cp "$cd_to/hotspot.sh" "$pack/hotspot.sh"
cp "$config" "$pack/hotspot.toml"
(cd "$pack" && md5sum ./* >sums)

# The old program goes first, as there is no room for two. If that is
# interrupted, the hotspot does not start until this has run again.
# shellcheck disable=SC2087,SC2016
tar -C "$pack" -cf - . | ${SSH:-ssh} "$host" '
    set -e
    new=/tmp/hotspot.new store=/mnt/jffs2
    rm -rf $new; mkdir $new; tar -C $new -xf -; cd $new; md5sum -c sums >/dev/null
    grep -q "^while .*tx-watchdog.sh" $store/autorun.sh ||
        echo "note: run device/install-watchdog.sh too. The transmit watchdog is missing, or" \
            "nothing starts it again if it ends"
    [ ! -f $store/hotspot.sh ] || sh $store/hotspot.sh stop
    cd $store
    # Older versions had an m17-tunnel.xz as well.
    rm -f hotspot.xz m17-tunnel.xz
    cp $new/hotspot.xz $new/hotspot.sh $new/hotspot.toml .
    chmod 700 hotspot.sh; chmod 600 hotspot.toml
    sync; md5sum -c $new/sums >/dev/null; rm -rf $new
    grep -q "^sh $store/hotspot.sh start" autorun.sh 2>/dev/null ||
        echo "sh $store/hotspot.sh start" >>autorun.sh
    sync
    $(grep "^sh $store/hotspot.sh start" autorun.sh)
    sleep 4
    sh hotspot.sh status; df -h $store | tail -1; tail -n 20 /var/log/messages | grep hotspot || true
'
