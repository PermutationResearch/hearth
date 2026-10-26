# Heartbox selected files: phase 2

The isolated candidate adds immutable selected-file review, exact text/binary
exports with a durable local undo journal, and canonical import/reversal through
Hearth's existing verified publication engine. CLI, authenticated HTTP and stdio
MCP share these contracts. See [operator instructions](../../operations/heartbox-selected-files.md)
and [assistant setup](../../operations/heartbox-tools-clients.md).

## Source and delivery boundary

Checkout `/Users/cno/hearth-wt/heartbox-standalone`, branch
`codex/heartbox-standalone`, base `3d2606e6062cd6a2c74187f1ae04432b6c74874c`.
The source manifest records working-tree changes above that Phase 1 commit.
The shared checkout and serving installation were preserved. No migration,
installation, deployment, publication to a serving repository, or assistant
configuration change is part of this delivery.

Migration 0062 is required before serving matching binaries. Canonical projects
are operator-configured and disabled by default. Standalone proposals have no
task ID; existing Fleet proposals serialize their numeric task unchanged.

## Behavior and source review

Capture reads before-images from the admitted seed and after-images from the
workspace, then stages exactly the captured bytes in private Git metadata.
Selection includes explicit additions, deletions, rename pairs and executable
modes; unchanged paths remain visible. Images are bounded to 1 MiB, the complete
portable package to 2 MiB, and selections to 64 exact files. Captured packages
survive worker disposal. The canonical staging helper compares every image to
the actual bundle before the integrator prepares a candidate.

Checks cannot mutate the sealed source and still publish. Import and reverse
publication recheck current canonical authority and share repository admission
with Fleet. Reversal appends a verified commit and preserves unrelated later
history. A lost publication reply retains uncertainty and repository admission;
reconcile only observes retained proof and the target, without replaying checks
or publication. Effect and observation callbacks are phase-fenced, and runtime
shutdown owns and joins spawned work.

The Hearth Rust skill guided implementation review. Independent review covered
selected capture/types, person-bound canonical transport, publication and
observation lifecycle, HTTP routes and application composition. The review found
a clean pre-publication verification refusal being retained as uncertain without
recovery proof; the corrected boundary records a terminal conflict.
[Review scope and hashes](evidence/final-rust-source-review-manifest.json) identify
the actual inspected source. Client/store reviews and executed checks are
recorded separately.

## Verification

The final targeted suites executed **124 distinct software tests: 124 passed**.
The nine-case restored-source proof rerun overlaps the 26 selected-file cases
and is not counted again. Earlier failed/aborted runs are retained below.

| Check | Result / evidence |
| --- | --- |
| Selected-file Control suite | **26 passed**, 0 ignored; includes 3 actual HTTP/CLI/MCP journeys and populated 61→62 upgrade. [Log](evidence/selected-full-final.log). |
| CLI/MCP public tests | **21 passed**: 12 existing and 9 Phase 2 cases. [Final log](evidence/cli-export-default-side-green.log), [receipt](evidence/cli-verification-manifest.json). |
| Existing Heartbox compatibility | **51 passed** across native-adapter 17, runtime/frontdoors 20, store 12 and schema 2. [Receipt](evidence/compatibility-gates-manifest.json). |
| Existing Fleet integrator compatibility | **26 passed** against real Git with fixture-only Mac adapters. [Log](evidence/baseline-fleet_integration.log). |
| CLI Clippy, binary and both Heartbox test targets, `-D warnings` | **Passed**. [Log](evidence/cli-export-default-side-clippy.log). |
| Control Clippy, library/binary and selected-file test target | Completed with **8 existing warnings** (7 library, 1 older Fleet shutdown); **0 warnings in the new code**. Strict Control Clippy was not run. [Final log](evidence/control-clippy-final.log). |
| Runnable binaries / help smoke | CLI built; `heartbox --help` exited 0. Control built in 39.35 s; `--help` exited 0. [Build](evidence/control-build-final.log), [receipt](evidence/validation-manifest.json). |
| Native VM and actual assistant qualification | **Not run**; separate remaining gate below. |
| Full workspace/all-features suite and `cargo doc` | **Not run**; checks were scoped to affected paths and the private build reserve. |

Software fixtures use actual Git repositories, shipped capture/staging/integrator
scripts, a private durable PostgreSQL cluster and the restricted NOLOGIN serving
role. Process journeys use the actual CLI and MCP subprocesses against the real
router/authentication/database. External native execution is a fixture seam.
These checks do not qualify Firecracker, Linux resource limits, remote UID/SSH
transport or an actual Codex/Claude Code/Cursor installation.

