"""File listing shared by the repository checks in scripts/ci.

The checks look at the files git would commit: the tracked files plus the new files that no
ignore rule excludes, so a check run before `git add` sees the same set as CI sees after the
push. Outside a git checkout (an exported source tree) the directory tree is walked instead,
skipping build output, dependencies and local-only folders.
"""

import os
import subprocess
import sys
from pathlib import Path

# Folders never scanned when the tree is walked without git.
WALK_SKIP_DIRS = {
    ".git", ".claude", "target", "node_modules", "dist", "dist-ssr", "thoughts", "logs", "data",
    ".tanstack", ".vscode", ".idea", "__pycache__", "coverage",
}


def repo_root(start=None):
    """The repository root: the folder holding Cargo.toml and scripts/ci above this file."""
    here = Path(start) if start else Path(__file__).resolve().parent
    for candidate in [here, *here.parents]:
        if (candidate / "Cargo.toml").is_file() and (candidate / "scripts" / "ci").is_dir():
            return candidate
    raise SystemExit("cannot find the repository root (a folder with Cargo.toml and scripts/ci)")


def _git_files(root):
    try:
        out = subprocess.run(
            ["git", "-C", str(root), "ls-files", "-z", "--cached", "--others", "--exclude-standard"],
            check=True,
            capture_output=True,
        ).stdout
    except (OSError, subprocess.CalledProcessError):
        return None
    names = sorted({n for n in out.decode("utf-8", "surrogateescape").split("\0") if n})
    # Files deleted from the working tree but still in the index are not part of the next commit.
    return [n for n in names if (root / n).is_file()]


def _walked_files(root):
    found = []
    for dirpath, dirnames, filenames in os.walk(root):
        dirnames[:] = sorted(d for d in dirnames if d not in WALK_SKIP_DIRS)
        for name in filenames:
            rel = (Path(dirpath) / name).relative_to(root)
            found.append(rel.as_posix())
    return sorted(found)


def list_files(root):
    """Repository-relative POSIX paths of the files to check, sorted."""
    root = Path(root)
    files = _git_files(root)
    return files if files is not None else _walked_files(root)


def setup_output():
    """UTF-8 output whatever the console or pipe encoding, so paths and Chinese text never fail to print."""
    for stream in (sys.stdout, sys.stderr):
        if hasattr(stream, "reconfigure"):
            stream.reconfigure(encoding="utf-8", errors="replace")


def in_github_actions():
    return os.environ.get("GITHUB_ACTIONS") == "true"


def annotate(level, path, line, message):
    """A GitHub Actions annotation (shown on the pull request) when running there; nothing else."""
    if in_github_actions():
        loc = f"file={path},line={line}" if line else f"file={path}"
        text = message.replace("%", "%25").replace("\r", "%0D").replace("\n", "%0A")
        print(f"::{level} {loc}::{text}")
