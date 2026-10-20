#!/usr/bin/env python3
"""Refuse a migration that changes the columns of a trigger-guarded table
without revisiting the guard in the same file.

Several Hearth tables are protected by BEFORE UPDATE triggers that name the
columns they freeze, for example `model_calls_finish_once` (migration 0006)
and `teammates_rules` (0012). Such a column list goes stale silently:

* ADD COLUMN: the new column is not in the list, so it stays writable after
  the row is "finished" or "fixed". Nothing fails; the guarantee just stops
  covering it.
* DROP or RENAME COLUMN: a guard that still reads the old name raises on every
  UPDATE at run time. Empty test databases never exercise the path.

Company OS hit the whole-row variant of this three times (its
`scripts/ledger-column-guard.mjs`); this is the Hearth version.

The guarded tables come from the migrations themselves: every table with a
BEFORE UPDATE trigger whose function reads `NEW.<column>` or `OLD.<column>`.
A guard that compares the whole row (`to_jsonb(NEW)`, `NEW IS DISTINCT FROM
OLD`) freezes new columns on its own, so ADD COLUMN is not refused there.
A guard that reads no columns (an append-only trigger) refuses every UPDATE,
so it is not affected either.

A migration that adds a column to a guarded table must, in the same file,
either replace every column-list guard function of that table
(`CREATE OR REPLACE FUNCTION <guard>`), or declare the column writable:

    -- hearth:mutable-column <table>.<column>: <reason>

Dropping or renaming a column that a guard reads always needs the guard
replaced in the same file; a declaration does not help, because the old
function would fail.

Findings in migrations that are already applied cannot be fixed in place
(migrations are checksummed), so the baseline file lists them. A baselined
finding is reported but does not fail. A baseline entry that no longer
matches anything fails a full run, so the list cannot rot.

USAGE
  scripts/ledger_column_guard.py                 # every migration
  scripts/ledger_column_guard.py FILE...         # only these files (commit hook)
  scripts/ledger_column_guard.py --explain       # guarded tables and their columns
  --dir DIR        migrations directory (default crates/hearth-control/migrations)
  --baseline FILE  baseline (default scripts/ledger-column-guard.baseline;
                   --baseline '' for none)

Exit status: 0 nothing refused; 1 a migration was refused or a baseline entry
is stale; 2 usage error.
"""
from __future__ import annotations

import argparse
import re
import sys
from dataclasses import dataclass, field
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
DEFAULT_DIR = ROOT / "crates" / "hearth-control" / "migrations"
DEFAULT_BASELINE = ROOT / "scripts" / "ledger-column-guard.baseline"

IDENT = r'(?:"[^"]+"|[A-Za-z_][A-Za-z0-9_$]*)'
QUALIFIED = rf"{IDENT}(?:\s*\.\s*{IDENT})?"
DECLARATION = re.compile(
    r"--[ \t]*hearth:mutable-column[ \t]+([A-Za-z_][\w$]*)\.([A-Za-z_][\w$]*)[ \t]*:?[ \t]*(.*)$",
    re.MULTILINE,
)


def name(raw: str) -> str:
    """Lower-case an identifier, dropping quotes and a schema prefix."""
    parts = [p.strip() for p in raw.split(".")]
    last = parts[-1]
    if last.startswith('"') and last.endswith('"'):
        return last[1:-1]
    return last.lower()


