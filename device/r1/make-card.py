#!/usr/bin/env python3
"""Runs on the PC: makes the files of a memory card that starts a PlutoSky R1 with our
watchdog and hotspot. Nothing goes into the board's own flash. See README.md here.

usage: make-card.py FIRMWARE.zip KEY.pub HOTSPOT.toml FOLDER

FIRMWARE.zip is the maker's PlutoSky-7020_SD-card-firmware_v0.38.zip, KEY.pub the SSH key
that may log in, and FOLDER is new. Build the hotspot for the board first, see
../../README.md. An unpacked release has it already.
"""

import gzip
import hashlib
import io
import pathlib
import secrets
import struct
import subprocess
import sys
import zipfile
import zlib

HERE = pathlib.Path(__file__).resolve().parent
# From the maker's SHA256SUMS.txt of release v1.0. The second one is for boards that
# report "tuning failed".
FIRMWARE = {
    "76e39f675a47efa1fc34353ceb7a3ac5a1a974cc3acd5db22f28f94608b25588",
    "b402a5b2f68752c2e68e1773f809f08ca326b52edf94c52387c0108f6c013fda",
}
FILES = ["BOOT.bin", "devicetree.dtb", "uEnv.txt", "uImage", "uramdisk.image.gz"]
RAMDISK = "uramdisk.image.gz"
STORE = "/mnt/jffs2"  # where the card is on the board, as the flash is on a Pluto
HEADER = struct.Struct(">7I4B32s")  # U-Boot's uImage
DIR, FILE = 0o040000, 0o100000


def cpio(entries):
    """An archive for the kernel to unpack: (name, mode with type, contents)."""
    out = io.BytesIO()
    for number, (name, mode, data) in enumerate([*entries, ("TRAILER!!!", 0, b"")], 1):
        path = name.encode() + b"\0"
        links = 2 if mode & DIR else 1
        # Inode, mode, owner, group, links, time, size, 2 + 2 devices, name, checksum.
        fields = (number, mode, 0, 0, links, 0, len(data), 0, 0, 0, 0, len(path), 0)
        out.write(b"070701" + b"".join(b"%08X" % f for f in fields) + path)
        out.write(bytes(-out.tell() % 4) + data)
        out.write(bytes(-out.tell() % 4))
    return out.getvalue()


def with_archive(image, archive):
    """A RAM disk image with one more archive at its end. The kernel unpacks them in
    order, and a later file replaces an earlier one."""
    magic, _, time, size, load, entry, crc, *kind, name = HEADER.unpack_from(image)
    data = image[HEADER.size :]
    if magic != 0x27051956 or size != len(data) or crc != zlib.crc32(data):
        sys.exit(f"{RAMDISK} is damaged, or not what it was")
    data += bytes(-len(data) % 4) + gzip.compress(archive, mtime=0)
    fields = [time, len(data), load, entry, zlib.crc32(data), *kind, name]
    check = zlib.crc32(HEADER.pack(magic, 0, *fields))
    return HEADER.pack(magic, check, *fields) + data


def overlay(key, password_hash):
    """What is added to the maker's system, or replaces a part of it."""

    def ours(name, path=HERE / "card"):
        return (path / name).read_bytes()

    shadow = f"root:{password_hash}:::::::\n"
    for user in "daemon bin sys sync mail www-data operator nobody avahi dbus".split():
        shadow += f"{user}:*:::::::\n"
    fstab = """proc /proc proc defaults 0 0
devpts /dev/pts devpts defaults,gid=5,mode=620 0 0
tmpfs /dev/shm tmpfs mode=0777 0 0
tmpfs /tmp tmpfs mode=1777 0 0
tmpfs /run tmpfs mode=0755,nosuid,nodev 0 0
sysfs /sys sysfs defaults 0 0
"""
    program, secret, plain = FILE | 0o755, FILE | 0o600, FILE | 0o644
    settings, refuse = ours("settings.sh"), ours("refuse.sh")
    return [
        ("etc/fstab", plain, fstab.encode()),  # the maker's also mounts the flash
        ("etc/hostname", plain, b"m17-r1\n"),
        ("etc/shadow", secret, shadow.encode()),
        ("etc/default", DIR | 0o755, b""),
        ("etc/default/dropbear", plain, b"DROPBEAR_ARGS=-s\n"),  # keys only
        ("root/.ssh", DIR | 0o700, b""),
        ("root/.ssh/authorized_keys", secret, key.encode()),
        ("etc/init.d/S03card", program, ours("S03card.sh")),
        ("etc/init.d/S22keys", program, ours("S22keys.sh")),
        ("etc/init.d/S24closed", program, ours("S24closed.sh")),
        ("etc/init.d/S41network", program, ours("S41network.sh")),
        ("usr/sbin/tx-watchdog.sh", program, ours("tx-watchdog.sh", HERE.parent)),
        ("usr/sbin/fw_printenv", program, settings),
        ("usr/sbin/fw_setenv", program, settings),
        ("usr/sbin/device_format_jffs2", program, refuse),
        ("sbin/update.sh", program, refuse),
        ("sbin/update_frm.sh", program, refuse),
        ("sbin/update_from_github.sh", program, refuse),
    ]


