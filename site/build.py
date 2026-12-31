#!/usr/bin/env python3
"""Build the website from site/, and check it.

usage: build.py [--draft] [OUT]

OUT is target/site by default. The Python standard library is all it needs.

A page is site/pages/NAME.html: a title comment, a description comment, then the
content of <main>. In it, `<!-- readme: NAME -->` is a marked part of README.md,
`<!-- doc: PAGE -->` is a whole Markdown file, see DOCS, but for its title,
`<!-- diagram: NAME -->` is site/diagrams/NAME.svg, `{{repo}}/PATH#ANCHOR` is a
file on GitHub and `{{version}}` is the version in Cargo.toml.

Any problem is reported with its file and line, and nothing is written. With
--draft, a page or diagram that does not exist yet is only reported.
"""

import html
import re
import shutil
import sys
import tomllib
import xml.etree.ElementTree as ET
from html.parser import HTMLParser
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
SITE = ROOT / "site"
REPO = "https://github.com/jim-wyatt/m17-pluto"
BASE = "/m17-pluto/"  # where GitHub Pages serves the site
HOME = "https://jim-wyatt.github.io" + BASE

# Page, and its name in the navigation (None: not in it).
PAGES = [
    ("index", "Home"),
    ("start", "Get started"),
    ("status", "Status"),
    ("roadmap", "Roadmap"),
    ("features", "M17 features"),
    ("chain", "How it works"),
    ("fpga", "FPGA plan"),
    ("board", "Spin-off board"),
    ("contribute", "Contribute"),
    ("404", None),
]
# Page, and the Markdown file that it shows.
DOCS = {
    "roadmap": ROOT / "ROADMAP.md",
    "features": ROOT / "docs" / "features.md",
}
# Links in Markdown that lead to a page here instead of to GitHub.
HERE = {str(file.relative_to(ROOT)): f"{page}.html" for page, file in DOCS.items()} | {
    "README.md#status-and-limits": "status.html",
}
# A table cell with nothing but one of these gets its look, and so does the
# beginning of a list item, before a colon.
STATES = {"✓ Done": "done", "◐ Started": "started", "◇ Planned": "planned",
          "? Undecided": "undecided"}
# Output name, and the file it is copied from.
ASSETS = {
    "style.css": SITE / "style.css",
    "favicon.svg": SITE / "favicon.svg",
    "status-page.png": ROOT / "docs" / "status-page.png",
    "hardware/sdr-board.png": SITE / "hardware" / "sdr-board.png",
    "hardware/sdr-board-3d.html": SITE / "hardware" / "sdr-board-3d.html",
}
# The one page with scripts. It was made elsewhere and comes whole, so the rules for our
# pages do not hold for it. In their place the browser gets this policy: nothing from the
# network, and nothing to it.
POLICY = ("<meta http-equiv=\"Content-Security-Policy\" content=\"default-src 'none'; "
          "script-src 'unsafe-inline'; style-src 'unsafe-inline'; img-src data:; "
          "font-src data:; base-uri 'none'; form-action 'none'\">")
VOID = {"area", "br", "col", "embed", "hr", "img", "input", "link", "meta",
        "source", "track", "wbr"}
FORBIDDEN = {"script", "style", "iframe", "frame", "object", "embed", "base",
             "form", "foreignobject"}
ASSET_ATTRIBUTES = ("src", "srcset", "poster", "data", "xlink:href", "background")
# Marks an output folder as one that this script may empty.
MARKER = ".m17-site"

errors = []
missing = []


def error(path, line, message):
    errors.append(f"{path.relative_to(ROOT)}:{line}: {message}")


def read(path):
    try:
        return path.read_text(encoding="utf-8")
    except (OSError, UnicodeDecodeError) as problem:
        error(path, 1, f"cannot be read: {problem}")
        return ""


# Markdown files of the repository.

