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
* an exemption, for a change no configuration can express (a new tool or new
  parameters): `{"exempt": "<why, 20 characters or more>", "by": "<who>",
  "baseline": "<old>", "candidate": "<new>"}`.

A first record, or an unchanged one, needs nothing. This reads files only: it
never calls a model or builds the code.

USAGE
  scripts/eval_verdict_guard.py                 the index against HEAD (pre-commit)
  scripts/eval_verdict_guard.py --old FILE --new FILE --dir DIR
                                                two record files and a directory

Exit status: 0 covered; 1 a problem was found; 2 usage error.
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
DIGEST = re.compile(r"^sha256:([0-9a-f]{64})$")


def git_show(spec):
    """A file's text at `spec` (`HEAD:path`, `:path` for the index), or None."""
    result = subprocess.run(
        ["git", "show", spec], cwd=ROOT, capture_output=True, text=True, check=False
    )
    return result.stdout if result.returncode == 0 else None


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
    if record.get("mode") != "improve":
        found.append("{}: a prompt change needs an `improve` run, not `{}`".format(name, record.get("mode")))
    verdict = record.get("verdict")
    if not isinstance(verdict, dict) or verdict.get("pass") is not True:
        found.append("{}: its verdict did not pass".format(name))
    elif verdict.get("mode") != "improve":
        found.append("{}: its verdict is not an `improve` verdict".format(name))
    return found


def main(argv):
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("--old")
    parser.add_argument("--new")
    parser.add_argument("--dir")
    args = parser.parse_args(argv)
    explicit = [args.old, args.new, args.dir]
    if any(explicit) and not all(explicit):
        parser.error("--old, --new and --dir go together")
    if all(explicit):
        old_text, new_text = read(args.old), read(args.new)
        directory = Path(args.dir)

        def record_of(hex_digest):
            return read(directory / (hex_digest + ".json"))
    else:
        old_text = git_show("HEAD:{}/CONFIGURATION".format(RECORDS))
        new_text = git_show(":{}/CONFIGURATION".format(RECORDS))

        def record_of(hex_digest):
            return git_show(":{}/{}.json".format(RECORDS, hex_digest))

    problems = check(old_text, new_text, record_of)
    for problem in problems:
        print("eval-verdict-guard: " + problem)
    return 1 if problems else 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