def programs(built, config):
    """The part of the card that install-watchdog.sh and install-hotspot.sh update."""
    # The same options as in install-hotspot.sh.
    options = ["--lzma2=preset=9e,lc=1,lp=2,pb=2", "-c"]
    packed = subprocess.run(["xz", *options, built], check=True, stdout=subprocess.PIPE)
    autorun = f"""while :; do {STORE}/tx-watchdog.sh; sleep 1; done </dev/null >/dev/null 2>&1 &
sh {STORE}/hotspot.sh start
"""
    return {
        "autorun.sh": autorun.encode(),
        "tx-watchdog.sh": (HERE.parent / "tx-watchdog.sh").read_bytes(),
        "hotspot.sh": (HERE.parent / "hotspot.sh").read_bytes(),
        "hotspot.xz": packed.stdout,
        "hotspot.toml": config,
        "settings.txt": (HERE / "card/settings.txt").read_bytes(),
    }


def main(firmware, key, config, folder):
    data = pathlib.Path(firmware).read_bytes()
    if hashlib.sha256(data).hexdigest() not in FIRMWARE:
        sys.exit(f"{firmware} is not the maker's v0.38 for memory cards: wrong checksum")
    key = pathlib.Path(key).read_text().strip() + "\n"
    if key.count("\n") != 1 or not key.startswith(("ssh-", "ecdsa-", "sk-")):
        sys.exit("the key must be one public key, such as ~/.ssh/id_ed25519.pub")
    config = pathlib.Path(config).read_bytes()
    if b'\nuri = "local:"' not in b"\n" + config:
        sys.exit('the configuration needs uri = "local:" to run on the board')
    root = HERE.parent.parent
    built = root / "target/armv7-unknown-linux-gnueabihf/release/hotspot"
    if (root / "hotspot").is_file():
        built = root / "hotspot"
    if not built.is_file():
        sys.exit(f"{built} is missing. Build it first: "
                 "ci/check.sh cross armv7-unknown-linux-gnueabihf.2.25")

    password = secrets.token_hex(8)
    hashed = subprocess.run(["openssl", "passwd", "-6", "-stdin"], check=True,
                            input=password, capture_output=True, text=True).stdout.strip()
    with zipfile.ZipFile(io.BytesIO(data)) as z:
        inside = {pathlib.PurePath(n).name: n for n in z.namelist()}
        card = {name: z.read(inside[name]) for name in FILES}
    card[RAMDISK] = with_archive(card[RAMDISK], cpio(overlay(key, hashed)))
    card.update(programs(built, config))

    folder = pathlib.Path(folder)
    folder.mkdir(mode=0o700)
    for name, contents in card.items():
        (folder / name).write_bytes(contents)
    lines = [f"{hashlib.md5(contents).hexdigest()}  {name}\n" for name, contents in card.items()]
    (folder / "sums").write_text("".join(lines))
    print(f"{folder} is ready. Copy what is in it to an empty card with FAT32.")
    print(f"Password of root on the DEBUG socket, shown only now: {password}")


if __name__ == "__main__":
    if len(sys.argv) != 5:
        sys.exit(__doc__)
    main(*sys.argv[1:])