def slugs(path):
    """The anchors GitHub gives the headings of a Markdown file, and their lines."""
    found, counts, fence = {}, {}, False
    for place, line in enumerate(read(path).splitlines(), 1):
        if line.lstrip().startswith("```"):
            fence = not fence
        match = None if fence else re.match(r"#{1,6}\s+(.+?)\s*#*$", line)
        if not match:
            continue
        text = re.sub(r"\[([^\]]*)\]\([^)]*\)", r"\1", match[1])
        slug = re.sub(r"[^\w\- ]", "", text.lower()).replace(" ", "-")
        number = counts.get(slug, 0)
        counts[slug] = number + 1
        found[f"{slug}-{number}" if number else slug] = place
    return found


def repo_url(target, path, line):
    """The GitHub address of `/PATH#ANCHOR`, having checked that both exist."""
    name, _, anchor = target.strip("/").partition("#")
    file = (ROOT / name).resolve()
    if not name and not anchor:
        return REPO
    if not name or not file.is_relative_to(ROOT) or not file.exists():
        error(path, line, f"broken link: the repository has no file {name!r}")
    elif anchor and (file.suffix != ".md" or anchor not in slugs(file)):
        error(path, line, f"unknown anchor: {name} has no heading #{anchor}")
    kind = "tree" if file.is_dir() else "blob"
    return f"{REPO}/{kind}/main/{name}" + (f"#{anchor}" if anchor else "")


def address(target, path, line):
    """Where a link in the Markdown file `path` leads: to a page here, if it can."""
    if target.startswith(HOME):
        return target.removeprefix(HOME)
    if target.startswith("https://"):
        return target
    name, hash_, anchor = target.partition("#")
    file = (path.parent / name).resolve() if name else path
    if not file.is_relative_to(ROOT):
        return repo_url(target, path, line)
    name = str(file.relative_to(ROOT))
    here = HERE.get(name + hash_ + anchor)
    if not here and name in HERE:
        here = HERE[name] + hash_ + anchor
    return here or repo_url(name + hash_ + anchor, path, line)


def inline(text, path, line):
    """Markdown within a paragraph: code, bold and links."""
    codes = []

    def keep_code(match):
        codes.append(f"<code>{html.escape(match[1], quote=False)}</code>")
        return f"\0{len(codes) - 1}\0"

    def link(match):
        target = html.escape(address(match[2], path, line))
        return f'<a href="{target}">{match[1]}</a>'

    text = re.sub(r"`([^`]+)`", keep_code, text)
    if re.search(r"<|!\[|&\w+;|(?<!\w)_(?=\S)", text):
        error(path, line, "Markdown the website cannot show (HTML, image or _emphasis_)")
    text = html.escape(text, quote=False)
    text = re.sub(r"\[([^\[\]]+)\]\(([^()\s]+)\)", link, text)
    text = re.sub(r"\*\*(\S(?:.*?\S)?)\*\*", r"<strong>\1</strong>", text)
    if re.search(r"[*`\[\]]", re.sub(r"<[^>]*>", "", text)):
        error(path, line, "Markdown the website cannot show (emphasis or a bare bracket)")
    return re.sub(r"\0(\d+)\0", lambda match: codes[int(match[1])], text)


def state(name):
    return f'<span class="state {STATES[name]}">{name}</span>'


def entry(text, path, line):
    """A list item."""
    name, colon, rest = text.partition(": ")
    if colon and name in STATES:
        return f"{state(name)} {inline(rest, path, line)}"
    return inline(text, path, line)


