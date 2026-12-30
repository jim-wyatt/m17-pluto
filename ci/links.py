#!/usr/bin/env python3
"""Make the links in the Markdown files of FOLDER work without the repository.

usage: links.py FOLDER URL

FOLDER is laid out like the repository, but need not have all of it. A link to a file
that only the repository has goes to URL, as in URL/blob/main becomes
URL/blob/main/ROADMAP.md. Links to other files and the text in code stay as they are.
licences/ is left alone, as those texts are not ours.

A link that leads nowhere, or is written in a way this does not know, is an error.
"""

import functools
import os
import re
import subprocess
import sys
import urllib.parse
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
sys.dont_write_bytecode = True
sys.path.insert(0, str(ROOT / "site"))
import build  # noqa: E402

# Code first, so that a link in it is not seen as one.
PARTS = re.compile(
    r"""(?P<fence>^[ ]*(?P<marks>```+|~~~+).*?(?:^[ ]*(?P=marks)[ ]*$|\Z))
      | (?P<code>(?<!`)(?P<ticks>`+)(?!`)(?:(?!\n[ ]*\n).)+?(?<!`)(?P=ticks)(?!`))
      | \]\((?P<target>[^)]*)\)
      | (?P<unknown>^[ ]{0,3}\[[^\]]+\]:      # [name]: target
          | \]\[                              # [text][name]
          | <[^>]*\b(?:href|src)[ ]*=)""",
    re.MULTILINE | re.DOTALL | re.VERBOSE,
)


@functools.cache
def in_repository():
    """The files that git knows, and their folders. Those of submodules are not here."""
    listed = subprocess.check_output(["git", "ls-files", "-z"], cwd=ROOT, text=True)
    files = set(listed.split("\0")) - {""}
    return files, {str(up) for file in files for up in Path(file).parents} - {"."}


def move(target, page, folder, url):
    """The new target of a link in `page`, or the same one."""
    if re.match(r"(https?://|mailto:)\S+$", target):
        return target
    if not re.fullmatch(r"[^\s()<>\"'\\?:`]+", target):
        raise ValueError("written in a way that links.py does not know")
    written, _, anchor = target.partition("#")
    here = page.relative_to(folder)
    path = os.path.normpath(here.parent / urllib.parse.unquote(written)) if written else str(here)
    files, folders = in_repository()
    if written and path not in files and path not in folders:
        raise ValueError("no such file in the repository")
    if anchor:
        whole = ROOT / path if written else page
        if whole.suffix != ".md" or anchor not in build.slugs(whole):
            raise ValueError("no such heading")
    if (folder / path).exists():
        return target
    kind = url.replace("/blob/", "/tree/", 1) if path in folders else url
    return f"{kind}/{urllib.parse.quote(path)}" + (f"#{anchor}" if anchor else "")


def convert(folder, url):
    """Changes the files, and returns what is wrong."""
    wrong = []
    for page in sorted(folder.rglob("*.md")):
        if page.relative_to(folder).parts[0] == "licences":
            continue
        text = page.read_text(encoding="utf-8")

        def replace(match):
            if match["fence"] or match["code"]:
                return match[0]
            try:
                if match["target"] is None:
                    raise ValueError("written in a way that links.py does not know")
                line = text[text.rfind("\n", 0, match.start()) + 1:match.start()]
                if re.match(r"(    |\t)", line):
                    raise ValueError("indented like code")
                return f"]({move(match['target'], page, folder, url)})"
            except ValueError as problem:
                line = text.count("\n", 0, match.start()) + 1
                wrong.append(f"{page.relative_to(folder)}:{line}: {match[0]!r}: {problem}")
                return match[0]

        new = PARTS.sub(replace, text)
        if new != text:
            page.write_text(new, encoding="utf-8")
    return wrong


if __name__ == "__main__":
    if len(sys.argv) != 3:
        sys.exit("usage: links.py FOLDER URL")
    problems = convert(Path(sys.argv[1]).resolve(), sys.argv[2])
    if problems:
        sys.exit("\n".join(f"links.py: {problem}" for problem in problems))
