#!/usr/bin/env python3
"""List the media of a docs-branch checkout for the documentation site.

The site's media (screenshots, recordings, diagrams, brand files) live on the docs branch under `assets/` and are
not part of this repository, so Zola cannot look at them. This script scans `<docs-checkout>/assets/**` and writes
`site/data/media-manifest.json`:

    {"files": {"brand/logo-mark.svg": {"bytes": 434, "width": 1024, "height": 1024}, ...}}

The `figure` and `video` shortcodes read it to decide between the real media and a placeholder. Width and height
are read from PNG, GIF, JPEG, WebP and SVG files and left out for the others. A missing folder (no docs checkout)
gives an empty manifest, so every figure is a placeholder.

The script also compares the manifest with the media catalog (`site/media-catalog.toml`) and the asset IDs the
pages use:

  - an asset ID used in a page (or template) that the catalog does not know is an error;
  - an asset a page uses whose files are missing is reported as a warning (the page shows a placeholder for a P0
    asset and leaves any other one out);
  - with --strict-media every P0 asset of the catalog must be complete (an image: its file; a picture or diagram:
    the light and the dark file; a video: the .webm, the .mp4 and the -poster.png; English variants), otherwise the
    script fails.

Usage:
  media_manifest.py [DOCS_DIR] [--output FILE] [--catalog FILE] [--strict-media] [--root DIR]

DOCS_DIR is the docs-branch checkout (the folder that holds assets/); without it the manifest is empty.

Exit status: 0 done, 1 unknown asset IDs or --strict-media with missing P0 media, 2 bad usage.
"""

import argparse
import json
import re
import struct
import sys
import tomllib
from pathlib import Path

CI_DIR = Path(__file__).resolve().parents[1] / "ci"
sys.path.insert(0, str(CI_DIR))
import repofiles  # noqa: E402

USE_RE = re.compile(r"""(?:figure|video)\(\s*id\s*=\s*"([A-Za-z0-9]+)\"""")
SET_RE = re.compile(r"""set\s+id\s*=\s*"([A-Za-z0-9]+)\"""")


def png_size(head):
    if head[:8] == b"\x89PNG\r\n\x1a\n" and head[12:16] == b"IHDR":
        return struct.unpack(">II", head[16:24])
    return None


def gif_size(head):
    if head[:6] in (b"GIF87a", b"GIF89a"):
        return struct.unpack("<HH", head[6:10])
    return None


def jpeg_size(data):
    if data[:2] != b"\xff\xd8":
        return None
    i = 2
    while i + 9 < len(data):
        if data[i] != 0xFF:
            i += 1
            continue
        marker = data[i + 1]
        if marker in (0xD8, 0x01) or 0xD0 <= marker <= 0xD7:
            i += 2
            continue
        length = struct.unpack(">H", data[i + 2 : i + 4])[0]
        if 0xC0 <= marker <= 0xCF and marker not in (0xC4, 0xC8, 0xCC):
            height, width = struct.unpack(">HH", data[i + 5 : i + 9])
            return width, height
        i += 2 + length
    return None


def webp_size(data):
    if data[:4] != b"RIFF" or data[8:12] != b"WEBP":
        return None
    kind = data[12:16]
    if kind == b"VP8X":
        return 1 + int.from_bytes(data[24:27], "little"), 1 + int.from_bytes(data[27:30], "little")
    if kind == b"VP8 ":
        width, height = struct.unpack("<HH", data[26:30])
        return width & 0x3FFF, height & 0x3FFF
    if kind == b"VP8L":
        bits = int.from_bytes(data[21:25], "little")
        return (bits & 0x3FFF) + 1, ((bits >> 14) & 0x3FFF) + 1
    return None


def svg_size(data):
    text = data[:4096].decode("utf-8", "replace")
    tag = re.search(r"<svg\b[^>]*>", text, re.IGNORECASE | re.DOTALL)
    if not tag:
        return None
    attrs = tag.group(0)

    def number(name):
        m = re.search(rf"\b{name}\s*=\s*\"\s*([0-9.]+)\s*(?:px)?\s*\"", attrs)
        return float(m.group(1)) if m else None

    width, height = number("width"), number("height")
    if width and height:
        return round(width), round(height)
    box = re.search(r"viewBox\s*=\s*\"\s*[-0-9.]+[ ,]+[-0-9.]+[ ,]+([0-9.]+)[ ,]+([0-9.]+)\s*\"", attrs)
    if box:
        return round(float(box.group(1))), round(float(box.group(2)))
    return None


def pixel_size(path):
    suffix = path.suffix.lower()
    try:
        with path.open("rb") as f:
            data = f.read(1 << 20 if suffix in (".jpg", ".jpeg", ".webp", ".svg") else 32)
    except OSError:
        return None
    if suffix == ".png":
        return png_size(data)
    if suffix == ".gif":
        return gif_size(data)
    if suffix in (".jpg", ".jpeg"):
        return jpeg_size(data)
    if suffix == ".webp":
        return webp_size(data)
    if suffix == ".svg":
        return svg_size(data)
    return None