def table(rows, path, first):
    """Narrow screens show each row as a block, where every cell needs its label.
    The roles are there because that takes them from a table in some browsers."""
    cells = [[cell.strip() for cell in row.strip().strip("|").split("|")] for row in rows]
    if len(rows) < 3 or not re.fullmatch(r"\|(-+\|)+", rows[1]) or len(set(map(len, cells))) != 1:
        error(path, first, "a table needs a header, a |---| line and rows of the same length")
        return ""
    head = "".join(f'<th scope="col" role="columnheader">{inline(cell, path, first)}</th>'
                   for cell in cells[0])
    body = []
    for number, row in enumerate(cells[2:], first + 2):
        out = f'<th scope="row" role="rowheader">{inline(row[0], path, number)}</th>'
        for label, cell in zip(cells[0][1:], row[1:]):
            text = state(cell) if cell in STATES else inline(cell, path, number)
            out += f'<td role="cell" data-label="{html.escape(label)}">{text}</td>'
        body.append(f'<tr role="row">{out}</tr>\n')
    return (f'<table class="doc" role="table">\n<thead role="rowgroup"><tr role="row">{head}</tr>'
            f'</thead>\n<tbody role="rowgroup">\n{"".join(body)}</tbody>\n</table>')


def markdown(lines, first, path, anchors=None):
    """Paragraphs and flat lists, and with `anchors` also headings and tables.
    Anything else is an error."""
    blocks, block = [], None  # block: (kind, line number, list of item texts)
    anchors = {place: slug for slug, place in (anchors or {}).items()}
    for number, line in enumerate(lines, first):
        if not line.strip():
            block = None
            continue
        item = re.match(r"(-|\d+\.) +(.*)", line)
        heading = re.match(r"(##|###) +(.+)", line)
        if anchors and heading:
            blocks.append((f"h{len(heading[1])}", number, [heading[2]]))
            block = None
        elif anchors and line.startswith("|"):
            if block is None or block[0] != "table":
                block = ("table", number, [])
                blocks.append(block)
            block[2].append(line)
        elif item:
            kind = "ul" if item[1] == "-" else "ol"
            if block is None or block[0] != kind:
                block = (kind, number, [])
                blocks.append(block)
            block[2].append(item[2])
        elif block and block[0] != "p" and re.match(r" {2,3}(?![-*+|>#]|\d+\.|```)\S", line):
            block[2][-1] += " " + line.strip()
        elif re.match(r"\s|#|>|\||```|[*+] |---|===", line) or (block and block[0] != "p"):
            error(path, number,
                  "Markdown the website cannot show (only paragraphs and flat lists)")
            block = None
        else:
            if block is None:
                block = ("p", number, [line.strip()])
                blocks.append(block)
            else:
                block[2][0] += " " + line.strip()
    out = []
    for kind, number, items in blocks:
        if kind == "p":
            out.append(f"<p>{inline(items[0], path, number)}</p>")
        elif kind == "table":
            out.append(table(items, path, number))
        elif kind[0] == "h":
            text = inline(items[0], path, number)
            out.append(f'<{kind} id="{anchors[number]}">{text}</{kind}>')
        else:
            entries = "".join(f"<li>{entry(item, path, number)}</li>\n" for item in items)
            out.append(f"<{kind}>\n{entries}</{kind}>")
    return "\n".join(out)


def readme_part(name, page, line):
    lines = read(ROOT / "README.md").splitlines()
    try:
        start = lines.index(f"<!-- site:{name} -->")
        end = lines.index(f"<!-- /site:{name} -->", start)
    except ValueError:
        error(page, line, f"missing marker: README.md has no <!-- site:{name} --> "
              f"... <!-- /site:{name} -->")
        return ""
    return markdown(lines[start + 1:end], start + 2, ROOT / "README.md")


def document(name, page, line):
    """All of a Markdown file but its title, which the page has."""
    if name not in DOCS:
        error(page, line, f"no Markdown file is given for {name!r} in site/build.py")
        return ""
    lines = read(DOCS[name]).splitlines()
    if not lines or not lines[0].startswith("# "):
        error(DOCS[name], 1, "must start with its title")
    return markdown(lines[1:], 2, DOCS[name], slugs(DOCS[name]))


# HTML and SVG.

