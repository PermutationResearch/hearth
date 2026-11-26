#!/usr/bin/env python3
"""Nested VM types that a qualification run accepts (decision H-6).

A hosted Hearth runs on nested-virtualization cloud VMs. A provider and VM type
are qualified when the preflight, the slice-1 smoke and both C02 steps passed
on that type and the run's log is committed
(docs/decisions/hosting.md, 2026-11-26). The registry
`docs/verification/qualified-vm-types.json` lists those types:

    {"types": {"<id>": {
        "provider": "...", "vm_type": "...", "location": "...",
        "virt": "<systemd-detect-virt>",
        "sys_vendor": "<DMI sys_vendor>", "product_name": "<DMI product_name>",
        "vcpus": 8, "memory_mib_min": 15800,
        "evidence": "docs/verification/<gate run>/README.md"}}}

`match` is what `gate-host-preflight.sh --qualify --vm-type ID` runs. It
compares the host it is given with the entry: `virt`, `sys_vendor`,
`product_name` and `vcpus` exactly, memory at least `memory_mib_min`. The match
catches a wrong `--vm-type`; it does not authenticate the provider, whose VM
reports these values itself. With `--candidate`, an unregistered type passes as
the first gate run that will become its evidence.

`check` is the commit-time guard: the registry in the index is well formed, and
every entry's evidence is a file in the index, so it is committed with it.

USAGE
  qualified_vm_types.py match --registry FILE --root DIR --id ID --virt V
      --sys-vendor S --product-name P --vcpus N --memory-mib M [--candidate]
  qualified_vm_types.py check [--root DIR]

`match` prints one line and exits 0 when the host passes, 1 when it fails.
`check` exits 0 when the registry is sound, 1 on a problem, 2 on a git failure.
"""
from __future__ import annotations

import argparse
import json
import re
import subprocess
import sys
from pathlib import Path, PurePosixPath

ROOT = Path(__file__).resolve().parent.parent
REGISTRY = "docs/verification/qualified-vm-types.json"
EVIDENCE_DIR = PurePosixPath("docs/verification")
ID = re.compile(r"^[a-z0-9][a-z0-9.-]*$")
TEXT_FIELDS = ("provider", "vm_type", "location", "virt", "sys_vendor", "product_name", "evidence")
NUMBER_FIELDS = ("vcpus", "memory_mib_min")


def parse(text):
    """The registry's entries by id; ValueError names the first problem."""
    try:
        data = json.loads(text)
    except json.JSONDecodeError as error:
        raise ValueError(f"not JSON: {error}") from None
    if not isinstance(data, dict) or set(data) != {"types"} or not isinstance(data["types"], dict):
        raise ValueError('the top level must be {"types": {...}}')
    for name, entry in data["types"].items():
        if not ID.match(name):
            raise ValueError(f"id {name!r} must be lowercase letters, digits, dots and dashes")
        if not isinstance(entry, dict) or set(entry) != set(TEXT_FIELDS + NUMBER_FIELDS):
            raise ValueError(f"{name}: needs exactly {', '.join(TEXT_FIELDS + NUMBER_FIELDS)}")
        for field in TEXT_FIELDS:
            if not isinstance(entry[field], str) or not entry[field].strip():
                raise ValueError(f"{name}: {field} must be a non-empty string")
        for field in NUMBER_FIELDS:
            value = entry[field]
            if not isinstance(value, int) or isinstance(value, bool) or value <= 0:
                raise ValueError(f"{name}: {field} must be a positive integer")
        if entry["virt"] == "none":
            raise ValueError(f"{name}: virt is none, which is not a nested VM")
        evidence = PurePosixPath(entry["evidence"])
        if evidence.is_absolute() or ".." in evidence.parts or EVIDENCE_DIR not in evidence.parents:
            raise ValueError(f"{name}: evidence must be a path under {EVIDENCE_DIR}/")
    return data["types"]


def match(types, root, name, host, candidate):
    """(passed, message) for a host claiming to be VM type `name`."""
    entry = types.get(name)
    if candidate:
        if entry is not None:
            return False, f"{name} is already a qualified VM type; run without --candidate"
        return True, (
            f"candidate nested VM type {name} under {host['virt']}: this run qualifies nothing "
            f"until its logs and a {REGISTRY} entry built from the identity line are committed"
        )
    if entry is None:
        return False, (
            f"{name} is not a qualified nested VM type in {REGISTRY} "
            "(its first gate run adds --candidate)"
        )
    differences = [
        f"{field} expected {entry[field]!r}, found {host[field]!r}"
        for field in ("virt", "sys_vendor", "product_name", "vcpus")
        if host[field] != entry[field]
    ]
    if host["memory_mib"] < entry["memory_mib_min"]:
        differences.append(
            f"memory {host['memory_mib']} MiB is below {name}'s {entry['memory_mib_min']} MiB"
        )
    if differences:
        return False, f"this host does not match {name}: " + "; ".join(differences)
    if not (Path(root) / entry["evidence"]).is_file():
        return False, f"{name}'s evidence {entry['evidence']} is missing from this tree"
    return True, f"nested VM type {name} matches its registry entry (evidence: {entry['evidence']})"


def git(root, *args):
    result = subprocess.run(
        ["git", *args], cwd=root, capture_output=True, text=True, check=False
    )
    return result


def check(root):
    """Problems with the registry in `root`'s index; None when git fails."""
    shown = git(root, "show", f":{REGISTRY}")
    if shown.returncode != 0:
        listed = git(root, "ls-files", "--cached", "--", REGISTRY)
        if listed.returncode != 0:
            return None
        # Not in the index: nothing is registered, so nothing can be accepted.
        return []
    try:
        types = parse(shown.stdout)
    except ValueError as error:
        return [f"{REGISTRY}: {error}"]
    problems = []
    for name, entry in types.items():
        tracked = git(root, "ls-files", "--cached", "--error-unmatch", "--", entry["evidence"])
        if tracked.returncode != 0:
            problems.append(
                f"{REGISTRY}: {name}'s evidence {entry['evidence']} is not committed with it"
            )
    return problems


def main(argv):
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    commands = parser.add_subparsers(dest="command", required=True)
    m = commands.add_parser("match")
    m.add_argument("--registry", required=True)
    m.add_argument("--root", required=True)
    m.add_argument("--id", required=True)
    m.add_argument("--virt", required=True)
    m.add_argument("--sys-vendor", default="")
    m.add_argument("--product-name", default="")
    m.add_argument("--vcpus", type=int, default=0)
    m.add_argument("--memory-mib", type=int, default=0)
    m.add_argument("--candidate", action="store_true")
    c = commands.add_parser("check")
    c.add_argument("--root", default=str(ROOT))
    args = parser.parse_args(argv)

    if args.command == "check":
        problems = check(args.root)
        if problems is None:
            print("qualified-vm-types: git failed", file=sys.stderr)
            return 2
        for problem in problems:
            print(problem)
        return 1 if problems else 0

    try:
        types = parse(Path(args.registry).read_text(encoding="utf-8"))
    except (OSError, ValueError) as error:
        print(f"registry {args.registry}: {error}")
        return 1
    host = {
        "virt": args.virt,
        "sys_vendor": args.sys_vendor,
        "product_name": args.product_name,
        "vcpus": args.vcpus,
        "memory_mib": args.memory_mib,
    }
    passed, message = match(types, args.root, args.id, host, args.candidate)
    print(message)
    return 0 if passed else 1


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
