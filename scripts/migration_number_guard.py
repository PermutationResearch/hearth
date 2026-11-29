#!/usr/bin/env python3
"""Refuse a control-plane migration set whose numbers or registration disagree.

The control plane embeds its migrations one by one in
`crates/hearth-control/src/db.rs` (`MIGRATIONS`, each with `version`, `name` and
`include_str!("../migrations/NNNN_name.sql")`) and records the version and
SHA-256 of each one it applies. Two sessions writing migrations in one tree can
each pick the next free number, and a file that `db.rs` does not list is never
applied at all. Neither shows up until a database meets both. This guard
checks, from the files alone:

* every file in the directory is named `NNNN_name.sql` (four digits);
* no two files share a number;
* `db.rs` lists every file exactly once, and every listed file exists;
* each entry's `version` and `name` match its file name, and versions are unique.
* a listed migration's header does not call its number provisional: registering
  one applies it, and a provisional number collides when another session takes
  the same number.

Ordering and gaps are not checked here; the migration runner owns those.

USAGE
  scripts/migration_number_guard.py [--dir DIR] [--registry FILE]

Exit status: 0 consistent; 1 a problem was found; 2 usage error.
"""
from __future__ import annotations

import argparse
import re
import sys
from collections import Counter
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
DEFAULT_DIR = ROOT / "crates" / "hearth-control" / "migrations"
DEFAULT_REGISTRY = ROOT / "crates" / "hearth-control" / "src" / "db.rs"

FILE_NAME = re.compile(r"^(\d{4})_([a-z0-9_]+)\.sql$")
ENTRY = re.compile(
    r"Migration\s*\{\s*version:\s*(\d+)\s*,\s*name:\s*\"([^\"]*)\"\s*,\s*"
    r"sql:\s*include_str!\(\s*\"\.\./migrations/([^\"]+)\"\s*\)\s*,?\s*\}",
    re.S,
)
# A migration whose number is not settled says so in its header (0088 on
# `claude/self-improvement-pr2-restored` does). Only the header is read: a body
# may legitimately discuss provisional behavior.
PROVISIONAL = re.compile(r"(?i)provisional\s+(?:migration\s+)?number")
HEADER_LINES = 40


def problems(directory: Path, registry: Path) -> list[str]:
    found: list[str] = []
    files = sorted(p.name for p in directory.glob("*.sql") if p.is_file())
    numbers: Counter[str] = Counter()
    for f in files:
        m = FILE_NAME.match(f)
        if not m:
            found.append(f"{f}: name is not NNNN_lower_snake.sql")
            continue
        numbers[m.group(1)] += 1
    for number, count in sorted(numbers.items()):
        if count > 1:
            same = [f for f in files if f.startswith(number + "_")]
            found.append(f"number {number} is used by {count} files: {', '.join(same)}")

    text = registry.read_text(encoding="utf-8")
    entries = ENTRY.findall(text)
    if text.count("include_str!(\"../migrations/") != len(entries):
        found.append(
            f"{registry.name}: {text.count('include_str!(\"../migrations/')} migration includes, "
            f"but only {len(entries)} read as `Migration {{ version, name, sql }}`; "
            "update this guard if the format changed"
        )
    listed = Counter(path for _, _, path in entries)
    versions = Counter(int(v) for v, _, _ in entries)
    for path, count in sorted(listed.items()):
        if count > 1:
            found.append(f"{registry.name} lists {path} {count} times")
        if path not in files:
            found.append(f"{registry.name} lists {path}, which does not exist")
    for f in files:
        if f not in listed and FILE_NAME.match(f):
            found.append(f"{f} is not listed in {registry.name}, so it is never applied")
    for f in files:
        if f not in listed or not FILE_NAME.match(f):
            continue
        header = (directory / f).read_text(encoding="utf-8", errors="replace").splitlines()[:HEADER_LINES]
        if any(PROVISIONAL.search(line) for line in header):
            found.append(
                f"{f}: header says PROVISIONAL NUMBER and {registry.name} registers it, "
                "so it would be applied; settle the number and its registration together"
            )
    for version, count in sorted(versions.items()):
        if count > 1:
            found.append(f"{registry.name} has {count} entries with version {version}")
    for version, label, path in entries:
        m = FILE_NAME.match(path)
        if not m:
            continue
        if int(m.group(1)) != int(version):
            found.append(f"{registry.name}: {path} is registered as version {version}")
        if m.group(2) != label:
            found.append(f"{registry.name}: {path} is registered with name \"{label}\"")
    return found


def main(argv: list[str]) -> int:
    parser = argparse.ArgumentParser(description=__doc__.split("\n\n")[0])
    parser.add_argument("--dir", type=Path, default=DEFAULT_DIR)
    parser.add_argument("--registry", type=Path, default=DEFAULT_REGISTRY)
    args = parser.parse_args(argv)
    if not args.dir.is_dir() or not args.registry.is_file():
        print(f"migration-number-guard: need {args.dir} and {args.registry}", file=sys.stderr)
        return 2
    found = problems(args.dir, args.registry)
    for p in found:
        print(f"REFUSED    {p}")
    sys.stdout.flush()
    if found:
        print(f"migration-number-guard: {len(found)} problem(s)", file=sys.stderr)
        return 1
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