def scan(docs_dir):
    assets = docs_dir / "assets"
    files = {}
    if not assets.is_dir():
        return files
    for path in sorted(p for p in assets.rglob("*") if p.is_file()):
        rel = path.relative_to(assets).as_posix()
        entry = {"bytes": path.stat().st_size}
        size = pixel_size(path)
        if size:
            entry["width"], entry["height"] = size
        files[rel] = entry
    return files


def expected_files(item):
    """The files an asset needs to be complete, in the English variant."""
    kind = item.get("kind")
    base = item["file"].replace("{lang}", "en")
    if kind in ("picture", "diagram"):
        return [base.replace("{theme}", "light"), base.replace("{theme}", "dark")]
    if kind == "video":
        return [base + ".webm", base + ".mp4", base + "-poster.png"]
    return [base]


def present(item, files):
    """Whether the asset has at least the files a page needs to show it (any language, any theme)."""
    kind = item.get("kind")
    variants = []
    for lang in ("en", "zh-cn", "zh-tw"):
        base = item["file"].replace("{lang}", lang)
        if kind in ("picture", "diagram"):
            variants += [base.replace("{theme}", "light"), base.replace("{theme}", "dark")]
        elif kind == "video":
            variants += [base + ".webm", base + ".mp4"]
        else:
            variants.append(base)
    return any(v in files for v in variants)


def used_ids(root):
    found = {}
    sources = list((root / "site" / "content").rglob("*.md")) + list((root / "site" / "templates").rglob("*.html"))
    for path in sources:
        text = path.read_text(encoding="utf-8", errors="replace")
        for regex in (USE_RE, SET_RE):
            for m in regex.finditer(text):
                found.setdefault(m.group(1), set()).add(path.relative_to(root).as_posix())
    return found


def main(argv=None):
    parser = argparse.ArgumentParser(description="Write the media manifest of a docs-branch checkout.")
    parser.add_argument("docs_dir", nargs="?", type=Path, help="docs-branch checkout (the folder that holds assets/)")
    parser.add_argument("--root", type=Path, help="repository root (default: found from this script)")
    parser.add_argument("--output", type=Path, help="manifest file (default: <root>/site/data/media-manifest.json)")
    parser.add_argument("--catalog", type=Path, help="media catalog (default: <root>/site/media-catalog.toml)")
    parser.add_argument("--strict-media", action="store_true", help="fail when a P0 asset of the catalog is incomplete")
    args = parser.parse_args(argv)
    repofiles.setup_output()
    root = args.root.resolve() if args.root else repofiles.repo_root()
    output = args.output or root / "site" / "data" / "media-manifest.json"
    catalog_path = args.catalog or root / "site" / "media-catalog.toml"

    files = {}
    if args.docs_dir is None:
        print("notice: no docs checkout given; the manifest is empty and every figure is a placeholder")
    elif not (args.docs_dir / "assets").is_dir():
        print(f"notice: {args.docs_dir / 'assets'} does not exist; the manifest is empty")
    else:
        files = scan(args.docs_dir)
    output.parent.mkdir(parents=True, exist_ok=True)
    output.write_text(json.dumps({"files": files}, indent=1, sort_keys=True) + "\n", encoding="utf-8", newline="\n")
    total = sum(f["bytes"] for f in files.values())
    print(f"media manifest: {len(files)} files, {total} bytes -> {output}")

    catalog = tomllib.loads(catalog_path.read_text(encoding="utf-8")) if catalog_path.is_file() else {}
    errors = 0
    used = used_ids(root)
    for asset_id in sorted(used):
        if asset_id not in catalog:
            where = ", ".join(sorted(used[asset_id]))
            print(f"error: asset {asset_id} is used in {where} but not in {catalog_path.name}")
            errors += 1
        elif not present(catalog[asset_id], files):
            shown = "the page shows a placeholder" if catalog[asset_id].get("priority") == "P0" else "the page leaves it out"
            print(f"warning: asset {asset_id} is used and its files are missing ({expected_files(catalog[asset_id])[0]}): {shown}")
    complete = [i for i, item in catalog.items() if all(f in files for f in expected_files(item))]
    print(f"catalog: {len(complete)} of {len(catalog)} assets complete, {len(used)} used by pages")
    if args.strict_media:
        for asset_id, item in sorted(catalog.items()):
            if item.get("priority") != "P0":
                continue
            missing = [f for f in expected_files(item) if f not in files]
            if missing:
                print(f"error: P0 asset {asset_id} is incomplete, missing: {', '.join(missing)}")
                errors += 1
    return 1 if errors else 0


if __name__ == "__main__":
    sys.exit(main())
