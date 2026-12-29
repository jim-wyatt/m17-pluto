#!/bin/sh
# The board's SSH identity is made at the first start and kept on the card. S21misc has
# put it back already if it is there.

[ "$1" = start ] || exit 0
store=/mnt/jffs2/etc/dropbear
[ ! -e $store/keys.md5 ] || exit 0
grep -q ' /mnt/jffs2 vfat ' /proc/mounts || exit 0

key=dropbear_ed25519_host_key
rm -f /etc/dropbear/$key
dropbearkey -t ed25519 -f /etc/dropbear/$key >/dev/null 2>&1
mkdir -p $store
cp /etc/dropbear/$key $store/
# Last, as only this makes them count.
cd /etc/dropbear && md5sum $key >$store/keys.new && mv $store/keys.new $store/keys.md5
sync
echo "New SSH identity: $(dropbearkey -y -f /etc/dropbear/$key | grep -i fingerprint)"
