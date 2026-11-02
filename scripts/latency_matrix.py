#!/usr/bin/env python3
"""Summarise latency samples into the comparison matrix.

Reads `samples.csv` rows written by `scripts/latency-matrix.sh`:

    system,operation,iteration,ms,ok,note

and prints one table (operation x system) of `median / p95 ms (n=...)`, or
`not measured` where a system has no sample for that operation. A cell is only
ever filled from measured samples: a missing row is missing, never zero.

The chart is refused with fewer than two systems that measured the same
operation, because a one-system chart is a marketing chart.

    latency_matrix.py --self-check
    latency_matrix.py --summarize DIR [--out DIR/matrix.md]
    latency_matrix.py --compare A/samples.csv B/samples.csv [...]
"""

import argparse
import csv
import io
import math
import statistics
import sys
from collections import defaultdict
from pathlib import Path

# Order and display name of every operation the matrix reports. Missing rows
# for any of these are printed as `not measured`, so a skipped operation is
# visible rather than absent.
OPERATIONS = [
    ("cold_start", "cold machine start (create+start to SSH)"),
    ("machine_create", "  machine create"),
    ("machine_start", "  machine start to SSH"),
    ("wake", "wake of a stopped machine"),
    ("ssh_cert_first_command", "SSH cert + first command (running)"),
    ("tool_roundtrip", "agent tool call, journaled"),
    ("checkpoint", "checkpoint (ZFS snapshot)"),
    ("restore", "restore to checkpoint"),
    ("thread_open_sse", "console thread open to first event"),
]
OP_ORDER = [name for name, _ in OPERATIONS]
SYSTEMS = ["hearth", "codespaces", "gitpod", "coder"]


def rows(handle):
    """system -> operation -> [ms], failed samples excluded but counted."""
    values = defaultdict(lambda: defaultdict(list))
    failures = defaultdict(int)
    for row in csv.DictReader(handle):
        if (row.get("ok") or "").strip().lower() not in ("1", "true", "yes"):
            failures[(row["system"], row["operation"])] += 1
            continue
        values[row["system"]][row["operation"]].append(float(row["ms"]))
    return values, failures


def load(paths):
    """The same, over every samples.csv named on the command line."""
    values = defaultdict(lambda: defaultdict(list))
    failures = defaultdict(int)
    for path in paths:
        with open(path, newline="") as handle:
            found, failed = rows(handle)
        for system, operations in found.items():
            for operation, samples in operations.items():
                values[system][operation].extend(samples)
        for key, count in failed.items():
            failures[key] += count
    return values, failures


def p95(samples):
    """Nearest-rank p95: the smallest value at or above the 95th percentile."""
    ordered = sorted(samples)
    index = max(0, math.ceil(0.95 * len(ordered)) - 1)
    return ordered[index]


def cell(samples):
    if not samples:
        return "not measured"
    return f"{statistics.median(samples):.1f} / {p95(samples):.1f} (n={len(samples)})"


def table(values, systems):
    header = "| operation | " + " | ".join(systems) + " |"
    rule = "|---|" + "---|" * len(systems)
    lines = [header, rule]
    for op in OP_ORDER:
        label = dict(OPERATIONS)[op]
        lines.append(f"| {label} | " + " | ".join(cell(values[s][op]) for s in systems) + " |")
    return "\n".join(lines)


def compare(values, systems):
    """The four largest median gaps between the fastest and slowest system."""
    gaps = []
    for op in OP_ORDER:
        present = [(s, statistics.median(values[s][op])) for s in systems if values[s][op]]
        if len(present) < 2:
            continue
        present.sort(key=lambda pair: pair[1])
        fastest, slowest = present[0], present[-1]
        if fastest[1] > 0:
            gaps.append((slowest[1] / fastest[1], op, fastest, slowest))
    gaps.sort(reverse=True)
    return gaps[:4]


def dot_plot(systems, values):
    """One line per operation, one dot per system, with the sample count."""
    out = []
    for op in OP_ORDER:
        present = [(s, statistics.median(values[s][op]), len(values[s][op])) for s in systems if values[s][op]]
        if len(present) < 2:
            continue
        low = min(m for _, m, _ in present)
        high = max(m for _, m, _ in present)
        span = high - low or 1.0
        width = 48
        marks = [" "] * (width + 1)
        for name, median, n in present:
            where = round((median - low) / span * width)
            marks[where] = name[0].upper()
        out.append(f"{op:<24} {low:8.1f} ms |{''.join(marks)}| {high:8.1f} ms")
    return "\n".join(out)


