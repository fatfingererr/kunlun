#!/usr/bin/env python3
"""Copy the repository's documents into the Zola content folders of the documentation site.

The site shows documents that live elsewhere in the repository (the getting-started guide, the disclaimer, the
operations runbooks, the deep references, the changelog). This script copies each of them into `site/content/`
with Zola front matter, so that the repository keeps a single original of every document. The copies are written
to folders that Git ignores; the build runs this script before `zola build`.

Published documents:

  tier 1  docs/getting-started{,.zh-CN,.zh-TW}.md        -> getting-started{,.zh-cn,.zh-tw}.md
          DISCLAIMER{,.zh-CN,.zh-TW}.md                  -> about/disclaimer{,.zh-cn,.zh-tw}.md
  tier 2  docs/operations/*.md and their .zh-CN.md       -> operations/<name>{,.zh-cn}.md
  tier 3  docs/*.md, docs/protocols/*.md, services/system/PROTOCOL.md, sdk/*/rust/README.md, deploy/README.md,
          configs/README.md                              -> reference/...   (English only)
          CHANGELOG.md                                   -> changelog.md    (English only)

For every document the script

  - drops the language bar and the translation-of header line, and the first heading (the page template prints
    the title from the front matter);
  - writes Zola front matter: title, description, and extra.source (the repository file, for the "Edit on
    GitHub" link), extra.tier, extra.version, and extra.english_only for tier 3;
  - writes an explicit heading id `{#slug}` for every heading, computed like GitHub (and like
    scripts/ci/check_links.py), so that the anchors that documents link to keep working on the site;
  - rewrites relative links: a link to a published document becomes a Zola internal link `@/<page>.md#anchor`
    (Zola checks the page and the anchor at build time); a link to any other file or folder of the repository
    becomes a GitHub link `https://github.com/fatfingererr/kunlun/blob/master/<path>` (`tree/` for a folder).

It also writes two data files that the templates read:

  site/data/site.json      the version of Cargo.toml, for the footer
  site/data/glossary.json  the rows of the glossary tables of docs/glossary.md that have an English and a
                           Simplified Chinese column (and a Traditional Chinese column when the table has one)

A source that does not exist is skipped with a notice. A link that cannot be resolved (no such file, or no such
heading in a published document) is an error: the script lists them all and exits with status 1.

Options:
  --root DIR      the repository root (default: found from this script's location)
  --content DIR   the Zola content folder (default: <root>/site/content)
  --data DIR      the folder of the data files (default: <root>/site/data)
  --verbose       list every document

Exit status: 0 done, 1 unresolvable links or bad sources, 2 bad usage.
"""

import argparse
import html
import json
import posixpath
import re
import shutil
import sys
import tomllib
from pathlib import Path
from urllib.parse import unquote

CI_DIR = Path(__file__).resolve().parents[1] / "ci"
sys.path.insert(0, str(CI_DIR))
import check_links  # noqa: E402
import repofiles  # noqa: E402

REPO_URL = "https://github.com/fatfingererr/kunlun"
BRANCH = "master"
LANG_SUFFIXES = (("", ""), (".zh-CN", ".zh-cn"), (".zh-TW", ".zh-tw"))

TRANSLATION_HEADER_RE = re.compile(r"^<!--\s*translation-of:")
LANGUAGE_BAR_RE = re.compile(r"^(\*\*English\*\*|\[English\]\([^)]*\))\s*\|")
H1_RE = re.compile(r"^ {0,3}#\s+(.*?)\s*#*\s*$")
IMAGE_RE = re.compile(r"!\[[^\]]*\]\(")
# The target of an inline link or image, found from the closing bracket on, so that a link text that continues from
# the line before (documents wrap their lines) is rewritten too.
LINK_TARGET_RE = re.compile(r"\]\(\s*(<[^>]*>|[^)\s]+)(?:\s+(?:\"[^\"]*\"|'[^']*'))?\s*\)")
FENCE_INFO_RE = re.compile(r"^( {0,3}(?:`{3,}|~{3,}))\s*([A-Za-z0-9_+-]+)(.*)$")
# Code languages the site's highlighter does not know: a plain block (or the nearest known language).
FENCE_LANGUAGE_FALLBACK = {"text": "", "txt": "", "console": "", "dotenv": "ini", "env": "ini"}


