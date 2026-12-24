#!/usr/bin/env python3
"""Refuse a change after which a mutation proof's patch no longer applies.

A proof under tests/mutations/ plants its defect with defect.patch. Once the
code around it moves, the patch stops applying and the proof protects nothing,
which nobody sees until the proof is replayed.

    scripts/mutation_patch_guard.py            # every patch
    scripts/mutation_patch_guard.py FILE...    # patches that FILE, or a staged change, touches

Patches are checked against the index: what a commit would hold.
"""

import subprocess
import sys
from pathlib import Path


def git(root: Path, *args: str) -> subprocess.CompletedProcess:
    return subprocess.run(["git", *args], cwd=root, capture_output=True, text=True)


def targets(patch: Path) -> set[str]:
    """The repository paths a patch changes."""
    return {
        line[6:].split("\t")[0].rstrip()
        for line in patch.read_text(encoding="utf-8").splitlines()
        if line.startswith(("--- a/", "+++ b/"))
    }


def problems(root: Path, changed: set[str] | None) -> list[str]:
    """One line per patch that no longer applies. `changed` limits which are tried."""
    found = []
    for patch in sorted((root / "tests/mutations").glob("*/defect.patch")):
        name = patch.relative_to(root).as_posix()
        if changed is not None and name not in changed and not targets(patch) & changed:
            continue
        result = git(root, "apply", "--cached", "--check", name)
        if result.returncode != 0:
            reason = (result.stderr.strip().splitlines() or ["git apply failed"])[0]
            found.append(f"{patch.parent.name}: {reason}")
    return found


def main(arguments: list[str]) -> int:
    root = Path(git(Path.cwd(), "rev-parse", "--show-toplevel").stdout.strip())
    changed = None
    if arguments:
        # pre-commit does not name deleted files, and a deletion kills a patch too.
        staged = git(root, "diff", "--cached", "--name-only", "--no-renames", "-z").stdout
        changed = set(arguments) | set(staged.split("\0")) - {""}
    found = problems(root, changed)
    if not found:
        return 0
    print("These mutation proofs no longer apply, so they protect nothing:", file=sys.stderr)
    for line in found:
        print(f"  {line}", file=sys.stderr)
    print(
        "Plant the same defect in the changed code and save it as defect.patch, then run\n"
        "scripts/regression-mutation-check.sh NAME (tests/mutations/README.md).",
        file=sys.stderr,
    )
    return 1


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
