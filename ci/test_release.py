#!/usr/bin/env python3
"""Tests of release.sh, draft.sh, try-release.sh and links.py that need no build and no
network. What only a complete run can show, release.sh checks itself."""

import hashlib
import io
import json
import os
import shutil
import subprocess
import sys
import tarfile
import tempfile
import unittest
from pathlib import Path
from unittest import mock

sys.dont_write_bytecode = True
import links  # noqa: E402

CI = Path(__file__).resolve().parent
GH = """#!/bin/sh
if [ "$1" = api ]; then echo "$KNOWN"; exit "$API"; fi
printf '%s\\n' "$@" >"$SAID"
"""
WEB = "https://example.org/blob/v1"


def run(*command, **environment):
    done = subprocess.run(command, env=os.environ | environment, text=True,
                          stdout=subprocess.PIPE, stderr=subprocess.STDOUT)
    return done.returncode, done.stdout


class Versions(unittest.TestCase):
    def refusal(self, version):
        # The output folder cannot be made, in case release.sh goes on.
        return run(CI / "release.sh", version, __file__)

    def test_only_versions_of_a_release(self):
        cargo = (CI.parent / "Cargo.toml").read_text().split('\nversion = "')[1].split('"')[0]
        for version in ["99.0.0", "99.0.10", "99.0.0-alpha.1", "99.0.0-beta.12", "99.0.0-rc.1"]:
            self.assertEqual(self.refusal(version),
                             (1, f"release.sh: Cargo.toml has version {cargo}\n"))
        for version in [
                "99.0.0-dev", "99.0.0-dev.1", "99.0.0-alpha.1-dev", "99.0.0-gamma.1",
                "99.0.0-Alpha.1", "99.0.0-RC.1", "99.0.0-alpha.1.2", "99.0.0-alpha.1-beta.1",
                "99.0.0-alpha.1alpha.1", "99.0.0-alpha", "99.0.0-alpha.0", "99.0.0-alpha.01",
                "99.0.0-1", "99.0.0-dry-run", "99.0.0-", "99.0.0+1", "99.0", "99.0.0.0",
                "099.0.0", "v99.0.0", "x99.0.0", "99x0.0", "99.0.0 "]:
            self.assertEqual(self.refusal(version),
                             (1, f"release.sh: {version} is not the version of a release\n"))


class Draft(unittest.TestCase):
    def draft(self, tag, known="", api=0):
        """The exit code of draft.sh, and what it told `gh` to create."""
        with tempfile.TemporaryDirectory() as folder:
            folder = Path(folder)
            (folder / "gh").write_text(GH)
            (folder / "gh").chmod(0o755)
            for name in ["notes.md", "SHA256SUMS", "m17-hotspot-1.tar.xz"]:
                (folder / name).touch()
            code, _ = run(CI / "draft.sh", tag, folder, KNOWN=known, API=str(api),
                          SAID=str(folder / "said"), GH_REPO="a/b",
                          PATH=f"{folder}:{os.environ['PATH']}")
            said = folder / "said"
            text = said.read_text().replace(f"{folder}/", "") if said.exists() else ""
            return code, text.split("\n")[:-1]

    def test_only_a_hyphen_makes_a_pre_release(self):
        for tag, preview in [("v0.1.0", "false"), ("v0.1.0-alpha.1", "true"),
                             ("v1.2.3-rc.1", "true")]:
            # Another tag that contains this one is no obstacle.
            self.assertEqual(self.draft(tag, known=f"{tag}0\nx{tag}"), (0, [
                "release", "create", tag, "--draft", f"--prerelease={preview}", "--verify-tag",
                "--title", tag, "--notes-file", "notes.md", "SHA256SUMS",
                "m17-hotspot-1.tar.xz"]))

    def test_no_second_draft(self):
        self.assertEqual(self.draft("v0.1.0", known="v0.2.0\nv0.1.0"), (1, []))
        # Nor if GitHub does not say what there is.
        self.assertEqual(self.draft("v0.1.0", api=1), (1, []))


