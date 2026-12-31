#!/bin/sh
# Runs on the PC: puts the hotspot on a Pluto, so that it starts at power-up.
# Run it again to update. Build for the board first, see README.md. An unpacked
# release has the programs already. The new program checks the settings on the Pluto
# first: if it refuses them, nothing there is changed.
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
# Only to compare with what the Pluto has. It is not installed, so it has no checksum.
cp "$cd_to/tx-watchdog.sh" "$pack/tx-watchdog.sh"

# The new program is unpacked into memory and checks the settings. Only then does the
# old one go. It goes first, as there is no room for two: if that is interrupted,
# the hotspot does not start until this has run again.
# shellcheck disable=SC2087,SC2016
tar -C "$pack" -cf - . | ${SSH:-ssh} "$host" '
    set -e
    new=/tmp/hotspot.new store=/mnt/jffs2
    rm -rf $new; mkdir $new; trap "rm -rf $new" EXIT
    tar -C $new -xf -; cd $new; md5sum -c sums >/dev/null
    { xz -dc hotspot.xz >hotspot && chmod +x hotspot; } || {
        echo "cannot unpack the new hotspot in /tmp. Nothing on the Pluto was changed." >&2
        exit 1
    }
    # The same check as at every start, with the --transmit of the line that starts it, as
    # that asks more of the settings. It uses no radio.
    flag=$(grep "^sh $store/hotspot.sh start" $store/autorun.sh 2>/dev/null |
        grep -o -e " --transmit") || flag=
    if ! problem=$(./hotspot hotspot.toml --check $flag 2>&1); then
        printf "%s\n" "$problem" >&2
        echo "The new hotspot refused these settings, see above. Nothing on the Pluto was" \
            "changed: a hotspot installed before stays, with its old settings." \
            "See docs/troubleshooting.md." >&2
        exit 1
    fi
    rm hotspot
    if ! grep -q "^while .*tx-watchdog.sh" $store/autorun.sh 2>/dev/null; then
        echo "note: run device/install-watchdog.sh too. The transmit watchdog is missing, or" \
            "nothing starts it again if it ends"
    elif [ "$(md5sum <tx-watchdog.sh)" != "$(md5sum <$store/tx-watchdog.sh)" ]; then
        echo "note: run device/install-watchdog.sh too. The transmit watchdog on the Pluto" \
            "is not the one of this version"
    fi
    [ ! -f $store/hotspot.sh ] || sh $store/hotspot.sh stop
    cd $store
    # The old one waits in memory, in case the copy fails.
    mkdir $new/old
    cp -p hotspot.xz hotspot.sh hotspot.toml $new/old 2>/dev/null || rm -rf $new/old
    # Older versions had an m17-tunnel.xz as well.
    rm -f hotspot.xz m17-tunnel.xz
    { cp $new/hotspot.xz $new/hotspot.sh $new/hotspot.toml . && sync &&
        md5sum -c $new/sums >/dev/null; } || {
        rm -f hotspot.xz hotspot.sh hotspot.toml
        if [ -d $new/old ] && cp -p $new/old/* .; then
            sync
            start=$(grep "^sh $store/hotspot.sh start" autorun.sh 2>/dev/null) || start=
            $start
            echo "The copy into $store failed, see above. The old hotspot is back." \
                "Make room there and run this again." >&2
        else
            echo "The copy into $store failed, see above. There is no hotspot on the Pluto" \
                "now. Make room there and run this again." >&2
        fi
        exit 1
    }
    chmod 700 hotspot.sh; chmod 600 hotspot.toml
    rm -rf $new
    grep -q "^sh $store/hotspot.sh start" autorun.sh 2>/dev/null ||
        echo "sh $store/hotspot.sh start" >>autorun.sh
    sync
    $(grep "^sh $store/hotspot.sh start" autorun.sh)
    # It unpacks, checks and may wait for the watchdog before it is of any use.
    sleep 10
    running=yes
    sh hotspot.sh status || running=
    df -h $store | tail -1; tail -n 20 /var/log/messages | grep hotspot || true
    [ -n "$running" ] || {
        echo "The new hotspot is installed, but it does not run. The log lines above, or" \
            "\"grep hotspot: /var/log/messages\" on the Pluto, say why." >&2
        exit 1
    }
'