Builds run offline, locked, with one compiler job, stable direct rustc, inherited
rustc wrappers disabled and a private Cargo target. macOS fixture PATH helpers
implement file fsync, flock, apparent-byte accounting and the Linux setsid
interface; a fixture bash wrapper omits only Darwin's unsupported `ulimit -v`.
A Mac-only Git adapter rewinds inherited bundle descriptors and translates the
Linux `/proc/self/fd/N` spelling to `/dev/fd/N` before executing real Git.
The descriptor probe records why rewind is required. Production scripts are
unchanged by these adapters; Linux `/proc` semantics remain a native gate.

The private PostgreSQL cluster uses a Unix socket only and durable settings.
It was cleanly stopped after verification; its data was preserved. [Stop log](evidence/private-pg-stop.log).

## Regression proofs and failed attempts

| Removed behavior | Observed result |
| --- | --- |
| Bare-index deletion support | Initial selected capture failed with the prior worktree-only deletion command; restored NUL-delimited index-info handling passed. [Failure](evidence/capture-store-second.log), [rerun](evidence/capture-store-third.log). |
| Local undo post-image guard | The selected regression failed with the guard removed and passed after byte-exact restoration. [Proof](evidence/cli-undo-guard-proof-manifest.json). |
| Default selected-file side | Existing binary export test omitted `side` and failed before the fix; all 21 CLI cases then passed. Actual MCP path-only export and side-without-path refusal also run. [Proof](evidence/cli-export-default-side-proof-manifest.json). |
| Effect/observation fence, pre-intent refusal release, clean candidate-mutation refusal release | Exactly the three selected regressions failed (6 other publication cases passed); byte-exact restoration then passed all 9. [Proof](evidence/publication-regression-proof-manifest.json), [red log](evidence/publication-proof-red.log), [green log](evidence/publication-proof-restored-green.log). |

Source inversions run only in the isolated candidate, with owned processes joined
and original SHA-256 restoration required. Expected red cases are evidence of a
regression test, not suite passes. An early schema-only smoke is retained as an
intermediate snapshot; final fresh/upgrade/restricted-role tests qualify current
migration bytes.

Initial capture tests exposed deletion through `update-index --force-remove` in
a bare private index. The corrected NUL-delimited index-info deletion passed.
The first store run expected trigger SQLSTATE P0001 where the stricter table
permission already refused UPDATE with 42501; that fixture expectation was
corrected. A fixture future first failed Send checking because it retained a
watch borrow across await; zero tests ran in that attempt.

The first publication compile reached the explicit 1 GiB disk reserve, was
interrupted and joined, and executed zero tests. Its linked executable was then
run: four passed and four failed, principally because Darwin `du` rejects GNU
`-sb` (exit 64); the role-fence case never reached its verification gate. The
fixture-only byte counter and stronger verification-evidence assertion prevent
that earlier refusal from masking publication behavior. All failed/aborted logs
are preserved separately from green evidence.

The CLI's initial strict Clippy found an owned needless lifetime in a test helper;
it was fixed before the passing rerun. The initial Control Clippy reported five
new warnings in the stores, which were removed with a named update payload, a
selected-file argument type and collapsed immutable comparisons. Eight existing
warnings remain. A failed inline edit script also caused an unchanged-code CLI
rerun; its expected missing-side failure and original/renamed log provenance are
retained in the client receipt. `rust-objcopy` reported unavailable
libLLVM during debug stripping while Cargo completed successfully.

Only task-owned inactive AKV build intermediates and superseded private Cargo
artifacts were reclaimed for capacity, with hash/size inventories. The runnable
AKV driver, source, logs, history and receipts were preserved. No global cache or
other checkout was cleaned.

## Remaining qualification

Native qualification from Phase 1 remains pending: the stopped approved lab
lacks the installed native host, prepared image and storage pool. This Phase 2
work did not boot or alter it. With those prerequisites on an isolated Linux
host, run the documented selected formatter/binary review, teardown/retained
export, failed verification, conflict and undo journeys through each front door.
The full workspace/all-features suite, paid model inference and actual external
assistant connection were not run. No native acceptance gate is called passed.

## Local commit checks

`bash scripts/check-before-commit.sh` passed on staged source and evidence.
[Complete hook output](evidence/commit-hooks.log).

| Hook | Result |
| --- | --- |
| Merge conflict, case conflict, added large files | Passed |
| JSON | Passed |
| Gitleaks staged scan | Passed |
| Rustfmt, each Rust file | Passed |
| Guarded-table column guard | Passed |
| Migration number/registration guard | Passed |
| YAML, TOML, shellcheck, eval-verdict guard | Skipped: no matching files |

The scoped source/runbook whitespace check passed; raw evidence was preserved
byte-for-byte. Parent-workspace red-squigglies passed, and its shared-tree doctor
reported zero fatal conditions and zero warnings. These parent checks do not
qualify the Hearth native runtime.

Pre-push checks and CI are not run because this delivery does not push.
