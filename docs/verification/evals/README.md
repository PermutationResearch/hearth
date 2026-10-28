# The configuration record and its verdicts

**What this holds.** `CONFIGURATION` is the digest of what the code sends a
model besides the thread: the system text (`SYSTEM`), the view doc and every
built-in tool's name, description and parameters. `hearth-control eval digest`
prints it, and `tests/eval_configuration.rs` fails when the code and this file
differ. A change to the prompt text or a tool cannot go unrecorded.

**Changing it** ([eval harness](../../plans/eval-harness.md), phase 3;
[tool sets](../../plans/eval-tool-sets.md)):

1. Run an eval of the new code's configuration against the old code, on a
   control plane with no extra tools. On the new code,
   `hearth-control eval candidate > new.json` writes it as a candidate: the
   prompt text and every built-in tool as a tool set, so a new tool, a
   renamed one or new parameters can be measured too. Give a renamed or
   reshaped tool a `grade_as`, so the suite's graders can judge its calls.
   - `improve` for a change that claims to help: it must beat the noise
     floor;
   - `trim` for a change that makes the tools smaller: it holds the pass
     rate on at least 10 held-out cases with a smaller tool block.

   ```
   hearth eval run <team> <suite> --mode improve|trim --budget <tokens> --candidate new.json --wait
   ```

2. Save its verdict under the new digest's hex:

   ```
   hearth eval verdict <team> <suite> --candidate <new digest> --model <model> \
     [--grading <digest>] --save docs/verification/evals/<new hex>.json
   ```

   `--grading` is the run's `grading` digest, when its candidate has a
   `grade_as`: a verdict holds only for the grading it was reached with.

3. Commit the code, the new `CONFIGURATION` and that file together, in one
   commit. `scripts/eval_verdict_guard.py` checks the file:
   - it passed;
   - it is an `improve` run, or a `trim` run whose candidate tool block is
     smaller than the baseline's;
   - its candidate is the new digest;
   - its baseline is the old one.

**Where the check runs:**
- **At commit:** `scripts/check-before-commit.sh` runs it on the staged
  record.
- **Before a push:** `.githooks/pre-push` runs it on every pushed commit
  that changes the record, each against its own tree. A verdict added in a
  later commit does not count. Nothing installs the hook; in a checkout,
  run `git config core.hooksPath .githooks`.
- **By hand, over a range:**
  `scripts/eval_verdict_guard.py --range <from> <to>`.

**Exemptions.** A change no run can judge takes an exemption instead. A
replayed decision can show whether a model picks a tool and fills it in, not
what the tool then does, so a new tool whose value is in its execution is
the usual case. Try an `improve` or `trim` run first:

```json
{"exempt": "<why, 20 characters or more>", "by": "<who decided>",
 "baseline": "<old digest>", "candidate": "<new digest>"}
```

It stays in review and in history.
