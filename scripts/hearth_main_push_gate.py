#!/usr/bin/env python3
"""Run the script gate against the checked-out commit when pushing main."""
import os
from pathlib import Path
import subprocess
import sys


def git(*args):
    return subprocess.run(["git", *args], stdout=subprocess.PIPE, stderr=subprocess.PIPE,
                          text=True, check=True).stdout.strip()


def main():
    try:
        main_updates = []
        for line in sys.stdin:
            if not line.strip():
                continue
            fields = line.split()
            if len(fields) != 4:
                raise ValueError("invalid pre-push input")
            _, local_sha, remote_ref, remote_sha = fields
            if remote_ref == "refs/heads/main":
                main_updates.append((local_sha, remote_sha))
        if not main_updates:
            return 0
        if len(main_updates) != 1:
            raise ValueError("expected one main update")
        local_sha, remote_sha = main_updates[0]
        if set(local_sha) == {"0"}:
            raise ValueError("cannot gate deletion of main")
        head = git("rev-parse", "--verify", "HEAD^{commit}")
        if local_sha != head:
            raise ValueError("main must be the checked-out commit to run its gate")
        if git("status", "--porcelain", "--untracked-files=all"):
            raise ValueError("main gate requires a clean worktree")
        if set(remote_sha) == {"0"}:
            base = head
        else:
            try:
                base = git("rev-parse", "--verify", f"{remote_sha}^{{commit}}")
            except subprocess.CalledProcessError as error:
                raise ValueError("remote main baseline is unavailable locally") from error
        root = Path(git("rev-parse", "--show-toplevel"))
        env = dict(os.environ, HEARTH_SCRIPT_POLICY_BASE=base)
        result = subprocess.run(["bash", str(root / "experiments/hearth-script/gate.sh")],
                                cwd=root, env=env, check=False)
        return result.returncode
    except (OSError, ValueError, subprocess.CalledProcessError) as error:
        print(f"hearth main push gate: {error}", file=sys.stderr)
        return 1


if __name__ == "__main__":
    sys.exit(main())
