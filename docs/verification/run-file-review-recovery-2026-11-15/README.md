# Run file-review recovery checkpoint

Status: source checkpoint for review; runtime qualification is incomplete.

Branch: `codex/hearth-file-review-recovery`, based on
`a2c59893571e72e621c7cb745229e291beeb2a2c`. The shared primary checkout was
not changed, merged or deployed by this work.

## Candidate changes

- Recover the default-off `isolated_runs` setting. `Config::load` refuses to
  enable it while complete clone-backed execution and review are unavailable.
- Move `trial_of` and `trial_call` into the same transaction as the machine
  reservation and its grants. A duplicate trial identity rolls the reservation
  back instead of leaving an unidentifiable quota-consuming machine.
- After a failed clone request, look up its durable reservation. A retained
  reservation or failed lookup produces `reconciliation_required=true` and
  stops the run. A confirmed pre-reservation failure remains an ordinary error.
- Add a host fixture that loses the reply only after clone creation, and three
  regressions in `crates/hearth-control/tests/try_in_clone.rs`. Together with
  its six existing tests, the target contains nine tests.

The call journal's existing contract is `state="failed"` plus
`reconciliation_required=true` for this handled uncertain outcome. This differs
from the `uncertain` state assigned to calls interrupted while still running.

## Recovery provenance

The surviving source was read from `~/hearth-run-file-review-slice1` in the
already-running `fcnest` VM. It had no `.git` directory. Narrow changes were
reconciled against the branch base; unrelated VM changes were not imported.
The default-off gate and atomic reservation had historical test results, but
those results do not qualify this candidate.

Original files, checksums, comparisons, the staged patch and qualification
artifacts are retained outside the worktree at:

`/Users/cno/.codex/visualizations/2026/11/15/01a1dd8a-be31-7740-a7ec-b9b953670730/hearth-recovery/`

## Checks executed in this session

- Independent scoped source review: no remaining findings after correcting
  the lost-reply test's expected journal state.
- `git diff --cached --check`: passed.
- Rust formatting checks on the changed files: passed.
- `bash scripts/check-before-commit.sh`: merge-conflict, case-conflict,
  large-file, gitleaks and rustfmt checks passed. YAML, TOML, JSON, ShellCheck,
  ledger-column, migration-number and eval-verdict checks were skipped because
  their file filters did not apply.
- An initial Linux test attempt compiled an unfixed variant and ran one test.
  It failed with `left: "failed", right: "uncertain"`. This was a test-contract
  mismatch, not a valid regression proof; the assertion was corrected.
- The corrected nine-test red proof started building in a dedicated VM source
  directory, `~/hearth-file-review-01a1dd8a/source`. `fcnest` stopped during the
  build, before this proof ran. The command ended with SSH exit 255, and a
  subsequent status check confirmed `fcnest Stopped`.
- Corrected regression proofs, the fixed nine-test suite and Clippy: not run
  to completion. Do not describe the candidate as runtime verified.

No VM/service restart, production deployment, main-branch merge or push was
performed. Tests use scripted models, an in-process simulated host and disposable
PostgreSQL databases; they do not establish real ZFS/Firecracker isolation.

## Resume verification

The existing file-review request forbids service restarts without the owner's
OK; this checkpoint treats a VM restart as covered by that constraint. Obtain
approval before starting the stopped test VM. Do not use the normal Lima sync
wrapper to replace another chat's shared `~/hearth` directory.

After an approved test environment is available:

1. Verify the preserved dedicated source and qualification script against the
   external artifact fingerprints, or reconstruct a fresh dedicated copy.
2. Run the corrected red proof with the activation guard removed, original
   non-atomic reservation code and original lost-reply behavior. It must select
   nine tests and fail exactly the three new regressions.
3. Restore the six candidate files from the fixed-source overlay and run the
   same target. All nine tests must pass, with no ignored tests.
4. Run focused Clippy and update this record with actual commands and results.

The external `run-qualification.py` compiles only this integration-test target
with `cargo rustc --offline --locked -j1 -p hearth-control --test try_in_clone`,
then executes the emitted test binary and checks nonzero test counts. It uses
`~/hearth-target` for build output and the existing test PostgreSQL socket.

## Still missing from Slice 1

Whole-run routing of built-in tools, native providers, verification and child
agents; complete change listing/diff; human review and merge/discard; and
crash/cancellation reconciliation remain unimplemented. Conflict-safe merge and
out-of-Git rollback remain later slices. Real-host cancellation, conflict,
crash, external-program and time/disk measurements have not run. Keep the
activation gate closed.
