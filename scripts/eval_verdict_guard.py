#!/usr/bin/env python3
"""Refuse a change to the code's configuration digest that no verdict covers.

`docs/verification/evals/CONFIGURATION` records the digest of the prompt text
and built-in tools the code sends models (`hearth-control eval digest`); a test
fails when the code and the record differ. When a commit changes the record
from an old digest to a new one, `docs/verification/evals/<new hex>.json` must
be one of (docs/plans/eval-harness.md, phase 3):

* a passing `improve` run, as `hearth eval verdict ... --save` writes it:
  `state` "passed", `mode` "improve", `candidate` the new digest, `baseline`
  the old one, and a `verdict` that passed in `improve` mode;
* a passing `trim` run, the same way, whose verdict also shows a smaller
  tool block: `candidate_tool_tokens` below `baseline_tool_tokens`
  (docs/plans/eval-tool-sets.md);
* an exemption, for a change no configuration can express (a new tool or new
  parameters): `{"exempt": "<why, 20 characters or more>", "by": "<who>",
  "baseline": "<old>", "candidate": "<new>"}`.

A first record, or an unchanged one, needs nothing. This reads files only: it
never calls a model or builds the code.

Before a push, every pushed commit that changes the record is checked the same
way against its own tree: its parent's record is the old digest, and the
verdict file must be in that commit, not added later.

USAGE
  scripts/eval_verdict_guard.py                 the index against HEAD (pre-commit)
  scripts/eval_verdict_guard.py --old FILE --new FILE --dir DIR
                                                two record files and a directory
  scripts/eval_verdict_guard.py --range FROM TO every commit in FROM..TO
  scripts/eval_verdict_guard.py --pre-push REMOTE
                                                git's pre-push lines on stdin
                                                (.githooks/pre-push)

Exit status: 0 covered; 1 a problem was found; 2 a usage error or a git failure.
"""
from __future__ import annotations

import argparse
import json
import re
import subprocess
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
RECORDS = "docs/verification/evals"
RECORD = RECORDS + "/CONFIGURATION"
DIGEST = re.compile(r"^sha256:([0-9a-f]{64})$")
# The run modes whose verdict covers a change to the code's configuration.
MODES = ("improve", "trim")


def git(*args):
    """git's output, or None when it fails."""
    result = subprocess.run(
        ["git"] + list(args), cwd=ROOT, capture_output=True, text=True, check=False
    )
    return result.stdout if result.returncode == 0 else None


def git_show(spec):
    """A file's text at `spec` (`HEAD:path`, `:path` for the index), or None."""
    return git("show", spec)


def read(path):
    path = Path(path)
    return path.read_text(encoding="utf-8") if path.is_file() else None


def check(old_text, new_text, record_of):
    """Problems with a change from `old_text` to `new_text`; `record_of(hex)`
    gives the record file's text for a digest, or None."""
    if new_text is None:
        return []
    new = new_text.strip()
    match = DIGEST.match(new)
    if not match:
        return ["CONFIGURATION is not one `sha256:<64 hex>` line"]
    old = old_text.strip() if old_text is not None else None
    if old is None or old == new:
        return []
    name = match.group(1) + ".json"
    text = record_of(match.group(1))
    if text is None:
        return [
            "the configuration digest changed from {} to {}, and {}/{} is missing: "
            "save a passing `improve` run (`hearth eval verdict ... --save`) or an "
            "exemption there".format(old, new, RECORDS, name)
        ]
    try:
        record = json.loads(text)
    except ValueError as error:
        return ["{}: not JSON ({})".format(name, error)]
    if not isinstance(record, dict):
        return ["{}: not a JSON object".format(name)]
    found = []
    if record.get("candidate") != new:
        found.append("{}: its candidate is {}, not {}".format(name, record.get("candidate"), new))
    if record.get("baseline") != old:
        found.append("{}: its baseline is {}, not {}".format(name, record.get("baseline"), old))
    if "exempt" in record:
        reason = record.get("exempt")
        if not isinstance(reason, str) or len(reason.strip()) < 20:
            found.append("{}: an exemption says why, in 20 characters or more".format(name))
        by = record.get("by")
        if not isinstance(by, str) or not by.strip():
            found.append("{}: an exemption names who decided it (`by`)".format(name))
        return found
    if record.get("state") != "passed":
        found.append("{}: the run {}, it did not pass".format(name, record.get("state")))
    mode = record.get("mode")
    if mode not in MODES:
        found.append(
            "{}: a prompt or tool change needs an `improve` or `trim` run, not `{}`".format(name, mode)
        )
    verdict = record.get("verdict")
    if not isinstance(verdict, dict) or verdict.get("pass") is not True:
        found.append("{}: its verdict did not pass".format(name))
    elif verdict.get("mode") != mode:
        found.append("{}: its verdict was reached in `{}` mode, not `{}`".format(
            name, verdict.get("mode"), mode))
    elif mode == "trim":
        before, after = verdict.get("baseline_tool_tokens"), verdict.get("candidate_tool_tokens")
        sizes = (before, after)
        if not all(isinstance(n, int) and not isinstance(n, bool) for n in sizes) or after >= before:
            found.append(
                "{}: a `trim` verdict shows a smaller tool block (candidate_tool_tokens {} "
                "below baseline_tool_tokens {})".format(name, after, before)
            )
    return found