# The programs of a made-up release, and the tools that look at them.
HOTSPOT = """#!/bin/sh
off='transmitter: off, it needs enabled = true under [transmit] and also --transmit'
case "$*" in
--version) echo hotspot 1.2.3 ;;
*--check)
    echo "$1 is fine"
    echo "W1AW on 441.1500 MHz, radio at $(sed -n 's/^uri = "\\(.*\\)"/\\1/p' "$1")"
    echo "$off"
    ;;
*)
    echo "$off"
    echo "recording: playing $3, not listening to a radio"
    echo 'RF: N0CALL -> @ALL'
    echo 'RF: end, 0.8 s, 0 of 20 frames lost'
    echo 'recording: finished'
    ;;
esac
# END
"""
READELF = """#!/bin/sh
case "$*" in *"$NEWER") GLIBC=2.40 ;; esac
echo '  Machine:                           ARM'
echo '      [Requesting program interpreter: /lib/ld-linux-armhf.so.3]'
echo ' 0x00000001 (NEEDED)                     Shared library: [libc.so.6]'
echo "  000:   0 (*local*)       2 (GLIBC_2.4)   3 (GLIBC_$GLIBC)"
"""
SIGNER = """#!/bin/sh
case "$*" in
*--help) [ "$GH_IS" = old ] || echo ' --source-ref' ;;
auth*) [ "$GH_IS" != nobody ] ;;
attestation*) echo "$@" >>"$SAID"; exit "$SIGNED" ;;
esac
"""
THIRD_PARTY = """# Parts

In the programs:

| Crates | Licence |
|---|---|
| here | MIT |
| there (not in the Pluto's program) | MIT |

Used only while building
"""


