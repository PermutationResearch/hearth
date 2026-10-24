# Combined Hearth candidate — 2026-10-24

**Result:** local Linux fixture verification passed for source commit `1b3e347f8bb442e515cf37d2099bf1babba28afb`, Git tree `308225a7355c30466c5603a3c3df1d503b46b982`. Later receipt commits change documentation and evidence only. Nothing was pushed or deployed.

## Changes included

- The existing `36393c8` integration: repair, approval rules, question tool, todo states, machine build label and pinned read-only commands.
- `453d3d3`: answering a waiting question rechecks the team's current deny rules before any answer enters the journal.
- `1b3e347`: native prompt preparation reserves the full human request and JSON escaping, constrains the durable context under its thread lock/current lease, and retains the existing summary and final frame refusals.
- A new public-seam native runner regression recovers a real leased run, observes a local scripted compressor request, cancels and joins the run, then checks the persisted constraint, preserved historical rows, and zero remote/certificate/gateway/launch attempts.

The original `~/hearth` checkout was not edited. Its native repair was captured with hashes before integration; unrelated fleet work and existing artifacts were excluded. The durable capture, original patch, source archive, raw job receipts and cache-cleanup inventory remain at `/Users/cno/hyper-stigmergic-morphogenesisII/claudedocs/2026-10-24-hearth-combined-candidate-01a16eac/`, outside this worktree.

## Executed gates

| Check | Outcome | Evidence |
| --- | --- | --- |
| Full default-feature Rust workspace | 1,342 passed, 0 failed, 42 ignored; 163 non-empty targets | [workspace](workspace-retry.log) |
| Synthetic native/gateway targets and control library | 159 passed, 0 failed, 1 ignored | [synthetic/native](synthetic-native.log) |
| Console build, application/e2e typechecks, Vitest | build/types passed; 36 files / 307 tests passed | [console](console.log) |
| Console artifact rebuilt after final sync for Rust embedding | passed | [embedded artifact build](console-embed.log) |
| Strict Clippy, workspace/all targets including synthetic native | passed with `-D warnings` | [Clippy](clippy.log) |
| Restored source: control library and native runtime | 61 passed, 0 failed | [restored native](native-restored.log) |
| Restored source: complete OptChat package | 21 passed, 0 failed | [restored OptChat](optchat-restored.log) |
| Source comparison before/during workspace and after proofs | all 1,216 inputs matched; no unexpected Rust sources | [final comparison](source-after-proofs.log) |
| Retained patch applicability | all 129 apply | dry application checks; not 129 executed mutation tests |

Counts describe separate runs and overlap; they are not a unique product test total. Zero-test feature-gated targets and empty doctest runs are not counted as passed tests. Ignored test names, exact commands, source identity and scope are in [receipt.json](receipt.json) and [source-manifest.json](source-manifest.json).

## Green–red–green proofs

The clean baselines passed in the suites above. Each retained defect then failed one selected test at its intended assertion; the source was restored after each run. The final native and OptChat runs passed again on restored bytes.

| Retained defect | Result |
| --- | --- |
| `native-context-fits-the-prompt-frame` | caught: compacted native prompt exceeds its frame |
| `native-prompt-budget-counts-json-escaping` | caught: native prompt budget must include JSON escaping |
| `native-view-tightens-persisted-batches` | caught: old batch must honor the tighter budget |
| `native-prompt-persists-constrained-view` | caught: constrained view must survive reload before a summary completes |

The coordinator executed the exact Cargo arguments and nonzero selectors from each retained `check`, applying/restoring its `defect.patch` in the private VM source copy under the disk guard. It did not invoke the Mac outer mutation wrapper. A catch required a nonzero test count, a failed-test summary and the matching expected assertion; compiler errors or zero tests could not count. Red logs are retained beside this file. The final hash comparison proves no defect remains in the VM source; the candidate checkout stayed clean throughout these remote replays.

## Resource interruption and recovery

The first full-workspace attempt stopped at the 600 MiB VM guard with exit 90 before any tests executed ([aborted build](workspace.log)). It is not a test pass. Cleaning regenerable control compilation output recovered 4.7 GiB, and the complete retry passed. Only completed test executables named by that successful run were later reclaimed for Clippy/proof headroom. Source, databases and verification records were preserved. No hook or test gate was weakened.

A second Cargo job used a separate private worktree. Source hashes were checked while it was queued; no unexpected source changes were observed.

## Artifact whitespace diagnostic

The whole-diff `git diff --check` returned exit 2 for a blank line at the end of the original question-check log, trailing space emitted by the raw Vite reporter, and a required blank context-line prefix inside a retained defect patch. These are byte-preserved evidence artifacts, not changed Rust/TypeScript source. The source/document check passed with only verbatim `.log` files and `defect.patch` data excluded from that diagnostic. No hook configuration was changed. The exact diagnostic status is retained in the receipt.

## Checks and remaining scope

The source commits passed file-scoped merge/case/large-file checks, staged gitleaks, rustfmt and ShellCheck. Format/migration/eval-record hooks skipped when no applicable paths were supplied; the question fix receipt separately passed JSON checking. The eval verdict guard passed over the locally cached `origin/slice-2/control-plane..HEAD` range. This is not a fresh remote-publication check.

The control crate ran at `opt-level=0` in the release profile, with locked/offline dependencies, one build job and one test thread. Native preparation/persistence/cancellation is covered; complete vendor execution, physical host/appliance/jailer qualification, optimized control qualification and live provider/NUL acceptance are not established. The real provisioned native-guest test was explicitly ignored; the workspace's other 42 ignored cases are listed in the receipt. Providers remain disabled outside private test fixtures, and native checkpoint/resume remains unsupported.

**Next boundary:** review this local candidate. Push and deployment require the owner's explicit approval.