class Page:
    """What one output page defines and refers to, with where each came from."""

    def __init__(self):
        self.ids = set()
        self.links = []  # (address, file, line)


class Checker(HTMLParser):
    def __init__(self, page, path, first=1):
        super().__init__(convert_charrefs=True)
        self.page, self.path, self.first = page, path, first
        self.open = []

    def line(self):
        return self.first + self.getpos()[0] - 1

    def problem(self, message):
        error(self.path, self.line(), message)

    def handle_starttag(self, tag, attributes):
        if tag not in VOID:
            self.open.append((tag, self.line()))
        self.element(tag, attributes)

    def handle_startendtag(self, tag, attributes):
        self.element(tag, attributes)

    def handle_endtag(self, tag):
        if tag in VOID:
            return
        if self.open and self.open[-1][0] == tag:
            self.open.pop()
        else:
            self.problem(f"</{tag}> does not match what is open")

    def element(self, tag, attributes):
        if tag in FORBIDDEN:
            self.problem(f"<{tag}> is not allowed")
        for name, value in attributes:
            value = value or ""
            if name == "style":
                self.problem("style attributes are not allowed, use a class in style.css")
            elif name.startswith("on"):
                self.problem(f"{name}: scripts are not allowed")
            elif name == "id":
                if value in self.page.ids:
                    self.problem(f"the id {value!r} is used twice")
                self.page.ids.add(value)
            elif name == "http-equiv" and value.lower() == "refresh":
                self.problem("a page must not redirect")
            elif name == "href" and tag in ("a", "area"):
                self.page.links.append((value, self.path, self.line()))
            elif (name == "href" and dict(attributes).get("rel") == "canonical"
                  and value.startswith(HOME)):
                pass  # an address of this site, which no browser loads
            elif name in ASSET_ATTRIBUTES or name == "href":
                self.asset(value)
            if "url(" in value and not re.fullmatch(r"url\(#[\w-]+\)", value):
                self.problem(f"only url(#id) is allowed, not {value!r}")
        if tag == "img" and "alt" not in dict(attributes):
            self.problem("<img> without alt")

    def asset(self, value):
        if re.match(r"\s*([a-zA-Z][\w+.-]*:|//)", value):
            self.problem(f"off-host asset: {value!r}")
        elif not value.startswith("#") and value not in ASSETS:
            self.problem(f"broken link: no asset {value!r}")

    def check(self, text):
        self.feed(text)
        self.close()
        for tag, line in self.open:
            error(self.path, line, f"<{tag}> is not closed")


def diagram(name, page, path, line):
    file = SITE / "diagrams" / f"{name}.svg"
    if not file.is_file():
        missing.append(f"{path.relative_to(ROOT)}:{line}: diagram {name} does not exist")
        return '<p class="note">This drawing is not there yet.</p>'
    text = read(file)
    try:
        root = ET.fromstring(text)
    except ET.ParseError as problem:
        error(file, problem.position[0], f"not well-formed: {problem}")
        return ""
    if root.tag != "{http://www.w3.org/2000/svg}svg":
        error(file, 1, "the root element must be <svg> in the SVG namespace")
    for wanted in ("viewBox", "aria-labelledby"):
        if wanted not in root.attrib:
            error(file, 1, f"<svg> needs {wanted}")
    if root.get("role") != "img":
        error(file, 1, '<svg> needs role="img"')
    if "width" in root.attrib or "height" in root.attrib:
        error(file, 1, "<svg> must have no width or height")
    ids = {element.get("id") for element in root.iter()}
    for label in root.get("aria-labelledby", "").split():
        if label not in ids:
            error(file, 1, f"aria-labelledby: there is no id {label!r}")
    for number, source in enumerate(text.splitlines(), 1):
        for value in re.findall(r'\sid="([^"]*)"', source):
            if not value.startswith(f"{name}-"):
                error(file, number, f"the id {value!r} must start with {name}-")
        if re.search(r'\s(fill|stroke|color)="(?!none"|currentColor"|url\(#)', source):
            error(file, number, "colours come from the d- classes, not from attributes")
    # An XML declaration or doctype has no place inside a page.
    text = re.sub(r"<\?xml[^>]*\?>|<!DOCTYPE[^>]*>", lambda m: "\n" * m[0].count("\n"), text)
    Checker(page, file).check(text)
    return text.strip()


