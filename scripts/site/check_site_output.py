#!/usr/bin/env python3
"""Check the HTML that `zola build` wrote: internal links, anchors, and third-party resources.

`zola check` verifies the links written in Markdown; the links the templates and shortcodes write (the menu, the
language links, `link` shortcodes with anchors) are only found in the output. This script reads every HTML file of
the output folder and checks

  - every link to this site (an absolute URL under the base URL, or a relative one) points at a file of the output,
    and its #fragment names an id or name of that page. Targets under /assets/ (the media of the docs branch) and
    /pagefind/ (the search index, written after the build) are not part of the output and are skipped;
  - the page loads nothing from another origin: script, stylesheet, icon, image, video, audio, source, frame and
    form targets must be of this site (images may also be data: URLs), and no style sheet or script of the site
    names another origin (`url(...)`, `@import`, `http://` and `https://` strings).

Links to other sites (`<a href="https://...">`) are allowed; they are the business of `zola check` without
--skip-external-links.

Usage:
  check_site_output.py [OUTPUT_DIR] [--base-url URL] [--root DIR] [--strict]

OUTPUT_DIR defaults to site/public; the base URL defaults to the one of site/config.toml (pass the one the output
was built with when it was built for another address).

A link to a page of a Chinese site whose English page exists but whose translation is not written yet (the menu
of a translated page links all pages of its language) is a warning, listed once per page; --strict makes it an
error.

Exit status: 0 nothing found, 1 findings, 2 bad usage.
"""

import argparse
import re
import sys
import tomllib
from html.parser import HTMLParser
from pathlib import Path
from urllib.parse import unquote, urljoin, urlsplit

CI_DIR = Path(__file__).resolve().parents[1] / "ci"
sys.path.insert(0, str(CI_DIR))
import repofiles  # noqa: E402

SKIPPED_PREFIXES = ("assets/", "pagefind/")
RESOURCE_RELS = {"stylesheet", "icon", "apple-touch-icon", "preload", "modulepreload", "manifest", "prefetch", "shortcut"}
EXTERNAL_IN_CODE_RE = re.compile(r"""(?:url\(\s*['"]?|@import\s+['"]?|['"`(=\s])(https?:)?//[A-Za-z0-9.-]+\.[A-Za-z]{2,}""")
URL_SCHEME_RE = re.compile(r"https?://", re.IGNORECASE)


class Page(HTMLParser):
    def __init__(self):
        super().__init__(convert_charrefs=True)
        self.ids = set()
        self.links = []  # (href)
        self.resources = []  # (tag, attribute, value, allow_data)

    def handle_starttag(self, tag, attrs):
        a = dict(attrs)
        if "id" in a and a["id"]:
            self.ids.add(a["id"])
        if tag == "a":
            if a.get("name"):
                self.ids.add(a["name"])
            if a.get("href") is not None:
                self.links.append(a["href"])
        elif tag == "link":
            rels = set((a.get("rel") or "").lower().split())
            if rels & RESOURCE_RELS and a.get("href"):
                self.resources.append((tag, "href", a["href"], True))
        elif tag in ("script", "audio", "source", "iframe", "embed", "track"):
            if a.get("src"):
                self.resources.append((tag, "src", a["src"], False))
        elif tag in ("img",):
            if a.get("src"):
                self.resources.append((tag, "src", a["src"], True))
        elif tag == "video":
            for name in ("src", "poster"):
                if a.get(name):
                    self.resources.append((tag, name, a[name], False))
        elif tag == "object" and a.get("data"):
            self.resources.append((tag, "data", a["data"], False))
        elif tag == "form" and a.get("action"):
            self.resources.append((tag, "action", a["action"], False))


def parse(path):
    parser = Page()
    parser.feed(path.read_bytes().decode("utf-8", "replace"))
    parser.close()
    return parser


