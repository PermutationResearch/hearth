#!/usr/bin/env python3
"""Check experimental engineering records against a Git baseline."""
import argparse
import json
import math
from pathlib import Path
import statistics
import subprocess
import sys

PREFIX = "experiments/hearth-script/"
DECISIONS = PREFIX + "DECISIONS.md"
FAILURES = PREFIX + "known-failures.json"


def git(*args):
    return subprocess.run(["git", *args], check=True, stdout=subprocess.PIPE,
                          stderr=subprocess.PIPE)


def baseline(ref, name):
    if not git("ls-tree", "--name-only", ref, "--", name).stdout:
        return None
    return git("show", f"{ref}:{name}").stdout


def failure_set(data, source):
    try:
        values = json.loads(data)
    except (ValueError, UnicodeDecodeError) as error:
        raise ValueError(f"{source}: invalid JSON: {error}") from error
    if not isinstance(values, list) or any(not isinstance(v, str) or not v.strip() for v in values):
        raise ValueError(f"{source}: expected a list of nonempty failure IDs")
    if len(values) != len(set(values)):
        raise ValueError(f"{source}: duplicate failure IDs")
    return set(values)


def summary(path):
    data = json.loads(Path(path).read_text(encoding="utf-8"))
    cases = {}
    for name, case in sorted(data["cases"].items()):
        samples = case["samples"]
        if not samples or any(type(value) not in (int, float) or not math.isfinite(value) or value < 0 for value in samples):
            raise ValueError(f"{name}: samples must be nonempty finite nonnegative numbers")
        ordered = sorted(samples)
        cases[name] = {"count": len(ordered), "min": ordered[0],
                       "median": statistics.median(ordered),
                       "p95": ordered[math.ceil(0.95 * len(ordered)) - 1],
                       "max": ordered[-1]}
    if not cases:
        raise ValueError("benchmark must contain cases")
    return {"unit": data["unit"], "cases": cases}


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--base", default="HEAD", help="Git commit used as baseline (default: HEAD)")
    parser.add_argument("--benchmark", help="also summarize retained benchmark samples as JSON")
    args = parser.parse_args()
    try:
        root = Path(git("rev-parse", "--show-toplevel").stdout.decode().strip())
        git("rev-parse", "--verify", f"{args.base}^{{commit}}")
        old_decisions = baseline(args.base, DECISIONS)
        old_failures = baseline(args.base, FAILURES)
        if (old_decisions is None) != (old_failures is None):
            raise ValueError("baseline must contain both policy files or neither")
        decisions = (root / DECISIONS).read_bytes()
        failures = failure_set((root / FAILURES).read_bytes(), FAILURES)
        errors = []
        if old_decisions is not None and not decisions.startswith(old_decisions):
            errors.append("decision log must be append-only")
        previous = failure_set(old_failures, f"{args.base}:{FAILURES}") if old_failures is not None else set()
        additions = failures - previous
        if additions:
            errors.append("known failures may only shrink; added: " + ", ".join(sorted(additions)))
        if errors:
            raise ValueError("; ".join(errors))
        if args.benchmark:
            print(json.dumps(summary(args.benchmark), sort_keys=True))
        else:
            print(f"engineering policy passed against {args.base}; {len(failures)} known failures")
    except (OSError, ValueError, KeyError, TypeError, subprocess.CalledProcessError) as error:
        print(f"engineering policy failed: {error}", file=sys.stderr)
        return 1
    return 0


if __name__ == "__main__":
    sys.exit(main())
