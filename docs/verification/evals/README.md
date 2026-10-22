# The configuration record and its verdicts

**What this holds.** `CONFIGURATION` is the digest of what the code sends a
model besides the thread: the system text (`SYSTEM`), the view doc and every
built-in tool's name, description and parameters. `hearth-control eval digest`
prints it, and `tests/eval_configuration.rs` fails when the code and this file
differ. A change to the prompt text or a tool cannot go unrecorded.

**Changing it** ([eval harness](../../plans/eval-harness.md), phase 3):

1. Run an `improve` eval of the new text against the old code on a control
   plane with no extra tools, its candidate overriding what changed:

   ```
   hearth eval run <team> <suite> --mode improve --budget <tokens> --candidate new.json --wait
   ```

2. Save its verdict under the new digest's hex:

   ```
   hearth eval verdict <team> <suite> --candidate <new digest> --model <model> \
     --save docs/verification/evals/<new hex>.json
   ```

3. Commit the code, the new `CONFIGURATION` and that file together, in one
   commit. `scripts/eval_verdict_guard.py` checks the file:
   - it passed;
   - it is an `improve` run;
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

**Exemptions.** A change no configuration can express, such as a new tool or
new parameters, takes an exemption instead:

```json
{"exempt": "<why, 20 characters or more>", "by": "<who decided>",
 "baseline": "<old digest>", "candidate": "<new digest>"}
```

It stays in review and in history.