def statements(sql: str) -> list[str]:
    """Split SQL on top-level semicolons, with comments blanked out.

    Quoted strings, quoted identifiers and dollar-quoted bodies are kept
    intact, so a semicolon or `--` inside a function body splits nothing.
    """
    out: list[str] = []
    buf: list[str] = []
    i, n = 0, len(sql)
    while i < n:
        c = sql[i]
        if sql.startswith("--", i):
            end = sql.find("\n", i)
            end = n if end < 0 else end
            buf.append(" ")
            i = end
        elif sql.startswith("/*", i):
            end = sql.find("*/", i + 2)
            end = n if end < 0 else end + 2
            buf.append(" ")
            i = end
        elif c in ("'", '"'):
            j = i + 1
            while j < n:
                if sql[j] == c:
                    if j + 1 < n and sql[j + 1] == c:
                        j += 2
                        continue
                    break
                j += 1
            buf.append(sql[i : j + 1])
            i = j + 1
        elif c == "$":
            m = re.match(r"\$([A-Za-z_][A-Za-z0-9_]*)?\$", sql[i:])
            if m:
                tag = m.group(0)
                end = sql.find(tag, i + len(tag))
                end = n if end < 0 else end + len(tag)
                buf.append(sql[i:end])
                i = end
            else:
                buf.append(c)
                i += 1
        elif c == ";":
            text = "".join(buf).strip()
            if text:
                out.append(text)
            buf = []
            i += 1
        else:
            buf.append(c)
            i += 1
    text = "".join(buf).strip()
    if text:
        out.append(text)
    return out


def top_level_split(text: str) -> list[str]:
    """Split on commas outside parentheses and quotes."""
    parts, buf, depth, quote = [], [], 0, None
    for c in text:
        if quote:
            buf.append(c)
            if c == quote:
                quote = None
        elif c in ("'", '"'):
            quote = c
            buf.append(c)
        elif c == "(":
            depth += 1
            buf.append(c)
        elif c == ")":
            depth -= 1
            buf.append(c)
        elif c == "," and depth == 0:
            parts.append("".join(buf).strip())
            buf = []
        else:
            buf.append(c)
    if "".join(buf).strip():
        parts.append("".join(buf).strip())
    return parts


@dataclass
class Function:
    columns: set[str]
    whole_row: bool

    @property
    def column_list(self) -> bool:
        """Names the columns it freezes, so a new column escapes it."""
        return bool(self.columns) and not self.whole_row


FUNCTION_RE = re.compile(rf"^CREATE\s+(?:OR\s+REPLACE\s+)?FUNCTION\s+({QUALIFIED})\s*\(", re.I)
DROP_FUNCTION_RE = re.compile(rf"^DROP\s+FUNCTION\s+(?:IF\s+EXISTS\s+)?({QUALIFIED})", re.I)
TRIGGER_RE = re.compile(
    rf"^CREATE\s+(?:OR\s+REPLACE\s+)?(?:CONSTRAINT\s+)?TRIGGER\s+({IDENT})\s+"
    rf"(BEFORE|AFTER|INSTEAD\s+OF)\s+(.+?)\s+ON\s+({QUALIFIED})\s.*?"
    rf"EXECUTE\s+(?:FUNCTION|PROCEDURE)\s+({QUALIFIED})\s*\(",
    re.I | re.S,
)
DROP_TRIGGER_RE = re.compile(
    rf"^DROP\s+TRIGGER\s+(?:IF\s+EXISTS\s+)?({IDENT})\s+ON\s+({QUALIFIED})", re.I
)
ALTER_RE = re.compile(
    rf"^ALTER\s+TABLE\s+(?:IF\s+EXISTS\s+)?(?:ONLY\s+)?({QUALIFIED})\s+(.*)$", re.I | re.S
)
COLUMN_REF = re.compile(r'\b(?:new|old)\s*\.\s*("[^"]+"|[A-Za-z_][\w$]*)', re.I)
WHOLE_ROW = re.compile(
    r"to_jsonb?\s*\(\s*(?:new|old)\s*\)|row_to_json\s*\(\s*(?:new|old)\s*\)"
    r"|\b(?:new|old)\s+is\s+(?:not\s+)?distinct\s+from\s+(?:new|old)\b|\b(?:new|old)\s*\.\s*\*",
    re.I,
)
CONSTRAINT_WORDS = {"constraint", "primary", "unique", "check", "foreign", "exclude"}


def parse_function(stmt: str) -> Function:
    m = re.search(r"(\$[A-Za-z_]*\$)(.*?)\1", stmt, re.S)
    body = m.group(2) if m else stmt
    columns = {name(c) for c in COLUMN_REF.findall(body)}
    return Function(columns=columns, whole_row=bool(WHOLE_ROW.search(body)))