def substitute(text, path, version):
    """Replaces {{repo}} and {{version}}, keeping the line numbers."""
    out = []
    for number, line in enumerate(text.splitlines(), 1):
        if re.search(r"github\.com/jim-wyatt/m17-pluto/(blob|tree)/", line):
            error(path, number, "write {{repo}}/PATH, so that the build can check it")
        line = re.sub(r"\{\{repo\}\}((?:/[^\"'\s<>]*)?)",
                      lambda match: repo_url(match[1], path, number), line)
        out.append(line.replace("{{version}}", html.escape(version)))
    return "\n".join(out)


def expand(text, page, path):
    """Puts the README parts and diagrams into a page."""
    def directive(match):
        line = text.count("\n", 0, match.start()) + 1
        kind, name = match[1], match[2]
        if kind == "readme":
            part = readme_part(name, path, line)
            Checker(page, ROOT / "README.md").check(part)
            return part
        if kind == "doc":
            part = document(name, path, line)
            Checker(page, DOCS.get(name, path)).check(part)
            return part
        if kind == "diagram":
            return diagram(name, page, path, line)
        error(path, line, f"unknown directive {kind!r}")
        return ""

    return re.sub(r"<!--\s*([a-z]+):\s*([\w-]+)\s*-->", directive, text)


def render(name, template, version):
    path = SITE / "pages" / f"{name}.html"
    lines = read(path).split("\n")
    head = {}
    for number, key in enumerate(("title", "description")):
        line = lines[number] if number < len(lines) else ""
        match = re.fullmatch(rf"<!-- {key}: (.+) -->", line)
        if not match:
            error(path, number + 1, f"line {number + 1} must be <!-- {key}: ... -->")
        head[key] = html.escape(match[1]) if match else ""
    # Blank lines keep the numbering of the file.
    content = substitute("\n".join(["", "", *lines[2:]]), path, version)
    if not content.lstrip().startswith("<h1"):
        error(path, 3, "the content must start with <h1>")
    if len(re.findall(r"<h1[\s>]", content)) != 1:
        error(path, 3, "a page has exactly one <h1>")
    if "{{" in content:
        error(path, content.count("\n", 0, content.index("{{")) + 1, "unknown {{...}}")

    page = Page()
    Checker(page, path).check(content)
    content = expand(content, page, path).strip()

    nav = "\n".join(
        f'<li><a href="{other}.html"'
        + (' aria-current="page"' if other == name else "")
        + f">{label}</a></li>"
        for other, label in PAGES if label
    )
    base = BASE if name == "404" else ""
    # The 404 page is served for any address, so it has no address of its own.
    url = HOME + ("" if name == "index" else f"{name}.html")
    canonical = "" if base else (f'<link rel="canonical" href="{url}">\n'
                                 f'<meta property="og:url" content="{url}">')
    values = {"title": head["title"], "description": head["description"],
              "nav": nav, "content": content, "canonical": canonical}
    shell = re.sub(r"\{\{(title|description|nav|canonical)\}\}",
                   lambda m: values[m[1]], template)
    # The template is checked with the page's ids and links, but its own lines.
    Checker(page, SITE / "template.html").check(shell.replace("{{content}}", ""))
    out = shell.replace("{{content}}", content)
    if base:
        # The 404 page is served for any address, so its own must be absolute.
        out = re.sub(r'\b(href|src)="(?![a-z][\w+.-]*:|#|/)', rf'\1="{base}', out)
    return page, out


