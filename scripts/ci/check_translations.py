#!/usr/bin/env python3
"""Check the headers of the Simplified Chinese translations (*.zh-CN.md) against their English originals.

English is the only original. Every translation X.zh-CN.md sits next to its original X.md and starts with

    <!-- translation-of: <path of X.md from the repository root> sha256:<12 hex digits> -->
    [English](X.md) | **简体中文**

and the original starts with the language bar

    **English** | [简体中文](X.zh-CN.md)

The 12 hex digits are the start of the SHA-256 of the original, read as bytes with CRLF line endings
turned into LF, at the time the translation was last brought up to date.

Results:
  error    a broken structure: no original, a missing or malformed header, a header naming another
           file, or a missing language bar (exit status 1)
  warning  the original changed since the translation was updated (its hash differs); the
           translation is behind, which does not fail the check unless --strict is given

Options:
  --fix      write the current hash of the original into each translation header that is behind
             (after updating the translation itself); structural errors are left for a person
  --strict   treat translations that are behind as errors
  --root DIR the repository root (default: found from this script's location)

Exit status: 0 no errors, 1 errors, 2 bad usage.
"""

import argparse
import hashlib
import re
import sys
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
import repofiles  # noqa: E402

SUFFIX = ".zh-CN.md"
HEADER_RE = re.compile(r"^<!-- translation-of: (?P<path>\S+) sha256:(?P<hash>[0-9a-f]{12}) -->$")


def original_hash(path):
    data = path.read_bytes().replace(b"\r\n", b"\n")
    return hashlib.sha256(data).hexdigest()[:12]


def first_lines(path, count):
    text = path.read_bytes().decode("utf-8-sig")
    return [line.rstrip("\r") for line in text.split("\n")[:count]]


def check(root, fix, strict):
    errors = 0
    behind = 0
    fixed = 0
    translations = [f for f in repofiles.list_files(root) if f.endswith(SUFFIX)]
    for rel in translations:
        zh_path = root / rel
        en_rel = rel[: -len(SUFFIX)] + ".md"
        en_path = root / en_rel
        en_name = Path(en_rel).name
        zh_name = Path(rel).name
        problems = []
        if not en_path.is_file():
            problems.append(f"no original: {en_rel} does not exist")
        lines = first_lines(zh_path, 2) + ["", ""]
        match = HEADER_RE.match(lines[0])
        if not match:
            problems.append(
                "line 1 must be '<!-- translation-of: <original path> sha256:<12 hex digits> -->'"
            )
        elif match.group("path") != en_rel:
            problems.append(f"the header names {match.group('path')}, the original is {en_rel}")
        expected_bar = f"[English]({en_name}) | **简体中文**"
        if lines[1] != expected_bar:
            problems.append(f"line 2 must be the language bar '{expected_bar}'")
        if en_path.is_file():
            expected_en_bar = f"**English** | [简体中文]({zh_name})"
            if first_lines(en_path, 1)[0] != expected_en_bar:
                problems.append(f"{en_rel} must start with the language bar '{expected_en_bar}'")
        if problems:
            for p in problems:
                print(f"error: {rel}: {p}")
                repofiles.annotate("error", rel, 1, p)
            errors += 1
            continue
        current = original_hash(en_path)
        recorded = match.group("hash")
        if current == recorded:
            print(f"ok: {rel}")
            continue
        if fix:
            raw = zh_path.read_bytes()
            text = raw.decode("utf-8")
            new_text = text.replace(f"sha256:{recorded} -->", f"sha256:{current} -->", 1)
            zh_path.write_bytes(new_text.encode("utf-8"))
            fixed += 1
            print(f"fixed: {rel}: sha256 {recorded} -> {current}")
            continue
        behind += 1
        message = (
            f"{en_rel} changed since this translation was updated (sha256 {current}, header "
            f"{recorded}); update the translation, then run scripts/ci/check_translations.py --fix"
        )
        level = "error" if strict else "warning"
        print(f"{level}: {rel}: {message}")
        repofiles.annotate(level, rel, 1, message)
    print(
        f"{len(translations)} translations: {errors} with errors, {behind} behind"
        + (f", {fixed} hashes updated" if fix else "")
    )
    if errors or (strict and behind):
        return 1
    return 0


def main(argv=None):
    parser = argparse.ArgumentParser(
        description="Check the headers of the *.zh-CN.md translations against their English originals.",
        epilog="See the module documentation at the top of this file for the header format.",
    )
    parser.add_argument("--fix", action="store_true", help="write the originals' current hashes into the headers")
    parser.add_argument("--strict", action="store_true", help="fail when a translation is behind its original")
    parser.add_argument("--root", type=Path, help="repository root (default: found from this script)")
    args = parser.parse_args(argv)
    repofiles.setup_output()
    root = args.root.resolve() if args.root else repofiles.repo_root()
    return check(root, args.fix, args.strict)


if __name__ == "__main__":
    sys.exit(main())