@dataclass
class Change:
    action: str  # add | drop | rename
    table: str
    column: str


def alter_changes(stmt: str) -> tuple[list[Change], tuple[str, str] | None]:
    """Column changes of one ALTER TABLE, and a table rename if any."""
    m = ALTER_RE.match(stmt)
    if not m:
        return [], None
    table = name(m.group(1))
    changes: list[Change] = []
    renamed = None
    for action in top_level_split(m.group(2)):
        words = action.split()
        if not words:
            continue
        verb = words[0].lower()
        rest = words[1:]
        if verb == "add":
            if rest and rest[0].lower() in CONSTRAINT_WORDS:
                continue
            if rest and rest[0].lower() == "column":
                rest = rest[1:]
            if len(rest) >= 3 and [w.lower() for w in rest[:3]] == ["if", "not", "exists"]:
                rest = rest[3:]
            if rest:
                changes.append(Change("add", table, name(rest[0])))
        elif verb == "drop":
            if rest and rest[0].lower() in CONSTRAINT_WORDS:
                continue
            if rest and rest[0].lower() == "column":
                rest = rest[1:]
            if len(rest) >= 2 and [w.lower() for w in rest[:2]] == ["if", "exists"]:
                rest = rest[2:]
            if rest:
                changes.append(Change("drop", table, name(rest[0])))
        elif verb == "rename":
            if rest and rest[0].lower() == "to" and len(rest) >= 2:
                renamed = (table, name(rest[1]))
            elif rest and rest[0].lower() == "constraint":
                continue
            else:
                if rest and rest[0].lower() == "column":
                    rest = rest[1:]
                if rest:
                    changes.append(Change("rename", table, name(rest[0])))
    return changes, renamed


@dataclass
class Schema:
    functions: dict[str, Function] = field(default_factory=dict)
    # table -> trigger name -> function name, for triggers that fire on UPDATE
    guards: dict[str, dict[str, str]] = field(default_factory=dict)

    def guard_functions(self, table: str) -> dict[str, Function]:
        out = {}
        for fn in self.guards.get(table, {}).values():
            if fn in self.functions:
                out[fn] = self.functions[fn]
        return out


@dataclass
class Finding:
    file: str
    change: Change
    functions: list[str]
    message: str

    @property
    def key(self) -> str:
        return f"{self.file} {self.change.table}.{self.change.column} {self.change.action}"


def check_file(path: Path, schema: Schema) -> list[Finding]:
    """Check one migration against the schema built from the earlier ones,
    then apply it to the schema."""
    raw = path.read_text(encoding="utf-8")
    stmts = statements(raw)
    declared: dict[tuple[str, str], str] = {}
    for table, column, reason in DECLARATION.findall(raw):
        declared[(table.lower(), column.lower())] = reason.strip()
    redefined: set[str] = set()
    new_functions: dict[str, Function] = {}
    for stmt in stmts:
        m = FUNCTION_RE.match(stmt)
        if m:
            fn = name(m.group(1))
            redefined.add(fn)
            new_functions[fn] = parse_function(stmt)

    # Guards known before this file plus triggers this file creates.
    guards_here = {t: dict(g) for t, g in schema.guards.items()}
    for stmt in stmts:
        m = TRIGGER_RE.match(stmt)
        if m and re.search(r"\bupdate\b", m.group(3), re.I):
            guards_here.setdefault(name(m.group(4)), {})[name(m.group(1))] = name(m.group(5))

    findings: list[Finding] = []
    for stmt in stmts:
        changes, _ = alter_changes(stmt)
        for change in changes:
            fns = {}
            for fn in guards_here.get(change.table, {}).values():
                known = schema.functions.get(fn) or new_functions.get(fn)
                if known:
                    fns[fn] = known
            if change.action == "add":
                stale = sorted(fn for fn, f in fns.items() if f.column_list and fn not in redefined)
                if not stale:
                    continue
                reason = declared.get((change.table, change.column))
                if reason is not None and len(reason) >= 3:
                    continue
                why = (
                    "its declaration gives no reason"
                    if reason is not None
                    else f"replace {', '.join(stale)} in this file, or declare "
                    f"`-- hearth:mutable-column {change.table}.{change.column}: <reason>`"
                )
                findings.append(
                    Finding(
                        path.name,
                        change,
                        stale,
                        f"adds {change.table}.{change.column}, which the column-list "
                        f"guard {', '.join(stale)} does not freeze; {why}",
                    )
                )
            else:
                stale = sorted(
                    fn for fn, f in fns.items() if change.column in f.columns and fn not in redefined
                )
                if stale:
                    findings.append(
                        Finding(
                            path.name,
                            change,
                            stale,
                            f"{change.action}s {change.table}.{change.column}, which "
                            f"{', '.join(stale)} reads, so every UPDATE would fail at run "
                            f"time; replace {', '.join(stale)} in this file",
                        )
                    )

    # Apply the file to the schema, in statement order.
    for stmt in stmts:
        if m := FUNCTION_RE.match(stmt):
            schema.functions[name(m.group(1))] = parse_function(stmt)
        elif m := DROP_FUNCTION_RE.match(stmt):
            schema.functions.pop(name(m.group(1)), None)
        elif m := TRIGGER_RE.match(stmt):
            if re.search(r"\bupdate\b", m.group(3), re.I):
                schema.guards.setdefault(name(m.group(4)), {})[name(m.group(1))] = name(m.group(5))
        elif m := DROP_TRIGGER_RE.match(stmt):
            schema.guards.get(name(m.group(2)), {}).pop(name(m.group(1)), None)
        else:
            _, renamed = alter_changes(stmt)
            if renamed and renamed[0] in schema.guards:
                schema.guards[renamed[1]] = schema.guards.pop(renamed[0])
    return findings