class Page:
    """One published document: its repository source, its place in site/content and its tier."""

    def __init__(self, source, out, tier):
        self.source = source  # repository path, POSIX
        self.out = out  # path under site/content, with the language suffix, e.g. getting-started.zh-cn.md
        self.tier = tier


def discover_pages(root):
    """The published documents whose source exists, and the sources that are missing."""
    found, missing = [], []

    def add(source, out, tier):
        if (root / source).is_file():
            found.append(Page(source, out, tier))
        else:
            missing.append(source)

    for stem, out in (("docs/getting-started", "getting-started"), ("DISCLAIMER", "about/disclaimer")):
        for suffix, lang in LANG_SUFFIXES:
            add(f"{stem}{suffix}.md", f"{out}{lang}.md", 1)

    operations = root / "docs" / "operations"
    names = sorted(
        {p.name.split(".")[0] for p in operations.glob("*.md")} if operations.is_dir() else set()
    )
    for name in names:
        for suffix, lang in LANG_SUFFIXES[:2]:
            add(f"docs/operations/{name}{suffix}.md", f"operations/{name}{lang}.md", 2)

    docs = root / "docs"
    if docs.is_dir():
        for path in sorted(docs.glob("*.md")):
            stem = path.name[: -len(".md")]
            if "." in stem or stem == "getting-started":
                continue  # translations and the guide published above
            out = "glossary-raw" if stem == "glossary" else stem
            add(f"docs/{path.name}", f"reference/{out}.md", 3)
    protocols = root / "docs" / "protocols"
    if protocols.is_dir():
        for path in sorted(protocols.glob("*.md")):
            stem = path.name[: -len(".md")]
            if "." not in stem:
                add(f"docs/protocols/{path.name}", f"reference/protocols/{stem}.md", 3)
    for source, out in (
        ("services/system/PROTOCOL.md", "reference/protocols/system.md"),
        ("sdk/client/rust/README.md", "reference/sdk-client.md"),
        ("sdk/manager/rust/README.md", "reference/sdk-manager.md"),
        ("deploy/README.md", "reference/deploy.md"),
        ("configs/README.md", "reference/configs.md"),
        ("CHANGELOG.md", "changelog.md"),
    ):
        add(source, out, 3)
    return found, missing


def read_text(path):
    return path.read_bytes().decode("utf-8-sig").replace("\r\n", "\n")


def plain(text):
    """Heading or sentence text without Markdown marks."""
    text = re.sub(r"!?\[([^\]]*)\]\([^)]*\)", r"\1", text)
    text = text.replace("`", "").replace("**", "").replace("__", "")
    text = re.sub(r"<[^>]+>", "", text)
    return re.sub(r"\s+", " ", text).strip()


def toml_string(value):
    return json.dumps(value, ensure_ascii=False)


def mask_code_spans(line):
    """The line with every code span replaced by spaces of the same length."""
    return check_links.CODE_SPAN_RE.sub(lambda m: " " * len(m.group(0)), line)


