#!/usr/bin/env python3
"""Tests of release.sh, draft.sh and links.py that need no build and no network. What only
a complete run can show, release.sh checks itself."""

import os
import shutil
import subprocess
import sys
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