def check_links(pages, draft_pages):
    for name, page in pages.items():
        for address, path, line in page.links:
            if address.startswith("https://"):
                continue
            target, _, anchor = address.partition("#")
            if not target:
                other = name
            else:
                other = target.removesuffix(".html")
                if target in ASSETS and not anchor:
                    continue
                if not target.endswith(".html") or (
                        other not in pages and other not in draft_pages):
                    error(path, line, f"broken link: {address!r}")
                    continue
            if anchor and other in pages and anchor not in pages[other].ids:
                error(path, line, f"unknown anchor: {address!r}")


def check_style():
    path = SITE / "style.css"
    for number, line in enumerate(read(path).splitlines(), 1):
        if "@import" in line:
            error(path, number, "@import is not allowed")
        for value in re.findall(r"url\(\s*['\"]?([^'\")]*)", line):
            if re.match(r"([a-z][\w+.-]*:|//)", value, re.I):
                error(path, number, f"off-host asset: {value!r}")
            elif value not in ASSETS:
                error(path, number, f"broken link: no asset {value!r}")


def guarded(path):
    """A page made elsewhere, with POLICY before anything that it could stop."""
    text, first = read(path), '<head><meta charset="utf-8">'
    if text.count(first) != 1 or re.search(r"<(script|link|img|style)\b",
                                           text.partition(first)[0]):
        error(path, 1, f"has to begin with {first}")
    return text.replace(first, first + POLICY, 1)


def build(out, draft):
    version = tomllib.loads(read(ROOT / "Cargo.toml"))["workspace"]["package"]["version"]
    template_path = SITE / "template.html"
    template = substitute(read(template_path), template_path, version)

    pages, outputs, draft_pages = {}, {}, set()
    for name, _ in PAGES:
        path = SITE / "pages" / f"{name}.html"
        if not path.is_file():
            missing.append(f"{path.relative_to(ROOT)}: page does not exist")
            draft_pages.add(name)
            continue
        pages[name], outputs[f"{name}.html"] = render(name, template, version)
    for path in sorted((SITE / "pages").glob("*.html")):
        if path.stem not in dict(PAGES):
            error(path, 1, "this page is not in the list in site/build.py")
    check_links(pages, draft_pages if draft else set())
    check_style()
    for name, source in ASSETS.items():
        if not source.is_file():
            error(source, 1, "missing file")
        elif name.endswith(".html"):
            guarded(source)

    for problem in missing:
        print(f"{'draft: ' if draft else ''}{problem}", file=sys.stderr)
    # One problem in a part used twice is one problem.
    for problem in dict.fromkeys(errors):
        print(problem, file=sys.stderr)
    if errors or (missing and not draft):
        return 1

    if out.exists() and any(out.iterdir()):
        if not (out / MARKER).is_file():
            print(f"{out}: not empty and not made by this script", file=sys.stderr)
            return 1
        shutil.rmtree(out)
    out.mkdir(parents=True, exist_ok=True)
    (out / MARKER).touch()
    for name, text in outputs.items():
        (out / name).write_text(text, encoding="utf-8")
    for name, source in ASSETS.items():
        (out / name).parent.mkdir(exist_ok=True)
        if name.endswith(".html"):
            (out / name).write_text(guarded(source), encoding="utf-8")
        else:
            shutil.copyfile(source, out / name)
    print(f"{len(outputs)} pages in {out}")
    return 0


def main():
    arguments = sys.argv[1:]
    draft = "--draft" in arguments
    rest = [argument for argument in arguments if argument != "--draft"]
    if len(rest) > 1 or any(argument.startswith("-") for argument in rest):
        print("usage: build.py [--draft] [OUT]", file=sys.stderr)
        return 2
    return build(Path(rest[0] if rest else ROOT / "target" / "site").resolve(), draft)


if __name__ == "__main__":
    sys.exit(main())