def migrations(directory: Path) -> list[Path]:
    return sorted(p for p in directory.glob("*.sql") if p.is_file())


def load_baseline(path: Path | None) -> set[str]:
    if path is None or not path.exists():
        return set()
    keys = set()
    for line in path.read_text(encoding="utf-8").splitlines():
        line = line.split("#", 1)[0].strip()
        if line:
            keys.add(" ".join(line.split()))
    return keys


def main(argv: list[str]) -> int:
    parser = argparse.ArgumentParser(add_help=True, description=__doc__.split("\n\n")[0])
    parser.add_argument("files", nargs="*")
    parser.add_argument("--dir", type=Path, default=DEFAULT_DIR)
    parser.add_argument("--baseline", default=str(DEFAULT_BASELINE))
    parser.add_argument("--explain", action="store_true")
    args = parser.parse_args(argv)

    directory = args.dir.resolve()
    if not directory.is_dir():
        print(f"ledger-column-guard: no migrations directory {directory}", file=sys.stderr)
        return 2
    baseline = load_baseline(Path(args.baseline) if args.baseline else None)
    selected = None
    if args.files:
        selected = set()
        for f in args.files:
            p = Path(f).resolve()
            if p.parent == directory and p.suffix == ".sql":
                selected.add(p.name)

    schema = Schema()
    findings: list[Finding] = []
    for path in migrations(directory):
        found = check_file(path, schema)
        if selected is None or path.name in selected:
            findings.extend(found)

    if args.explain:
        for table in sorted(schema.guards):
            for fn, f in sorted(schema.guard_functions(table).items()):
                if f.whole_row:
                    kind = "whole row"
                elif f.columns:
                    kind = "columns " + ", ".join(sorted(f.columns))
                else:
                    kind = "reads no columns"
                print(f"{table}: {fn} ({kind})")

    failed = 0
    matched = set()
    for finding in findings:
        if finding.key in baseline:
            matched.add(finding.key)
            print(f"baselined  {finding.file}: {finding.message}")
        else:
            failed += 1
            print(f"REFUSED    {finding.file}: {finding.message}")
    if selected is None:
        for key in sorted(baseline - matched):
            failed += 1
            print(f"STALE      baseline entry no longer matches a finding: {key}")
    sys.stdout.flush()
    if failed:
        print(f"ledger-column-guard: {failed} problem(s)", file=sys.stderr)
        return 1
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
