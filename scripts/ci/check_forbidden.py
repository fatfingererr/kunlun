#!/usr/bin/env python3
"""Look for machine- and network-specific strings that must not be committed.

Generic patterns (always checked):

  windows-user-path   a Windows profile path: drive letter, Users folder, account name
  macos-user-path     a macOS home folder path: /Users/<account name>
  ca-dir              a drive-letter path to a local folder named after the gateway CA (kunlun + "-ca")
  tailnet-name        a Tailscale MagicDNS name (the ts.net domain)
  cgnat-address       an IPv4 address in 100.64.0.0/10, the range of Tailscale and carrier-grade NAT
  private-address     an IPv4 address in 10.0.0.0/8, 172.16.0.0/12 or 192.168.0.0/16 (RFC 1918)
  ssh-target          an ssh-style <user>@<host> with a bare host name (no domain), or a .local/.lan host

Placeholders pass: angle-bracket names (<you>, <user>@<gateway-host>), environment variables
(%USERNAME%, $HOME), the RFC 5737 documentation addresses (192.0.2.0/24, 198.51.100.0/24,
203.0.113.0/24), and the generic host names `host`, `hostname`, `localhost`, `example`.

The few deliberate uses (example addresses in tests and in help texts) are listed in ALLOWED
below, each by file, pattern and exact text; anything else fails the check. Add an entry only
for a value that is clearly an example, never for a real address or host.

Maintainers can also check a private list of exact strings (real host names, addresses, user
names, data-source domains) that is kept outside the repository:

    python scripts/ci/check_forbidden.py --extra-list <path of the private list>

The list holds one string per line, matched case-sensitively as plain text like `grep -F -f`;
empty lines are skipped. The ALLOWED entries do not apply to it.

Options:
  --extra-list FILE   also look for the exact strings of FILE (repeatable)
  --root DIR          the repository root (default: found from this script's location)

Exit status: 0 nothing found, 1 findings, 2 bad usage (such as an unreadable list).
"""

import argparse
import fnmatch
import re
import sys
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
import repofiles  # noqa: E402

_NAME = r"[^\\/\s\"'`<>%$*?|:{}()\[\],;]+"

PATTERNS = [
    ("windows-user-path", re.compile(r"\b[A-Za-z]:(?:\\\\|\\|/)+Users(?:\\\\|\\|/)+" + _NAME)),
    ("macos-user-path", re.compile(r"(?<![\w.:-])/Users/" + _NAME)),
    ("ca-dir", re.compile(r"\b[A-Za-z]:(?:\\\\|\\|/)+kunlun-ca\b", re.IGNORECASE)),
    ("tailnet-name", re.compile(r"[A-Za-z0-9.-]*\.ts\.net\b", re.IGNORECASE)),
    (
        "cgnat-address",
        re.compile(r"(?<![\d.])100\.(?:6[4-9]|[7-9]\d|1[01]\d|12[0-7])\.\d{1,3}\.\d{1,3}(?!\.?\d)"),
    ),
    (
        "private-address",
        re.compile(
            r"(?<![\d.])(?:10\.\d{1,3}|172\.(?:1[6-9]|2\d|3[01])|192\.168)\.\d{1,3}\.\d{1,3}(?!\.?\d)"
        ),
    ),
    (
        "ssh-target",
        re.compile(
            r"(?<![\w.+/@:-])[A-Za-z_][\w.-]*@(?P<host>[A-Za-z][\w-]*)(?:\.(?:local|lan|home|internal))?(?![\w.@-])"
        ),
    ),
]

PLACEHOLDER_HOSTS = {"host", "hostname", "localhost", "example"}

# This file names the allowed example values below, so only the private list is checked in it.
SELF = "scripts/ci/check_forbidden.py"

