#!/usr/bin/env python3
"""Check the translations of the site's own pages (site/content) against their English originals.

The pages of the documentation site that are written for the site (not copied from docs/ by sync_docs.py) are
translated in place: next to `features/manager.md` stand `features/manager.zh-cn.md` (Simplified Chinese) and
`features/manager.zh-tw.md` (Traditional Chinese). Each translation records, in its front matter, which English
page it follows and at which state:

    +++
    title = "..."
    [extra]
    translation_of = "site/content/features/manager.md"
    source_sha = "<first 12 hex digits of the SHA-256 of the English page>"
    +++

The hash is computed like the one of the repository documents (scripts/ci/check_translations.py original_hash:
the file as bytes, CRLF turned into LF). The pages that sync_docs.py copies are generated, ignored by Git and not
checked here; their translations are the repository's own `.zh-CN.md` and `.zh-TW.md` documents.

Results:
  error    a broken structure: no original page, no or malformed front matter, a missing translation_of or
           source_sha, a translation_of that names another file, a Traditional Chinese wording error (Simplified-only
           characters, the name 崑崙)
  warning  the English page changed since the translation was updated (the hashes differ); the page still carries
           extra.untranslated = true (it is the English skeleton); Simplified-Chinese words in a Traditional page.
           Warnings do not fail the check unless --strict is given.

Options:
  --fix      write the current hash of the English page into each translation that is behind (after the
             translation itself was updated); structural errors are left for a person
  --strict   treat translations that are behind, and untranslated skeletons, as errors
  --root DIR the repository root (default: found from this script's location)
  --verbose  also list the English pages that have no translation yet

Exit status: 0 no errors, 1 errors, 2 bad usage.
"""

import argparse
import re
import sys
import tomllib
from pathlib import Path

CI_DIR = Path(__file__).resolve().parents[1] / "ci"
sys.path.insert(0, str(CI_DIR))
import check_translations  # noqa: E402
import repofiles  # noqa: E402

CONTENT = "site/content/"
LANGS = {"zh-cn": "Simplified Chinese", "zh-tw": "Traditional Chinese"}
HASH_RE = re.compile(r"^[0-9a-f]{12}$")
FRONT_RE = re.compile(r"\A\+\+\+\r?\n(.*?)\r?\n\+\+\+[ \t]*(?:\r?\n|\Z)", re.DOTALL)


def split_translation(rel):
    """(language code, English page path) of a translation path, or None."""
    for code in LANGS:
        suffix = f".{code}.md"
        if rel.startswith(CONTENT) and rel.endswith(suffix):
            return code, rel[: -len(suffix)] + ".md"
    return None


def read_front(path):
    """(front matter table, text) of a page; the table is None when it has no valid front matter."""
    text = path.read_bytes().decode("utf-8-sig")
    m = FRONT_RE.match(text)
    if not m:
        return None, text
    try:
        return tomllib.loads(m.group(1)), text
    except tomllib.TOMLDecodeError:
        return None, text


def check(root, fix, strict, verbose):
    zh_tw_wording = getattr(check_translations, "zh_tw_wording", None)
    original_hash = check_translations.original_hash
    files = repofiles.list_files(root)  # tracked and new files, never the ignored (generated) pages
    translations = [f for f in files if split_translation(f)]
    errors = behind = fixed = untranslated = wording_warnings = 0
    for rel in translations:
        code, en_rel = split_translation(rel)
        path = root / rel
        en_path = root / en_rel
        problems = []
        warnings = []
        front, text = read_front(path)
        extra = (front or {}).get("extra", {}) if isinstance(front, dict) else {}
        if not en_path.is_file():
            problems.append(f"no original: {en_rel} does not exist")
        if front is None:
            problems.append("the page must start with +++ TOML front matter +++")
        else:
            claimed = extra.get("translation_of")
            sha = extra.get("source_sha")
            if claimed is None:
                problems.append("front matter [extra] needs translation_of")
            elif claimed != en_rel:
                problems.append(f"translation_of names {claimed}, the original is {en_rel}")
            if sha is None:
                problems.append("front matter [extra] needs source_sha")
            elif not HASH_RE.match(str(sha)):
                problems.append("source_sha must be 12 lower-case hex digits")
        if code == "zh-tw" and zh_tw_wording is not None:
            for number, level, message in zh_tw_wording(text):
                if level == "error":
                    problems.append(f"line {number}: {message}")
                else:
                    wording_warnings += 1
                    warnings.append(f"line {number}: {message}")
        for message in problems:
            print(f"error: {rel}: {message}")
            repofiles.annotate("error", rel, 1, message)
        for message in warnings:
            print(f"warning: {rel}: {message}")
            repofiles.annotate("warning", rel, 1, message)
        if problems:
            errors += 1
            continue
        if extra.get("untranslated"):
            untranslated += 1
            level = "error" if strict else "warning"
            message = "still the English skeleton (extra.untranslated = true); translate it, then remove the flag"
            print(f"{level}: {rel}: {message}")
            repofiles.annotate(level, rel, 1, message)
        current = original_hash(en_path)
        recorded = extra["source_sha"]
        if current == recorded:
            print(f"ok: {rel}")
            continue
        if fix:
            raw = path.read_bytes().decode("utf-8")
            new = re.sub(
                r'(source_sha\s*=\s*)"' + re.escape(recorded) + '"', lambda m: f'{m.group(1)}"{current}"', raw, count=1
            )
            path.write_bytes(new.encode("utf-8"))
            fixed += 1
            print(f"fixed: {rel}: source_sha {recorded} -> {current}")
            continue
        behind += 1
        level = "error" if strict else "warning"
        message = (
            f"{en_rel} changed since this translation was updated (sha {current}, front matter {recorded}); "
            "update the translation, then run scripts/site/check_site_translations.py --fix"
        )
        print(f"{level}: {rel}: {message}")
        repofiles.annotate(level, rel, 1, message)
    if verbose:
        english = [
            f for f in files
            if f.startswith(CONTENT) and f.endswith(".md") and not split_translation(f)
            and not re.search(r"\.zh-(cn|tw)\.md$", f)
        ]
        for en_rel in english:
            for code in LANGS:
                if f"{en_rel[:-3]}.{code}.md" not in set(files):
                    print(f"missing: {en_rel[:-3]}.{code}.md")
    print(
        f"{len(translations)} translations: {errors} with errors, {behind} behind, {untranslated} untranslated"
        + (f", {fixed} hashes updated" if fix else "")
        + (f", {wording_warnings} wording warnings" if wording_warnings else "")
        + ("" if zh_tw_wording is not None else "; no Traditional Chinese wording check available")
    )
    if errors or (strict and (behind or untranslated)):
        return 1
    return 0


def main(argv=None):
    parser = argparse.ArgumentParser(
        description="Check the translations of the site's own pages against their English originals.",
        epilog="See the module documentation at the top of this file for the front matter format.",
    )
    parser.add_argument("--fix", action="store_true", help="write the English pages' current hashes into the translations")
    parser.add_argument("--strict", action="store_true", help="fail on translations that are behind or still skeletons")
    parser.add_argument("--verbose", action="store_true", help="list the English pages without a translation")
    parser.add_argument("--root", type=Path, help="repository root (default: found from this script)")
    args = parser.parse_args(argv)
    repofiles.setup_output()
    root = args.root.resolve() if args.root else repofiles.repo_root()
    return check(root, args.fix, args.strict, args.verbose)


if __name__ == "__main__":
    sys.exit(main())