class Syncer:
    def __init__(self, root, content, data, verbose):
        self.root = root
        self.content = content
        self.data = data
        self.verbose = verbose
        files = repofiles.list_files(root)
        self.files = set(files)
        self.dirs = set()
        for f in files:
            parts = f.split("/")[:-1]
            for i in range(1, len(parts) + 1):
                self.dirs.add("/".join(parts[:i]))
        self.anchors = check_links.Anchors(root)
        self.pages, self.missing = discover_pages(root)
        self.by_source = {p.source: p for p in self.pages}
        self.version = self.read_version()
        self.errors = []
        self.to_site = 0
        self.to_github = 0

    def read_version(self):
        manifest = tomllib.loads(read_text(self.root / "Cargo.toml"))
        return manifest["workspace"]["package"]["version"]

    # ---- links ----------------------------------------------------------------------------------------

    def resolve(self, page, target):
        """The rewritten link target, or raise ValueError with the reason."""
        if check_links.SCHEME_RE.match(target):
            return target
        path_part, _, fragment = target.partition("#")
        path_part = unquote(path_part.split("?", 1)[0])
        fragment = unquote(fragment)
        if not path_part:
            return target  # an anchor of this document: its headings carry explicit ids
        if path_part.startswith("/"):
            resolved = posixpath.normpath(path_part.lstrip("/"))
        else:
            resolved = posixpath.normpath(posixpath.join(posixpath.dirname(page.source), path_part))
        resolved = resolved.rstrip("/")
        if resolved.startswith("../") or resolved == "..":
            raise ValueError("points outside the repository")
        published = self.by_source.get(resolved)
        if published is not None:
            if fragment:
                names = self.anchors.of(resolved)
                if fragment not in names and fragment.lower() not in names:
                    raise ValueError(f"no heading or anchor '{fragment}' in {resolved}")
            self.to_site += 1
            return f"@/{published.out}" + (f"#{fragment}" if fragment else "")
        if resolved in self.files:
            self.to_github += 1
            return f"{REPO_URL}/blob/{BRANCH}/{resolved}" + (f"#{fragment}" if fragment else "")
        if resolved in self.dirs or resolved == ".":
            self.to_github += 1
            suffix = f"/{resolved}" if resolved != "." else ""
            return f"{REPO_URL}/tree/{BRANCH}{suffix}"
        raise ValueError("no such file or folder in the repository")

    def rewrite_links(self, page, number, line):
        masked = mask_code_spans(line)
        spans = []
        for m in LINK_TARGET_RE.finditer(masked):
            spans.append((m.start(1), m.end(1)))
        ref = check_links.REFDEF_RE.match(masked)
        if ref:
            spans.append((ref.start(1), ref.end(1)))
        for start, end in sorted(spans, reverse=True):
            raw = line[start:end]
            angle = raw.startswith("<") and raw.endswith(">")
            target = raw[1:-1] if angle else raw
            try:
                new = self.resolve(page, target)
            except ValueError as why:
                self.errors.append(f"{page.source}:{number}: {target}: {why}")
                continue
            if new != target:
                line = line[:start] + (f"<{new}>" if angle else new) + line[end:]
        return line

    # ---- one document ---------------------------------------------------------------------------------

    def transform(self, page):
        text = read_text(self.root / page.source)
        for number, line in check_links.markdown_lines(text):
            if IMAGE_RE.search(mask_code_spans(line)):
                self.errors.append(
                    f"{page.source}:{number}: images are not supported in synced documents (the site loads none from elsewhere)"
                )
        if "{{" in text or "{%" in text:
            self.errors.append(f"{page.source}: contains '{{{{' or '{{%', which Zola reads as a shortcode or template tag")
        lines = text.split("\n")
        while lines and (TRANSLATION_HEADER_RE.match(lines[0]) or LANGUAGE_BAR_RE.match(lines[0])):
            lines.pop(0)
        while lines and not lines[0].strip():
            lines.pop(0)

        out_lines = []
        seen = {}
        title = None
        fence = None
        for number, line in enumerate(lines, 1):
            m = check_links.FENCE_RE.match(line)
            if fence is None:
                if m:
                    fence = m.group(1)
                    info = FENCE_INFO_RE.match(line)
                    if info and info.group(2).lower() in FENCE_LANGUAGE_FALLBACK:
                        line = info.group(1) + FENCE_LANGUAGE_FALLBACK[info.group(2).lower()] + info.group(3)
                    out_lines.append(line)
                    continue
            else:
                if m and m.group(1)[0] == fence[0] and len(m.group(1)) >= len(fence) and not line.strip()[len(m.group(1)):].strip():
                    fence = None
                out_lines.append(line)
                continue
            h = check_links.HEADING_RE.match(line)
            if h and h.group(2) is not None:
                level = len(h.group(1))
                heading = re.sub(r"\s+#+\s*$", "", h.group(2))
                slug = check_links.slugify(h.group(2))
                n = seen.get(slug, 0)
                final = slug if n == 0 else f"{slug}-{n}"
                seen[slug] = n + 1
                if level == 1 and title is None:
                    title = plain(heading)
                    continue  # the template prints the title
                heading = self.rewrite_links(page, number, heading)
                marks = "#" * level
                out_lines.append(f"{marks} {heading} {{#{final}}}" if final else f"{marks} {heading}")
                continue
            out_lines.append(self.rewrite_links(page, number, line))
        body = "\n".join(out_lines).strip("\n") + "\n"
        if title is None:
            self.errors.append(f"{page.source}: no first-level heading for the title")
            title = Path(page.source).stem
        return title, body

    def description(self, body):
        paragraph = []
        fence = None
        for line in body.split("\n"):
            m = check_links.FENCE_RE.match(line)
            if m:
                fence = None if fence else m.group(1)
                continue
            if fence:
                continue
            if not line.strip():
                if paragraph:
                    break
                continue
            if not paragraph and re.match(r"^\s*([>|#<!\-*]|\d+\.)", line):
                continue
            paragraph.append(line.strip())
        text = plain(" ".join(paragraph))
        if len(text) > 200:
            text = text[:200].rsplit(" ", 1)[0].rstrip(",.;:") + "..."
        return text

    def write_page(self, page):
        title, body = self.transform(page)
        front = ["+++", f"title = {toml_string(title)}"]
        desc = self.description(body)
        if desc:
            front.append(f"description = {toml_string(desc)}")
        front += ["", "[extra]", f"source = {toml_string(page.source)}", f"tier = {page.tier}", f"version = {toml_string(self.version)}"]
        if page.tier == 3:
            front.append("english_only = true")
        front.append("+++")
        target = self.content / page.out
        target.parent.mkdir(parents=True, exist_ok=True)
        target.write_text("\n".join(front) + "\n\n" + body, encoding="utf-8", newline="\n")
        if self.verbose:
            print(f"  {page.source} -> {page.out}")

    # ---- generated folders ----------------------------------------------------------------------------

    def clean(self):
        """Remove the files of earlier runs; the hand-written pages and index pages stay."""
        c = self.content
        for pattern in ("getting-started*.md", "changelog*.md"):
            for path in c.glob(pattern):
                path.unlink()
        for path in (c / "about").glob("disclaimer*.md") if (c / "about").is_dir() else []:
            path.unlink()
        for folder in ("operations", "reference"):
            base = c / folder
            if not base.is_dir():
                continue
            for path in base.iterdir():
                if path.is_dir():
                    shutil.rmtree(path)
                elif not (path.name.startswith("_index") and path.suffix == ".md"):
                    path.unlink()

    def write_section_indexes(self):
        folder = self.content / "reference" / "protocols"
        if any(p.out.startswith("reference/protocols/") for p in self.pages):
            folder.mkdir(parents=True, exist_ok=True)
            (folder / "_index.md").write_text('+++\ntitle = "Protocols"\nrender = false\n+++\n', encoding="utf-8", newline="\n")

    # ---- data files -----------------------------------------------------------------------------------

    def write_site_data(self):
        self.data.mkdir(parents=True, exist_ok=True)
        (self.data / "site.json").write_text(
            json.dumps({"version": self.version, "repo": REPO_URL}, indent=2) + "\n", encoding="utf-8", newline="\n"
        )

    @staticmethod
    def split_row(line):
        line = line.strip()
        if line.startswith("|"):
            line = line[1:]
        if line.endswith("|") and not line.endswith("\\|"):
            line = line[:-1]
        cells, cell, i = [], [], 0
        while i < len(line):
            ch = line[i]
            if ch == "\\" and i + 1 < len(line) and line[i + 1] == "|":
                cell.append("|")
                i += 2
                continue
            if ch == "|":
                cells.append("".join(cell).strip())
                cell = []
            else:
                cell.append(ch)
            i += 1
        cells.append("".join(cell).strip())
        return cells

    @staticmethod
    def cell_html(text):
        """A table cell as HTML: escaped, with code spans and links kept."""
        parts = re.split(r"(`[^`]*`)", text)
        out = []
        for part in parts:
            if part.startswith("`") and part.endswith("`") and len(part) >= 2:
                out.append(f"<code>{html.escape(part[1:-1])}</code>")
            else:
                part = re.sub(r"!?\[([^\]]*)\]\([^)]*\)", r"\1", part)
                out.append(html.escape(part.replace("**", "")))
        return "".join(out)

    def write_glossary(self):
        source = self.root / "docs" / "glossary.md"
        if not source.is_file():
            print("notice: docs/glossary.md is missing; the glossary page has no table")
            return
        rows = []
        has_tw = False
        group = ""
        lines = read_text(source).split("\n")
        i = 0
        fence = None
        while i < len(lines):
            line = lines[i]
            m = check_links.FENCE_RE.match(line)
            if m:
                fence = None if fence else m.group(1)
                i += 1
                continue
            if fence:
                i += 1
                continue
            h = check_links.HEADING_RE.match(line)
            if h and h.group(2):
                group = plain(h.group(2))
            if line.lstrip().startswith("|") and i + 1 < len(lines) and re.match(r"^\s*\|?\s*:?-{3,}", lines[i + 1]):
                header = self.split_row(line)
                j = i + 2
                body = []
                while j < len(lines) and lines[j].lstrip().startswith("|"):
                    body.append(self.split_row(lines[j]))
                    j += 1
                i = j
                if len(header) < 2 or header[0].strip().lower() != "english" or "简体" not in header[1]:
                    continue
                tw_col = next((k for k, name in enumerate(header) if "繁" in name), None)
                notes_col = next((k for k, name in enumerate(header) if name.strip().lower() in ("notes", "备注", "備註")), None)
                has_tw = has_tw or tw_col is not None
                for cells in body:
                    cells += [""] * (len(header) - len(cells))
                    rows.append(
                        {
                            "group": group,
                            "en": self.cell_html(cells[0]),
                            "zh_cn": self.cell_html(cells[1]),
                            "zh_tw": self.cell_html(cells[tw_col]) if tw_col is not None else "",
                            "notes": self.cell_html(cells[notes_col]) if notes_col is not None else "",
                        }
                    )
                continue
            i += 1
        (self.data / "glossary.json").write_text(
            json.dumps({"has_zh_tw": has_tw, "rows": rows}, ensure_ascii=False, indent=1) + "\n",
            encoding="utf-8",
            newline="\n",
        )
        print(f"glossary: {len(rows)} terms" + (", with the Traditional Chinese column" if has_tw else ", no Traditional Chinese column"))

    # ---- run ------------------------------------------------------------------------------------------

    def run(self):
        self.clean()
        for page in self.pages:
            self.write_page(page)
        self.write_section_indexes()
        self.write_site_data()
        self.write_glossary()
        tiers = {t: sum(1 for p in self.pages if p.tier == t) for t in (1, 2, 3)}
        print(
            f"published {len(self.pages)} documents (tier 1: {tiers[1]}, tier 2: {tiers[2]}, tier 3: {tiers[3]}); "
            f"links: {self.to_site} to the site, {self.to_github} to GitHub; version {self.version}"
        )
        for source in self.missing:
            print(f"notice: skipped {source}: the file does not exist")
        for error in self.errors:
            print(f"error: {error}")
            repofiles.annotate("error", error.split(":", 1)[0], 0, error)
        if self.errors:
            print(f"{len(self.errors)} problems")
            return 1
        return 0


def main(argv=None):
    parser = argparse.ArgumentParser(description="Copy the repository documents into the Zola content of the site.")
    parser.add_argument("--root", type=Path, help="repository root (default: found from this script)")
    parser.add_argument("--content", type=Path, help="Zola content folder (default: <root>/site/content)")
    parser.add_argument("--data", type=Path, help="data folder (default: <root>/site/data)")
    parser.add_argument("--verbose", action="store_true", help="list every document")
    args = parser.parse_args(argv)
    repofiles.setup_output()
    root = args.root.resolve() if args.root else repofiles.repo_root()
    content = args.content.resolve() if args.content else root / "site" / "content"
    data = args.data.resolve() if args.data else root / "site" / "data"
    return Syncer(root, content, data, args.verbose).run()


if __name__ == "__main__":
    sys.exit(main())
