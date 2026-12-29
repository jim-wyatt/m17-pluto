#!/usr/bin/env python3
"""Tests of make-card.py and of the settings on the card, without the maker's files."""

import contextlib
import gzip
import hashlib
import importlib.util
import io
import pathlib
import subprocess
import tempfile
import unittest
import zipfile
import zlib

HERE = pathlib.Path(__file__).resolve().parent
spec = importlib.util.spec_from_file_location("make_card", HERE / "make-card.py")
make_card = importlib.util.module_from_spec(spec)
spec.loader.exec_module(make_card)

KEY = "ssh-ed25519 AAAA test"


def image(data):
    fields = [1, len(data), 0, 0, zlib.crc32(data), 5, 2, 3, 1, b""]
    check = zlib.crc32(make_card.HEADER.pack(0x27051956, 0, *fields))
    return make_card.HEADER.pack(0x27051956, check, *fields) + data


def unpack(archive):
    """Like the kernel: name to mode and contents, of one archive after the other."""
    files, at = {}, 0
    while at < len(archive):
        assert archive[at : at + 6] == b"070701", at
        field = [int(archive[at + 6 + 8 * i : at + 14 + 8 * i], 16) for i in range(13)]
        name = archive[at + 110 : at + 109 + field[11]].decode()
        at += -(-(110 + field[11]) // 4) * 4
        assert (field[2], field[3]) == (0, 0)
        if name != "TRAILER!!!":
            files[name] = (field[1], archive[at : at + field[6]])
        at += -(-field[6] // 4) * 4
    return files


class Card(unittest.TestCase):
    def setUp(self):
        folder = tempfile.TemporaryDirectory()
        self.addCleanup(folder.cleanup)
        self.dir = pathlib.Path(folder.name)
        self.base = make_card.cpio([("etc/hostname", make_card.FILE | 0o644, b"pluto\n")])
        self.pack(image(gzip.compress(self.base)))
        self.write("key.pub", KEY + "\n")
        self.write("hotspot.toml", 'callsign = "AB1CD"\n[radio]\nuri = "local:"\n')
        self.addCleanup(setattr, make_card, "HERE", make_card.HERE)
        # As in an unpacked release, with the program two folders up.
        (self.dir / "device").mkdir()
        (self.dir / "device/r1").symlink_to(HERE)
        for name in ("tx-watchdog.sh", "hotspot.sh"):
            (self.dir / "device" / name).symlink_to(HERE.parent / name)
        make_card.HERE = self.dir / "device/r1"
        self.write("hotspot", "program")

    def write(self, name, text):
        (self.dir / name).write_text(text)

    def pack(self, ramdisk):
        with zipfile.ZipFile(self.dir / "firmware.zip", "w") as z:
            for name in make_card.FILES:
                z.writestr("folder/" + name, ramdisk if name == make_card.RAMDISK else name)
        digest = hashlib.sha256((self.dir / "firmware.zip").read_bytes()).hexdigest()
        self.addCleanup(setattr, make_card, "FIRMWARE", make_card.FIRMWARE)
        make_card.FIRMWARE = {digest}

    def make(self):
        names = ("firmware.zip", "key.pub", "hotspot.toml", "card")
        out = io.StringIO()
        with contextlib.redirect_stdout(out):
            make_card.main(*(self.dir / n for n in names))
        return self.dir / "card", out.getvalue()

    def refuses(self, why):
        with self.assertRaisesRegex(SystemExit, why):
            self.make()
        self.assertFalse((self.dir / "card").exists())

    def test_the_card(self):
        card, out = self.make()
        self.assertEqual(card.stat().st_mode & 0o777, 0o700)
        ramdisk = (card / make_card.RAMDISK).read_bytes()
        _, check, _, size, _, _, crc, *_ = make_card.HEADER.unpack_from(ramdisk)
        header, data = bytearray(ramdisk[:64]), ramdisk[64:]
        header[4:8] = bytes(4)
        self.assertEqual((zlib.crc32(header), len(data), zlib.crc32(data)), (check, size, crc))

        files = unpack(gzip.decompress(data))
        self.assertEqual(files["etc/hostname"][1], b"m17-r1\n")
        self.assertEqual(files["root/.ssh/authorized_keys"], (0o100600, KEY.encode() + b"\n"))
        self.assertNotIn(b"mtd", files["etc/fstab"][1])
        self.assertIn(b"internal flash", files["sbin/update_from_github.sh"][1])
        password = out.split()[-1]
        shadow = files["etc/shadow"][1].decode()
        salt = shadow.split("$")[2]
        again = subprocess.run(["openssl", "passwd", "-6", "-salt", salt, "-stdin"], check=True,
                               input=password, capture_output=True, text=True).stdout.strip()
        self.assertTrue(shadow.startswith(f"root:{again}:"))
        self.assertNotIn(password, "".join(p.read_bytes().decode("latin-1") for p in card.iterdir()))

        autorun = (card / "autorun.sh").read_text()
        self.assertNotIn("--transmit", autorun)
        self.assertLess(autorun.index("tx-watchdog.sh"), autorun.index("hotspot.sh"))
        subprocess.run(["md5sum", "--quiet", "-c", "sums"], cwd=card, check=True)

    def test_what_it_refuses(self):
        self.write("key.pub", "-----BEGIN OPENSSH PRIVATE KEY-----\nAAAA\n")
        self.refuses("public key")
        self.write("key.pub", KEY)
        self.write("hotspot.toml", 'callsign = "AB1CD"\n')
        self.refuses("uri")
        self.write("hotspot.toml", 'uri = "local:"\n')
        damaged = bytearray(image(gzip.compress(self.base)))
        damaged[-1] ^= 1
        self.pack(bytes(damaged))
        self.refuses("damaged")
        make_card.FIRMWARE = {"0"}
        self.refuses("checksum")


class Settings(unittest.TestCase):
    TEXT = "# x = 1\r\n\nhostname = m17-r1\r\nipaddr_eth=10.0.0.2\nempty =\nlast = a = b"

    def ask(self, *args, text=TEXT):
        with tempfile.NamedTemporaryFile("w") as file:
            file.write(text)
            file.flush()
            done = subprocess.run(["sh", HERE / "card/settings.sh", *args], text=True,
                                  env={"SETTINGS": file.name, "PATH": "/usr/bin:/bin"},
                                  stdout=subprocess.PIPE)
        return done.returncode, done.stdout

    def test_settings(self):
        self.assertEqual(self.ask("-n", "hostname"), (0, "m17-r1\n"))
        self.assertEqual(self.ask("ipaddr_eth"), (0, "ipaddr_eth=10.0.0.2\n"))
        self.assertEqual(self.ask("-n", "last"), (0, "a = b\n"))
        for missing in ("x", "empty", "host"):
            self.assertEqual(self.ask("-n", missing), (1, ""))
        self.assertEqual(self.ask("-n", "hostname", text=""), (1, ""))
        self.assertEqual(self.ask()[1].splitlines()[-1], "last=a = b")


unittest.main()