def changes(revisions):
    """The commits `git rev-list <revisions>` lists that change the record,
    oldest first."""
    out = git("rev-list", "--reverse", "--topo-order", *revisions, "--", RECORD)
    if out is None:
        raise ValueError("git rev-list {} failed".format(" ".join(revisions)))
    return out.split()


def check_commits(commits):
    """Problems with each commit's change to the record, judged against that
    commit's own tree."""
    problems = []
    for commit in commits:
        def record_of(hex_digest, commit=commit):
            return git_show("{}:{}/{}.json".format(commit, RECORDS, hex_digest))

        found = check(git_show(commit + "^:" + RECORD), git_show(commit + ":" + RECORD), record_of)
        problems.extend("{}: {}".format(commit[:12], problem) for problem in found)
    return problems


def zero(name):
    return set(name) == {"0"}


def pushed(remote, lines):
    """rev-list arguments for each ref in git's pre-push input (githooks(5)):
    what the remote's ref lacks, or, for a new ref, what no ref of `remote`
    holds. A deletion pushes nothing."""
    ranges = []
    for line in lines:
        if not line.strip():
            continue
        parts = line.rsplit(None, 3)
        if len(parts) != 4:
            raise ValueError("not a pre-push line: {!r}".format(line))
        local, theirs = parts[1], parts[3]
        if zero(local):
            continue
        if not zero(theirs) and git("cat-file", "-e", theirs + "^{commit}") is not None:
            ranges.append([theirs + ".." + local])
        else:
            ranges.append([local, "--not", "--remotes=" + remote])
    return ranges


def main(argv):
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("--old")
    parser.add_argument("--new")
    parser.add_argument("--dir")
    parser.add_argument("--range", nargs=2, metavar=("FROM", "TO"))
    parser.add_argument("--pre-push", metavar="REMOTE")
    args = parser.parse_args(argv)
    explicit = [args.old, args.new, args.dir]
    if any(explicit) and not all(explicit):
        parser.error("--old, --new and --dir go together")
    if sum([all(explicit), args.range is not None, args.pre_push is not None]) > 1:
        parser.error("use one of --old/--new/--dir, --range and --pre-push")
    if args.range is not None or args.pre_push is not None:
        try:
            if args.range is not None:
                ranges = [["{}..{}".format(*args.range)]]
            else:
                ranges = pushed(args.pre_push, sys.stdin.read().splitlines())
            commits = []
            for revisions in ranges:
                for commit in changes(revisions):
                    if commit not in commits:
                        commits.append(commit)
        except ValueError as error:
            print("eval-verdict-guard: {}".format(error))
            return 2
        problems = check_commits(commits)
    else:
        if all(explicit):
            old_text, new_text = read(args.old), read(args.new)
            directory = Path(args.dir)

            def record_of(hex_digest):
                return read(directory / (hex_digest + ".json"))
        else:
            old_text = git_show("HEAD:" + RECORD)
            new_text = git_show(":" + RECORD)

            def record_of(hex_digest):
                return git_show(":{}/{}.json".format(RECORDS, hex_digest))

        problems = check(old_text, new_text, record_of)
    for problem in problems:
        print("eval-verdict-guard: " + problem)
    return 1 if problems else 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