def main(argv):
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("--self-check", action="store_true")
    parser.add_argument("--summarize", metavar="DIR")
    parser.add_argument("--phases", metavar="DIR",
                        help="summarize phases.csv beside samples.csv")
    parser.add_argument("--compare", nargs="+", metavar="SAMPLES.csv")
    parser.add_argument("--out", metavar="PATH")
    parser.add_argument("--systems", default=",".join(SYSTEMS))
    args = parser.parse_args(argv)

    if args.self_check:
        return self_check()

    if args.summarize:
        values, failures = load([Path(args.summarize) / "samples.csv"])
        systems = [s for s in SYSTEMS if s in values]
        print(table(values, systems))
        for (system, op), count in sorted(failures.items()):
            print(f"\n{system}/{op}: {count} failed sample(s) excluded", file=sys.stderr)
        return 0

    if args.compare:
        if len(args.compare) < 2:
            print("refusing: a comparison needs at least two measured systems", file=sys.stderr)
            return 2
        values, _ = load(args.compare)
        systems = [s for s in args.systems.split(",") if s in values]
        if len(systems) < 2:
            print("refusing: fewer than two systems have samples", file=sys.stderr)
            return 2
        report = table(values, systems) + "\n\nLargest median gaps\n\n" + dot_plot(systems, values)
        for ratio, op, (fast, fast_ms), (slow, slow_ms) in compare(values, systems):
            report += f"\n{op}: {fast} {fast_ms:.1f} ms, {slow} {slow_ms:.1f} ms ({ratio:.1f}x)"
        print(report)
        if args.out:
            Path(args.out).write_text(report + "\n")
        return 0

    if args.phases:
        text = phases_table(Path(args.phases) / "phases.csv")
        print(text)
        if args.out:
            Path(args.out).write_text(text + "\n")
        return 0

    parser.print_help()
    return 2


PHASE_ROWS = [
    ("before the appliance", "appliance_start_ms", "request_ms"),
    ("appliance session", "appliance_end_ms", "appliance_start_ms"),
    ("appliance end to VMM spawn", "vmm_spawned_ms", "appliance_end_ms"),
    ("VMM spawn to SSH ready", "ssh_ready_ms", "vmm_spawned_ms"),
    ("total to SSH ready", "ssh_ready_ms", "request_ms"),
]


def phases(path):
    """kind -> phase label -> [ms], from the host's own start timeline."""
    out = defaultdict(lambda: defaultdict(list))
    uptime = defaultdict(list)
    failed = defaultdict(int)
    with open(path, newline="") as handle:
        for row in csv.DictReader(handle):
            kind = row.get("kind") or "start"
            if (row.get("ok") or "").strip().lower() not in ("1", "true", "yes"):
                failed[kind] += 1
                continue
            for label, end, start in PHASE_ROWS:
                try:
                    out[kind][label].append(float(row[end]) - float(row[start]))
                except (KeyError, TypeError, ValueError):
                    continue
            try:
                uptime[kind].append(float(row["guest_uptime_ms"]))
            except (KeyError, TypeError, ValueError):
                continue
    return out, uptime, failed


def phases_table(path):
    values, uptime, failed = phases(path)
    kinds = [k for k in ("cold", "wake") if k in values]
    if not kinds:
        return "not measured: no successful start timeline in " + str(path)
    lines = ["| phase | " + " | ".join(kinds) + " |", "|---|" + "---|" * len(kinds)]
    for label, _, _ in PHASE_ROWS:
        lines.append(
            "| " + label + " | "
            + " | ".join(cell(values[k][label]) for k in kinds)
            + " |"
        )
    lines.append("| guest uptime at first command | "
                 + " | ".join(cell(uptime[k]) for k in kinds) + " |")
    for kind in sorted(failed):
        lines.append(f"\n{kind}: {failed[kind]} failed start(s) excluded")
    return "\n".join(lines)


def self_check():
    """Known samples through the same code the matrix uses."""
    samples = [float(n) for n in range(1, 21)]  # 1..20
    assert statistics.median(samples) == 10.5
    assert p95(samples) == 19.0, p95(samples)
    assert p95([5.0]) == 5.0
    assert cell([]) == "not measured"
    assert cell([1.0, 3.0]) == "2.0 / 3.0 (n=2)"

    values = defaultdict(lambda: defaultdict(list))
    values["hearth"]["wake"] = [100.0, 200.0, 300.0]
    values["codespaces"]["wake"] = [50.0, 60.0]
    text = table(values, ["hearth", "codespaces"])
    assert "200.0 / 300.0 (n=3)" in text, text
    assert "| not measured |" in text, text
    gaps = compare(values, ["hearth", "codespaces"])
    assert gaps and gaps[0][1] == "wake", gaps

    # A failed sample never enters the statistics: it is counted, not timed.
    text = (
        "system,operation,iteration,ms,ok,note\n"
        "hearth,wake,1,10,1,\"\"\n"
        "hearth,wake,2,20,0,\"failed\"\n"
    )
    found, failed = rows(io.StringIO(text))
    assert found["hearth"]["wake"] == [10.0], found
    assert failed[("hearth", "wake")] == 1, failed

    print("self-check ok: median, nearest-rank p95, cells, gaps, missing cells")
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