class TryRelease(unittest.TestCase):
    """Of a small made-up release, whole or with one thing wrong."""

    NAME = "m17-hotspot-1.2.3"

    def setUp(self):
        folder = tempfile.TemporaryDirectory()
        self.addCleanup(folder.cleanup)
        self.tools, self.files = Path(folder.name, "tools"), Path(folder.name, "files")
        self.said = Path(folder.name, "said")
        self.tools.mkdir()
        self.files.mkdir()
        for tool, text in [("readelf", READELF), ("gh", SIGNER)]:
            (self.tools / tool).write_text(text)
            (self.tools / tool).chmod(0o755)
        texts = {name: name for name in [
            "CHANGELOG.md", "docs/page.md", "device/README.md", "device/tx-watchdog.sh",
            "device/install-watchdog.sh"]}
        texts |= {"LICENSE": "GNU GENERAL PUBLIC LICENSE", "THIRD-PARTY.md": THIRD_PARTY,
                  "README.md": "[x](docs/page.md)",
                  "hotspot.example.toml": 'callsign = ""\nuri = "ip:192.168.2.1"\n'}
        # A link to what an archive lacks leads to GitHub there.
        web = "https://github.com/jim-wyatt/m17-pluto/blob/v1.2.3/ROADMAP.md"
        packed = texts | {"README.md": f"[x](docs/page.md) [y]({web})"}
        texts |= {"README.md": "[x](docs/page.md) [y](ROADMAP.md)", "ROADMAP.md": "x"}
        arm = {"device/hotspot.sh": "x", "device/r1/make-card.py": "x",
               "device/sx1255-watchdog.service": "x", "device/init.d/keep.sh": "x"}
        readme = "Read README.md, docs/page.md and `hotspot.example.toml`.\n"
        licences = {f"licences/{name}": "x" for name in [
            "rust-standard-library.html", "libm17.txt", "here-1.0.0/LICENSE"]}
        self.trees = {
            "source": texts | arm | {
                "Cargo.lock": 'name = "here"\nversion = "1.0.0"\nchecksum = "0"\n',
                "rust-toolchain.toml": "x", ".cargo/config.toml": 'directory = "vendor"\n',
                "vendor/here-1.0.0/.cargo-checksum.json": "{}",
                "vendor/there-2.0.0/.cargo-checksum.json": "{}",
                "crates/m17-sys/libm17/LICENSE": "x", "crates/iio/libiio/COPYING.txt": "x",
                "crates/m17-radio/tests/data/jancona_voice_125k.cs16": "x"},
            "x86_64": packed | licences | {
                "README.txt": readme, "hotspot": HOTSPOT, "recording.cs16": "x",
                "m17-tunnel": "#!/bin/sh\necho 'usage: m17-tunnel REFLECTOR'\nexit 1\n",
                "licences/there-2.0.0/LICENSE": "x"},
            "armv7": packed | arm | licences | {
                "README.txt": readme, "hotspot": "x", "sx1255-watchdog": "x"} | {
                f"licences/{name}": "x" for name in [
                    "libiio.txt", "libiio-mit.txt", "zig/LICENSE", "zig/libunwind.txt",
                    "zig/glibc.txt"]},
        }

    def pack(self, *odd):
        """Writes the files of the release. `odd` are more members of the x86_64 archive."""
        for arch, tree in self.trees.items():
            with tarfile.open(self.files / f"{self.NAME}-{arch}.tar.xz", "w:xz", preset=0) as tar:
                for path, text in tree.items():
                    member = tarfile.TarInfo(f"{self.NAME}-{arch}/{path}")
                    member.size, member.mode = len(text.encode()), 0o755
                    tar.addfile(member, io.BytesIO(text.encode()))
                for member in odd if arch == "x86_64" else ():
                    tar.addfile(member)
        (self.files / f"{self.NAME}.cdx.json").write_text(json.dumps({"components": [
            {"name": "here", "version": "1.0.0"},
            {"name": "there", "version": "2.0.0", "properties": [
                {"name": "m17-pluto:target", "value": "x86_64-unknown-linux-gnu"}]}]}))
        (self.files / "SHA256SUMS").write_text("".join(
            f"{hashlib.sha256(file.read_bytes()).hexdigest()}  {file.name}\n"
            for file in sorted(self.files.glob("m17-*"))))

    def attempt(self, *options, glibc="2.25", newer="none", signed=0, gh=""):
        """The exit code, and the lines of the table that do not say "passed"."""
        code, said = run(CI / "try-release.sh", *options, self.files, GLIBC=glibc, NEWER=newer,
                         SIGNED=str(signed), GH_IS=gh, SAID=str(self.said), QEMU_LD_PREFIX=str(self.tools),
                         PATH=f"{self.tools}:{os.environ['PATH']}")
        lines = said.splitlines()
        self.assertTrue([line for line in lines if line.startswith("passed ")] or code, said)
        return code, [line for line in lines if line.startswith("FAILED ")], said

    def assert_refused(self, words, *options, **settings):
        code, wrong, said = self.attempt(*options, **settings)
        self.assertEqual((code, len(wrong)), (1, 1), said)
        self.assertIn(words, wrong[0])

    def test_a_whole_release(self):
        self.pack()
        (self.files / "notes.md").touch()
        code, wrong, said = self.attempt()
        self.assertEqual((code, wrong), (0, []), said)
        for what in ["signatures were NOT checked: no --tag", "armv7 program: it was NOT run",
                     "source archive: whether it builds"]:
            self.assertIn(f"not checked  {what}", said)

    def test_signatures(self):
        self.pack()
        self.assert_refused("intoto.jsonl is missing", "--tag", "v1.2.3")
        (self.files / f"{self.NAME}.intoto.jsonl").touch()
        code, _, said = self.attempt("--tag", "v1.2.3")
        self.assertEqual(code, 0, said)
        self.assertIn("passed       signatures: every file, for v1.2.3", said)
        asked = self.said.read_text().splitlines()
        # Four files, each in two ways, and the list of parts for two archives.
        self.assertEqual(len(asked), 10)
        for line in asked:
            self.assertIn(f"verify ./{self.NAME}", line)
            self.assertIn("--repo jim-wyatt/m17-pluto --source-ref refs/tags/v1.2.3", line)
        code, wrong, said = self.attempt("--tag", "v1.2.3", signed=1)
        self.assertEqual((code, len(wrong)), (1, 10), said)
        # Such files are not even unpacked.
        self.assertNotIn("archive: ", said)

    def test_a_tag_needs_a_look_at_the_signatures(self):
        self.pack()
        (self.files / f"{self.NAME}.intoto.jsonl").touch()
        for gh, words in [("old", "gh is too old"), ("nobody", "gh has no login")]:
            code, wrong, said = self.attempt("--tag", "v1.2.3", gh=gh)
            self.assertEqual((code, len(wrong)), (1, 1), said)
            self.assertIn(words, wrong[0])
            self.assertNotIn("archive: ", said)

    def test_names_that_look_like_options(self):
        self.pack()
        (self.files / f"{self.NAME}.intoto.jsonl").touch()
        (self.files / "--owner=somebody").touch()
        with open(self.files / "SHA256SUMS", "a") as sums:
            sums.write(f"{hashlib.sha256().hexdigest()}  --owner=somebody\n")
        self.assert_refused("should not be in SHA256SUMS", "--tag", "v1.2.3")
        self.assertFalse(self.said.exists())

    def test_a_program_that_crashes_after_its_last_line(self):
        whole = HOTSPOT
        for when, words in [("--version", "--version does not say"),
                            ("--check", "--check does not accept"),
                            ("--iq", "does not decode")]:
            self.trees["x86_64"]["hotspot"] = whole.replace(
                "# END", f'case "$*" in *{when}*) kill -SEGV $$ ;; esac')
            self.pack()
            self.assert_refused(words)
        self.trees["x86_64"]["hotspot"] = whole
        tunnel = self.trees["x86_64"]["m17-tunnel"]
        self.trees["x86_64"]["m17-tunnel"] = tunnel.replace("exit 1", "kill -SEGV $$")
        self.pack()
        self.assert_refused("m17-tunnel does not start")

    def test_an_archive_without_its_folder(self):
        whole = self.trees
        for arch in whole:
            self.trees = whole | {arch: {}}
            self.pack()
            self.assert_refused(f"{arch} archive: has no folder {self.NAME}-{arch}")

    def test_documents_that_are_not_those_of_the_source(self):
        whole = self.trees["x86_64"]["README.md"]
        for text in [whole + " more", whole.replace("[y]", "[z]")]:
            self.trees["x86_64"]["README.md"] = text
            self.pack()
            self.assert_refused("x86_64 archive: not as in the source: README.md")

    def test_a_changed_byte(self):
        self.pack()
        with open(self.files / f"{self.NAME}-armv7.tar.xz", "r+b") as archive:
            archive.seek(100)
            byte = archive.read(1)[0]
            archive.seek(100)
            archive.write(bytes([byte ^ 1]))
        self.assert_refused("a file is damaged or missing")

    def test_what_is_not_listed_or_not_there(self):
        self.pack()
        (self.files / "more.txt").touch()
        self.assert_refused("not in SHA256SUMS: more.txt")
        (self.files / "more.txt").unlink()
        (self.files / f"{self.NAME}-armv7.tar.xz").unlink()
        self.assert_refused("a file is damaged or missing")
        # Nor if the checksums do not know it either.
        sums = (self.files / "SHA256SUMS").read_text().splitlines(keepends=True)
        (self.files / "SHA256SUMS").write_text("".join(s for s in sums if "armv7" not in s))
        self.assert_refused(f"does not list {self.NAME}-armv7.tar.xz")

    def test_another_version(self):
        self.pack()
        (self.files / f"{self.NAME}.intoto.jsonl").touch()
        self.assert_refused("they are of 1.2.3, not v1.2.4", "--tag", "v1.2.4")
        self.trees["x86_64"]["hotspot"] = HOTSPOT.replace("1.2.3", "1.2.2")
        self.pack()
        self.assert_refused("--version does not say 1.2.3")

    def test_what_an_archive_lacks_or_has_too_much(self):
        whole = self.trees
        for arch, path, text, words in [
                ("x86_64", "licences/there-2.0.0/LICENSE", None, "licence text: licences/there-2.0.0"),
                ("armv7", "licences/zig/glibc.txt", None, "licence text: licences/zig/glibc.txt"),
                ("armv7", "device/hotspot.sh", None, "missing: device/hotspot.sh"),
                ("armv7", "device/init.d/keep.sh", None, "missing: device/init.d/keep.sh"),
                ("armv7", "sx1255-watchdog", None, "missing: sx1255-watchdog"),
                ("armv7", "device/hotspot.sh", "y", "not as in the source: device/hotspot.sh"),
                ("x86_64", "more", "x", "should not be there: more"),
                ("x86_64", "README.txt", "See docs/no.md.", "README.txt: docs/no.md"),
                ("x86_64", "README.md", "[x](no.md)", "./README.md: no.md"),
                ("armv7", "hotspot", "/home/" + "me/x", "folder is named in: ./hotspot"),
                ("source", "vendor/here-1.0.0/.cargo-checksum.json", None, "vendor/here-1.0.0")]:
            self.trees = {name: dict(tree) for name, tree in whole.items()}
            if text is None:
                del self.trees[arch][path]
            else:
                self.trees[arch][path] = text
            self.pack()
            code, wrong, said = self.attempt()
            self.assertEqual(code, 1, said)
            self.assertIn(words, "\n".join(wrong))

    def test_members_that_lead_elsewhere(self):
        for path, kind in [("../x", tarfile.REGTYPE), ("/x", tarfile.REGTYPE),
                           (f"{self.NAME}-x86_64/../../x", tarfile.REGTYPE),
                           (f"{self.NAME}-x86_64/x", tarfile.SYMTYPE),
                           (f"{self.NAME}-x86_64/x", tarfile.LNKTYPE),
                           (f"{self.NAME}-x86_64/x", tarfile.CHRTYPE),
                           (f"{self.NAME}-x86_64/x", tarfile.FIFOTYPE)]:
            member = tarfile.TarInfo(path)
            member.type, member.linkname = kind, "/etc/passwd"
            self.pack(member)
            self.assert_refused("x86_64 archive: n")

    def test_a_glibc_that_is_too_new(self):
        self.pack()
        self.assert_refused("hotspot needs glibc 2.40, not 2.25", glibc="2.40")
        self.assert_refused("sx1255-watchdog needs glibc 2.40, not 2.25", newer="sx1255-watchdog")


