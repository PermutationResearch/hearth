#!/usr/bin/env python3
"""Refuse a `spawn_agent` description that disagrees with the limits it states.

The tool's description is the contract the model reads: it promises how deep
subagents nest and how many run at once (`tools.rs`, `spawn_agent`). The runner
enforces two constants in `threads/agents.rs` (`MAX_DEPTH`, `MAX_RUNNING`). When
one is raised and the other is not, the model is told a limit that no longer
holds and plans work that will be refused.

This guard reads both sides and refuses a disagreement, or a description it can
no longer find. It does not check that the limits are sensible; that is a review.

USAGE
  scripts/subagent_limit_check.py [--agents FILE] [--tools FILE]

Exit status: 0 consistent; 1 a problem was found; 2 usage error.
"""
from __future__ import annotations

import argparse
import re
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
DEFAULT_AGENTS = ROOT / "crates" / "hearth-control" / "src" / "threads" / "agents.rs"
DEFAULT_TOOLS = ROOT / "crates" / "hearth-control" / "src" / "tools.rs"

CONSTANT = {
    "MAX_DEPTH": re.compile(r"\bMAX_DEPTH\s*:\s*\w+\s*=\s*(\d+)\s*;"),
    "MAX_RUNNING": re.compile(r"\bMAX_RUNNING\s*:\s*\w+\s*=\s*(\d+)\s*;"),
}
SPAWN = re.compile(r'name:\s*"spawn_agent"\s*,\s*description:\s*"((?:[^"\\]|\\.)*)"', re.S)
NESTED = re.compile(r"(\w+)\s+levels?\s+deep", re.I)
AT_ONCE = re.compile(r"(\w+)\s+run\s+at\s+once", re.I)
WORDS = {
    "one": 1, "two": 2, "three": 3, "four": 4, "five": 5,
    "six": 6, "seven": 7, "eight": 8, "nine": 9, "ten": 10,
}


def number(word: str) -> int | None:
    lowered = word.lower()
    if lowered in WORDS:
        return WORDS[lowered]
    return int(word) if word.isdigit() else None


def problems(agents: Path, tools: Path) -> list[str]:
    found: list[str] = []
    source = agents.read_text(encoding="utf-8")
    limits: dict[str, int] = {}
    for name, pattern in CONSTANT.items():
        match = pattern.search(source)
        if not match:
            found.append(f"{agents.name}: cannot find {name}; update this guard if it moved")
        else:
            limits[name] = int(match.group(1))

    spec = SPAWN.search(tools.read_text(encoding="utf-8"))
    if not spec:
        found.append(f"{tools.name}: cannot find the spawn_agent description; update this guard if it moved")
        return found
    description = spec.group(1)

    for name, pattern, phrasing in (
        ("MAX_DEPTH", NESTED, "N levels deep"),
        ("MAX_RUNNING", AT_ONCE, "N run at once"),
    ):
        match = pattern.search(description)
        if not match:
            found.append(f"{tools.name}: spawn_agent no longer says '{phrasing}'; update this guard")
            continue
        if name not in limits:
            continue
        claimed = number(match.group(1))
        if claimed is None:
            found.append(f"{tools.name}: spawn_agent says '{match.group(0)}', which is not a number this guard reads")
        elif claimed != limits[name]:
            found.append(
                f"{tools.name}: spawn_agent says '{match.group(0)}' but {agents.name} sets {name} = {limits[name]}"
            )
    return found


def main(argv: list[str]) -> int:
    parser = argparse.ArgumentParser(description=__doc__.split("\n\n")[0])
    parser.add_argument("--agents", type=Path, default=DEFAULT_AGENTS)
    parser.add_argument("--tools", type=Path, default=DEFAULT_TOOLS)
    args = parser.parse_args(argv)
    if not args.agents.is_file() or not args.tools.is_file():
        print(f"subagent-limit-check: need {args.agents} and {args.tools}", file=sys.stderr)
        return 2
    found = problems(args.agents, args.tools)
    for problem in found:
        print(f"REFUSED    {problem}")
    sys.stdout.flush()
    if found:
        print(f"subagent-limit-check: {len(found)} problem(s)", file=sys.stderr)
        return 1
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
