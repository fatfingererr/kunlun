#!/usr/bin/env python3
"""Check the relative links of the repository's Markdown files: target files, folders and #anchors.

Every inline link and image `[text](target)` / `![alt](target)` and every reference definition
`[label]: target` outside code blocks and code spans is checked when its target is relative:

  - the target file or folder must be part of the repository (tracked, or new and not ignored);
  - a `#fragment` into a Markdown file must name one of its headings, slugged the way GitHub does
    (lower case, punctuation dropped, spaces to hyphens, repeats numbered -1, -2, ...), or an
    explicit `<a id="...">` / `<a name="...">` anchor.

A link whose target starts with `@/` is a documentation-site internal link: it names a file below
`site/content/`, which must exist; a `#fragment` of such a link is not checked.

Links with a scheme (https:, mailto:, ...) are not fetched; this check never uses the network.

Options:
  --root DIR   the repository root (default: found from this script's location)
  --verbose    also list every checked file

Exit status: 0 all links resolve, 1 broken links, 2 bad usage.
"""

import argparse
import posixpath
import re
import sys
import unicodedata
from pathlib import Path
from urllib.parse import unquote

sys.path.insert(0, str(Path(__file__).resolve().parent))
import repofiles  # noqa: E402

INLINE_RE = re.compile(r"!?\[(?:[^\[\]]|\[[^\[\]]*\])*\]\(\s*(<[^>]*>|[^)\s]+)(?:\s+(?:\"[^\"]*\"|'[^']*'))?\s*\)")
REFDEF_RE = re.compile(r"^ {0,3}\[[^\]]+\]:\s*(<[^>]*>|\S+)")
HEADING_RE = re.compile(r"^ {0,3}(#{1,6})(?:\s+(.*?))?\s*$")
HTML_ANCHOR_RE = re.compile(r"<a\s+[^>]*?(?:id|name)\s*=\s*\"([^\"]+)\"", re.IGNORECASE)
FENCE_RE = re.compile(r"^ {0,3}(`{3,}|~{3,})")
CODE_SPAN_RE = re.compile(r"(`+)(?:(?!\1).)+?\1")
SCHEME_RE = re.compile(r"^[A-Za-z][A-Za-z0-9+.-]*:")
SITE_LINK_PREFIX = "@/"
SITE_CONTENT_DIR = "site/content"


def slugify(heading):
    """GitHub's anchor of a heading text."""
    text = re.sub(r"\s+#+\s*$", "", heading)  # closing hashes of an ATX heading
    text = CODE_SPAN_RE.sub(lambda m: m.group(0).strip("`"), text)
    text = re.sub(r"!?\[([^\]]*)\]\([^)]*\)", r"\1", text)  # links keep their text
    text = re.sub(r"<[^>]+>", "", text)  # inline HTML
    out = []
    for ch in text.strip().lower():
        if ch in " ":
            out.append("-")
        elif ch in "-_":
            out.append(ch)
        elif unicodedata.category(ch)[0] in "LNM":
            out.append(ch)
        # Everything else (punctuation, symbols, other whitespace) is dropped.
    return "".join(out)


def markdown_lines(text):
    """(line number, line) of the lines outside fenced code blocks."""
    fence = None
    for number, line in enumerate(text.split("\n"), 1):
        line = line.rstrip("\r")
        m = FENCE_RE.match(line)
        if fence is None:
            if m:
                fence = m.group(1)
                continue
            yield number, line
        elif m and m.group(1)[0] == fence[0] and len(m.group(1)) >= len(fence) and not line.strip()[len(m.group(1)):].strip():
            fence = None


class Anchors:
    def __init__(self, root):
        self.root = root
        self.cache = {}

    def of(self, rel):
        if rel not in self.cache:
            found = set()
            seen = {}
            text = (self.root / rel).read_bytes().decode("utf-8-sig", "replace")
            for _, line in markdown_lines(text):
                m = HEADING_RE.match(line)
                if m and m.group(2) is not None:
                    slug = slugify(m.group(2))
                    n = seen.get(slug, 0)
                    found.add(slug if n == 0 else f"{slug}-{n}")
                    seen[slug] = n + 1
                found.update(HTML_ANCHOR_RE.findall(line))
            self.cache[rel] = found
        return self.cache[rel]


def link_targets(line):
    plain = CODE_SPAN_RE.sub(lambda m: " " * len(m.group(0)), line)
    for m in INLINE_RE.finditer(plain):
        yield m.group(1)
    m = REFDEF_RE.match(plain)
    if m:
        yield m.group(1)


def check(root, verbose):
    files = repofiles.list_files(root)
    file_set = set(files)
    dirs = set()
    for f in files:
        parts = f.split("/")[:-1]
        for i in range(1, len(parts) + 1):
            dirs.add("/".join(parts[:i]))
    anchors = Anchors(root)
    markdown = [f for f in files if f.lower().endswith(".md")]
    checked = 0
    external = 0
    broken = []
    for md in markdown:
        if verbose:
            print(f"checking {md}")
        text = (root / md).read_bytes().decode("utf-8-sig", "replace")
        for number, line in markdown_lines(text):
            for target in link_targets(line):
                target = target[1:-1] if target.startswith("<") and target.endswith(">") else target
                if SCHEME_RE.match(target):
                    external += 1
                    continue
                checked += 1
                if target.startswith(SITE_LINK_PREFIX):
                    site_path = posixpath.normpath(unquote(target[len(SITE_LINK_PREFIX):].split("#", 1)[0].split("?", 1)[0]))
                    resolved = posixpath.join(SITE_CONTENT_DIR, site_path)
                    if site_path.startswith("..") or site_path.startswith("/") or resolved not in file_set:
                        broken.append((md, number, target, f"no such file in {SITE_CONTENT_DIR}/"))
                    continue
                path_part, _, fragment = target.partition("#")
                path_part = unquote(path_part.split("?", 1)[0])
                fragment = unquote(fragment)
                if path_part.startswith("/"):
                    resolved = posixpath.normpath(path_part.lstrip("/"))
                elif path_part:
                    resolved = posixpath.normpath(posixpath.join(posixpath.dirname(md), path_part))
                else:
                    resolved = md
                resolved = resolved.rstrip("/")
                if resolved.startswith("../") or resolved == "..":
                    broken.append((md, number, target, "points outside the repository"))
                    continue
                if resolved not in file_set and resolved not in dirs and resolved != ".":
                    broken.append((md, number, target, "no such file or folder in the repository"))
                    continue
                if fragment and resolved.lower().endswith(".md") and resolved in file_set:
                    names = anchors.of(resolved)
                    if fragment not in names and fragment.lower() not in names:
                        broken.append((md, number, target, f"no heading or anchor '{fragment}' in {resolved}"))
    for md, number, target, why in broken:
        print(f"{md}:{number}: {target}: {why}")
        repofiles.annotate("error", md, number, f"broken link {target}: {why}")
    print(
        f"{len(markdown)} Markdown files: {checked} relative links checked, {external} external links "
        f"skipped, {len(broken)} broken"
    )
    return 1 if broken else 0


def main(argv=None):
    parser = argparse.ArgumentParser(
        description="Check the relative links (files, folders, #anchors) of the repository's Markdown files."
    )
    parser.add_argument("--root", type=Path, help="repository root (default: found from this script)")
    parser.add_argument("--verbose", action="store_true", help="list every checked file")
    args = parser.parse_args(argv)
    repofiles.setup_output()
    root = args.root.resolve() if args.root else repofiles.repo_root()
    return check(root, args.verbose)


if __name__ == "__main__":
    sys.exit(main())