class Links(unittest.TestCase):
    def convert(self, text):
        """What becomes of docs/page.md in a folder that has it and docs/here.md."""
        with tempfile.TemporaryDirectory() as folder:
            repository, packed = Path(folder, "repository"), Path(folder, "packed")
            files = ["docs/page.md", "docs/here.md", "docs/a|b&c.md", "docs/a.md", "far/away.md"]
            for file in files:
                (repository / file).parent.mkdir(parents=True, exist_ok=True)
                (repository / file).write_text("# Some `code` here\n")
            (packed / "docs").mkdir(parents=True)
            (packed / "docs/here.md").write_text("")
            page = packed / "docs/page.md"
            page.write_text(text)
            with mock.patch.object(links, "ROOT", repository), \
                    mock.patch.object(links, "in_repository", lambda: (set(files), {"docs", "far"})):
                wrong = links.convert(packed, WEB)
            return page.read_text(), wrong

    def test_moves_what_is_not_there(self):
        for before, after in [
                ("[x](a.md) [y](a.md)", f"[x]({WEB}/docs/a.md) [y]({WEB}/docs/a.md)"),
                ("[`x`](../far/away.md#some-code-here)", f"[`x`]({WEB}/far/away.md#some-code-here)"),
                ("![x](a|b&c.md)", f"![x]({WEB}/docs/a%7Cb%26c.md)"),
                ("[x](../far)", "[x](https://example.org/tree/v1/far)")]:
            self.assertEqual(self.convert(before), (after, []))

    def test_leaves_the_rest(self):
        for text in ["[x](here.md#some-code-here)", "# A\n[x](#a)", "[x](https://example.org/a.md)",
                     "`[x](a.md)`", "``a ` [x](no.md)``", "```sh\n[x](no.md)\n```\n",
                     "- a\n  ```\n  [x]: no\n  ```\n", "- [ ] a [b] (c)"]:
            self.assertEqual(self.convert(text), (text, []))

    def test_refuses_what_it_does_not_know(self):
        for text in ["[x](no.md)", "[x](axmd)", "[x](../../out.md)", "[x](/docs/a.md)",
                     "[x](a.md#no)", "[x](#no)", '[x](a.md "title")', "[x](<a.md>)", "[x](a(1).md)",
                     "[x](ftp://example.org)", "[x]: a.md", "[x][y]", '<a href="a.md">x</a>',
                     "    [x](a.md)"]:
            after, wrong = self.convert(text)
            self.assertEqual((after, len(wrong)), (text, 1), text)

    def test_licences_are_not_ours(self):
        with tempfile.TemporaryDirectory() as folder:
            licence = Path(folder, "licences/crate/LICENSE.md")
            licence.parent.mkdir(parents=True)
            licence.write_text("[x](no.md)")
            self.assertEqual(links.convert(Path(folder), WEB), [])

    def test_the_documents_of_the_repository(self):
        """All of them, so also those of an archive, with their headings."""
        with tempfile.TemporaryDirectory() as folder:
            for name in links.in_repository()[0]:
                if name.endswith(".md"):
                    Path(folder, name).parent.mkdir(parents=True, exist_ok=True)
                    shutil.copy(links.ROOT / name, Path(folder, name))
            self.assertEqual(links.convert(Path(folder), WEB), [])


if __name__ == "__main__":
    unittest.main()