def main(argv=None):
    ap = argparse.ArgumentParser(description="Check the links, anchors and third-party resources of the built site.")
    ap.add_argument("output", nargs="?", type=Path, help="the output folder of zola build (default: site/public)")
    ap.add_argument("--base-url", help="the base URL the output was built with (default: from site/config.toml)")
    ap.add_argument("--root", type=Path, help="repository root (default: found from this script)")
    ap.add_argument("--strict", action="store_true", help="treat links to pages that are not translated yet as errors")
    args = ap.parse_args(argv)
    repofiles.setup_output()
    root = args.root.resolve() if args.root else repofiles.repo_root()
    out = (args.output or root / "site" / "public").resolve()
    if not out.is_dir() or not any(out.rglob("*.html")):
        print(f"error: {out} holds no HTML output")
        return 1
    config = tomllib.loads((root / "site" / "config.toml").read_text(encoding="utf-8"))
    base = args.base_url or config["base_url"]
    lang_prefixes = [p for p in config.get("extra", {}).get("lang_prefix", {}).values() if p]
    base = base.rstrip("/")
    base_parts = urlsplit(base)
    base_path = base_parts.path.rstrip("/")

    pages = {}
    for path in sorted(out.rglob("*.html")):
        rel = path.relative_to(out).as_posix()
        if rel.startswith("pagefind/"):
            continue
        pages[rel] = parse(path)

    def site_path(url, page_rel):
        """The path under the site root of an internal URL, or None when the URL is of another origin."""
        page_url = base + "/" + (page_rel[: -len("index.html")] if page_rel.endswith("index.html") else page_rel)
        joined = urljoin(page_url, url)
        parts = urlsplit(joined)
        if (parts.scheme, parts.netloc) != (base_parts.scheme, base_parts.netloc):
            return None, parts.fragment
        path = unquote(parts.path)
        if base_path and not (path == base_path or path.startswith(base_path + "/")):
            return None, parts.fragment
        return path[len(base_path):].lstrip("/"), unquote(parts.fragment)

    def target_file(rel):
        if rel == "" or rel.endswith("/"):
            return rel + "index.html"
        if (out / rel).is_dir():
            return rel + "/index.html"
        return rel

    problems = []
    untranslated = {}  # target page -> number of linking pages
    links = skipped = resources = 0
    for rel, page in pages.items():
        for href in page.links:
            if not href or re.match(r"^(mailto:|tel:|javascript:)", href):
                continue
            target, fragment = site_path(href, rel)
            if target is None:
                continue  # another site
            links += 1
            if target.startswith(SKIPPED_PREFIXES):
                skipped += 1
                continue
            file = rel if href.startswith("#") else target_file(target)
            if file not in pages and not (out / file).is_file():
                prefix = next((p for p in lang_prefixes if file.startswith(p)), None)
                if prefix and file[len(prefix):] in pages:
                    untranslated[file] = untranslated.get(file, 0) + 1
                else:
                    problems.append(f"{rel}: link {href}: no such page in the output ({file})")
                continue
            if fragment and file in pages and fragment not in pages[file].ids:
                problems.append(f"{rel}: link {href}: no element with id '{fragment}' in {file}")
        for tag, attribute, value, allow_data in page.resources:
            resources += 1
            if allow_data and value.startswith("data:"):
                continue
            target, _ = site_path(value, rel)
            if target is None:
                problems.append(f"{rel}: <{tag} {attribute}> loads {value}, which is not of this site")
    for path in sorted(out.rglob("*")):
        if not path.is_file() or path.suffix.lower() not in (".css", ".js", ".mjs"):
            continue
        rel = path.relative_to(out).as_posix()
        if rel.startswith("pagefind/"):
            continue
        text = path.read_bytes().decode("utf-8", "replace")
        for m in EXTERNAL_IN_CODE_RE.finditer(text):
            problems.append(f"{rel}: names another origin: {m.group(0).strip()}")
    for file, count in sorted(untranslated.items()):
        message = f"not translated yet: {file[: -len('index.html')]} (linked from {count} links)"
        if args.strict:
            problems.append(message)
        else:
            print(f"warning: {message}")
    for p in problems:
        print(f"error: {p}")
        repofiles.annotate("error", "site", 0, p)
    print(
        f"{len(pages)} pages: {links} internal links checked ({skipped} under assets/ or pagefind/ skipped), "
        f"{resources} resources checked, {len(untranslated)} untranslated pages linked, {len(problems)} problems"
    )
    return 1 if problems else 0


if __name__ == "__main__":
    sys.exit(main())