# Deliberate example values: (file path or glob, pattern, exact matched text, why it is allowed).
ALLOWED = [
    # The trading App explains connection failures with an example VPN address (its help texts,
    # the tests of those texts, and the user guide).
    ("apps/kunlun-trading-app/package/README.md", "cgnat-address", "100.64.0.7", "example VPN address"),
    ("apps/kunlun-trading-app/src/config.rs", "cgnat-address", "100.64.0.7", "example VPN address"),
    ("apps/kunlun-trading-app/src/i18n.rs", "cgnat-address", "100.64.0.7", "example VPN address"),
    ("apps/kunlun-trading-app/src/ui/about.rs", "cgnat-address", "100.64.0.7", "example VPN address"),
    ("apps/kunlun-trading-app/src/ui/login.rs", "cgnat-address", "100.64.0.7", "example VPN address"),
    ("apps/kunlun-trading-app/src/ui/status_bar.rs", "cgnat-address", "100.64.0.7", "example VPN address"),
    # The connection-profile helpers describe which addresses and names a VPN uses.
    ("scripts/dev/app-connection.ps1", "cgnat-address", "100.64.0.0", "start of the CGNAT range"),
    ("scripts/dev/app-connection.ps1", "tailnet-name", ".ts.net", "the MagicDNS domain in a comment"),
    ("scripts/dev/app-connection.sh", "cgnat-address", "100.64.0.0", "start of the CGNAT range"),
    ("scripts/dev/app-connection.sh", "tailnet-name", ".ts.net", "the MagicDNS domain in a comment"),
    # Peer addresses of unit tests (any non-loopback address).
    ("apps/kunlun-trading-app/src/app/tests.rs", "private-address", "10.0.0.1", "test peer"),
    ("apps/kunlun-trading-app/src/bridge.rs", "private-address", "10.0.0.1", "test peer"),
    ("common/src/data_log/config.rs", "private-address", "10.0.0.5", "test address"),
    ("libs/kunlun-system-schema/src/catalog.rs", "private-address", "10.0.0.8", "test peer"),
    ("services/account/src/config.rs", "private-address", "10.0.0.3", "test address"),
    ("services/data/src/app/mod.rs", "private-address", "10.0.0.5", "test address"),
    ("services/data/src/log/intake.rs", "private-address", "10.0.0.9", "test peer"),
    ("services/data/tests/intake.rs", "private-address", "10.255.255.254", "unreachable test address"),
    ("services/data/tests/system_store.rs", "private-address", "10.0.0.9", "test peer"),
    ("services/position/src/intake/server.rs", "private-address", "10.0.0.1", "test peer"),
    ("services/quote/src/core/server.rs", "private-address", "10.0.0.1", "test peer"),
    ("services/system/src/risk/events.rs", "private-address", "10.0.0.2", "test peer"),
    ("services/system/src/tasks/testkit.rs", "private-address", "10.0.0.9", "test peer"),
    # A test of database file paths with blanks and special characters.
    ("libs/kunlun-db/src/target.rs", "windows-user-path", "C:\\\\Users\\\\x", "test path"),
    # Notation of a subscriber (service and channel names), not an ssh target.
    ("services/system/src/account_registry.rs", "ssh-target", "service@channel", "notation"),
    # Test passwords with a character that connection URLs do not allow.
    ("libs/kunlun-db/src/config.rs", "ssh-target", "p@ss", "test password"),
    ("services/data/src/config.rs", "ssh-target", "p@ss", "test password"),
    ("services/quote/src/config.rs", "ssh-target", "p@ss", "test password"),
]


def allowed(path, pattern_id, text):
    for glob, pid, value, _why in ALLOWED:
        if pid == pattern_id and value == text and fnmatch.fnmatchcase(path, glob):
            return True
    return False


def is_placeholder(pattern_id, match):
    if pattern_id == "ssh-target":
        return match.group("host").lower() in PLACEHOLDER_HOSTS
    return False


def read_text(path):
    data = path.read_bytes()
    if b"\0" in data[:8192]:
        return None  # binary
    try:
        return data.decode("utf-8-sig")
    except UnicodeDecodeError:
        return None


def load_lists(paths):
    strings = []
    for p in paths:
        try:
            lines = Path(p).read_bytes().decode("utf-8-sig").splitlines()
        except (OSError, UnicodeDecodeError) as err:
            print(f"error: cannot read {p}: {err}", file=sys.stderr)
            raise SystemExit(2)
        strings.extend(line for line in lines if line.strip())
    return strings


def check(root, extra):
    findings = 0
    used_allowances = set()
    scanned = 0
    for rel in repofiles.list_files(root):
        text = read_text(root / rel)
        if text is None:
            continue
        scanned += 1
        patterns = [] if rel == SELF else PATTERNS
        for number, line in enumerate(text.split("\n"), 1):
            for pattern_id, regex in patterns:
                for m in regex.finditer(line):
                    if is_placeholder(pattern_id, m):
                        continue
                    if allowed(rel, pattern_id, m.group(0)):
                        used_allowances.add((pattern_id, m.group(0), rel))
                        continue
                    findings += 1
                    print(f"{rel}:{number}: {pattern_id}: {m.group(0)}")
                    repofiles.annotate("error", rel, number, f"{pattern_id}: {m.group(0)}")
            for s in extra:
                if s in line:
                    findings += 1
                    # The private list stays private: name the line, not the string.
                    print(f"{rel}:{number}: private list entry found")
    print(
        f"{scanned} text files scanned with {len(PATTERNS)} patterns"
        + (f" and {len(extra)} private strings" if extra else "")
        + f": {findings} findings"
    )
    return 1 if findings else 0


def main(argv=None):
    parser = argparse.ArgumentParser(
        description="Look for user paths, private network addresses, VPN names and ssh targets in the repository."
    )
    parser.add_argument(
        "--extra-list", action="append", default=[], metavar="FILE",
        help="file of exact strings (one per line) that must not appear; repeatable",
    )
    parser.add_argument("--root", type=Path, help="repository root (default: found from this script)")
    args = parser.parse_args(argv)
    repofiles.setup_output()
    root = args.root.resolve() if args.root else repofiles.repo_root()
    return check(root, load_lists(args.extra_list))


if __name__ == "__main__":
    sys.exit(main())
