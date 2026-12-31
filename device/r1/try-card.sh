#!/bin/sh
# Runs on the PC: makes a card with make-card.py and starts it in an emulator, with the
# maker's own kernel and programs. That shows everything but the radio, the boot loader
# and the speed, which the emulator does not have.
#
# usage: try-card.sh FIRMWARE.zip
#
# Needs qemu-system-arm, dtc and fdtput (device-tree-compiler), mformat and mcopy
# (mtools), sfdisk and ssh. QEMU_ARGS is added to the emulator's.
# What is in single quotes runs on the board, and the subshell has a port of its own.
# shellcheck disable=SC2016,SC2030,SC2031,SC2329
set -eu

zip=$(realpath "${1:?usage: try-card.sh FIRMWARE.zip}")
here=$(realpath "$(dirname "$0")")
work=$(mktemp -d)
qemu=
stop() {
    [ -z "$qemu" ] || { kill "$qemu" 2>/dev/null || true; wait "$qemu" 2>/dev/null || true; }
    qemu=
}
trap 'stop; rm -rf "$work"' EXIT
trap 'exit 1' INT TERM
cd "$work"

port=${PORT:-2222}
failed=0
check() {
    name=$1
    shift
    if "$@" >"check.$port" 2>&1; then echo "ok      $name"; else
        echo "FAILED  $name"
        tail -n 5 "check.$port"
        failed=1
    fi
}
on_board() {
    ssh -i key -p "$port" -o IdentitiesOnly=yes -o StrictHostKeyChecking=accept-new \
        -o UserKnownHostsFile="known.$port" -o ConnectTimeout=10 -o LogLevel=ERROR root@127.0.0.1 "$@"
}
answers() {
    for _ in $(seq 40); do
        ! on_board true 2>/dev/null || return 0
        sleep 1
    done
    return 1
}
# The board must offer keys as the only way in.
key_only() {
    ssh -p "$port" -o PreferredAuthentications=none -o StrictHostKeyChecking=no \
        -o UserKnownHostsFile=/dev/null root@127.0.0.1 true 2>&1 | tee /dev/stderr |
        grep -q "denied (publickey)"
}
start() {
    # shellcheck disable=SC2086
    qemu-system-arm -M xilinx-zynq-a9 -m 1024 -kernel kernel -initrd ramdisk -dtb board.dtb \
        -append "console=ttyPS0,115200 maxcpus=1 rootfstype=ramfs root=/dev/ram0 rw clk_ignore_unused" \
        -serial null -serial "file:console.$port" -display none -monitor none \
        -nic "user,hostfwd=tcp:127.0.0.1:$port-:22" ${QEMU_ARGS:-} "$@" >"qemu.$port" 2>&1 &
    qemu=$!
}

ssh-keygen -q -t ed25519 -N "" -f key
printf 'callsign = "N0CALL"\n[radio]\nuri = "local:"\nfrequency_mhz = 441.150\n' >hotspot.toml
"$here/make-card.py" "$zip" key.pub hotspot.toml card >made.log

# What U-Boot does: it takes the 64 bytes of its own header off.
tail -c +65 card/uImage >kernel
tail -c +65 card/uramdisk.image.gz >ramdisk
# Without the FPGA and the radio chip, and with the network chip that is emulated.
cp card/devicetree.dtb board.dtb
fdtput -t s board.dtb /fpga-axi@0 status disabled
fdtput -t s board.dtb /amba/spi@e0006000/ad9361-phy@0 compatible none
fdtput -t x board.dtb /amba/ethernet@e000b000/phy@0 reg 7

truncate -s 256M card.img
echo '2048,,c,*' | sfdisk -q card.img
mformat -i card.img@@1M -F -T 522240 -h 255 -s 63 ::
mcopy -s -Q -i card.img@@1M card/* ::

# At the same time, a board whose card is lost or damaged after the start.
(
    port=$((port + 1)) qemu=
    trap stop EXIT
    start
    check "without a card, the key still gets in" answers
    check "and the watchdog runs, but no hotspot" \
        on_board '! ls /tmp/hotspot.run && ps | grep -q "[S]03card"'
    exit "$failed"
) >bare.log 2>&1 &
bare=$!

start -drive file=card.img,if=sd,format=raw
check "starts, and the key may log in" answers
check "the hotspot runs" on_board sh /mnt/jffs2/hotspot.sh status
check "a watchdog from the card and one from the system" \
    on_board '[ "$(ps | grep -c "[S]\(03card\|98autostart\)")" = 2 ]'
check "the flash is not mounted" on_board '! grep -q " jffs2 \|^/dev/mtd\|^mtd" /proc/mounts'
check "iiod does not run" on_board '! pidof iiod'
check "only ssh listens" on_board '[ "$(netstat -ltn | grep -c LISTEN)" = 1 ] && netstat -ltn | grep -q ":22 "'
check "a password is no way in" key_only
check "Pluto firmware is refused" on_board '! update_from_github.sh && ! update_frm.sh && ! fw_setenv a b'
cat >ssh-to-it <<EOF
#!/bin/sh
exec ssh -i $work/key -p $port -o IdentitiesOnly=yes -o UserKnownHostsFile=$work/known.$port "\$@"
EOF
chmod +x ssh-to-it
export SSH="$work/ssh-to-it"
check "install-hotspot.sh" sh "$here/../install-hotspot.sh" hotspot.toml root@127.0.0.1
check "install-watchdog.sh, which restarts it" sh "$here/../install-watchdog.sh" root@127.0.0.1
sleep 4
check "after the restart, with the same SSH identity" answers
check "the hotspot runs again" on_board sh /mnt/jffs2/hotspot.sh status
on_board 'printf "\r\niiod = 1\r\nhostname = other \r\n" >>/mnt/jffs2/settings.txt; sync' || true
stop

start -drive file=card.img,if=sd,format=raw
check "after a power cut" answers
check "settings.txt: iiod stays, a name that is there twice" \
    on_board 'pidof iiod && [ "$(fw_printenv -n iiod)" = 1 ] && [ "$(hostname)" = m17-r1 ]'
stop

wait "$bare" || failed=1
cat bare.log
exit "$failed"
