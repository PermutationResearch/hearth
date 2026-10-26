# AKV prototype verification — 2026-10-25

Outcome: optional Hearth provider adapter and runnable matched-task harness are
implemented on isolated branch `codex/akv-prototype`, based on
`1d26f432842cbc3e8e03c8a200b3f3193e28d9a3`. **No real model/GPU comparison ran.**
The owner confirmed no GPU host was available and requested a runnable prototype.
The additional [Heartbox workflow plan](../../plans/heartbox-developer-workflow.md)
is a plan only; none of its sandbox features was implemented in this task.

## Scope

- AKV fields are opt-in on `OpenAiCompatibleConfig`. Existing defaults are unchanged.
- Pure policy emits cumulative drop/reposition operations after completed tool
  batches, preserves original messages/reasoning, and is deterministic on retry.
- Standalone JSONL driver uses the real `hearth-optchat` tree and exported AKV policy.
- Three staged coding workloads, fixed acceptance checks, shared retrieval tools,
  model-generated live compression, fixed inference settings and alternating arm order.
- Exact request/response evidence, raw usage and failed checks are retained by live runs.
- No Control configuration, provider binding, database, live Hearth service, VM,
  deployment, model download or cloud provisioning was changed.

Hearth's shared dirty Heartbox/PACT/native/OptChat changes were excluded from the
prototype source base. Source review covered the changed adapter, driver and
Python harness, using Hearth's Rust review guidance. It found and corrected the
grading/evidence defects described below. This is scoped prototype evidence,
not full-workspace or production qualification.

## Executed checks

Commands ran from the isolated worktree. Rust compilation used one job and
`CARGO_TARGET_DIR=/private/tmp/hearth-akv-target`, incremental compilation off,
dev debug data off, offline cached dependencies and direct stable rustc after the
inherited wrapper failed. No shared-VM sync/build/install script ran.

| Check | Result | Evidence |
| --- | --- | --- |
| Provider AKV tests, `cargo test -p hearth-agent-provider-http --no-default-features --test akv --offline --locked -j 1` | **Passed: 5** | `adapter-green.log` |
| Existing provider library tests, same package/features with `--lib` | **Passed: 18** | `adapter-unit-tests.log` |
| OptChat, `cargo test -p hearth-optchat --offline --locked -j 1` | **Passed: 20** across four nonempty integration targets; zero unit/doc targets not counted | `optchat-tests.log` |
| Python harness, documented `run.sh test` | **Passed: 9** | `entrypoint-tests.log` |
| Standalone driver build and strict Clippy | **Passed** | `driver-clippy.log`, `fixture-validation.log` |
| Provider scoped strict Clippy, library and AKV target | **Passed** | `adapter-clippy.log` |
| Driver Cargo formatting; changed provider Rust files' rustfmt checks; shell syntax; Python AST syntax (5 files); source whitespace diff | **Passed** | final commands in session; syntax checked without cache writes |
| Official Python policy differential | **Passed: 52 completed prefixes, zero mismatches** | `upstream-policy-comparison.json` |
| Mechanical coding-history fixture validation | **Passed: 3 workloads × 24 tool groups** | `fixture-validation.json` |
| Parent HSM scoped red-squiggles and shared-tree doctor | **Passed: 0 fatal, 0 warning** | `parent-red-squigglies.log`, `parent-tree-doctor.log`; these do not qualify Hearth |

The upstream check used official revision
`c567a429a058f1abce3b2879e69978b09e0fda4c` and a custom official policy matching
this prototype's result-count/periodic-reposition rules. Empty omitted fields
are normalized. Official policy rejects incomplete parallel batches; the Hearth
transformer leaves them pending, and the live benchmark sends only completed
batches. This is not default-policy or inference equivalence.

## Regression proofs and corrected failures

1. Removing the adapter encoder's `policy.apply` made its public request test fail
   with `left: Null` versus the expected drop map (exit 101). The original source
   hash was restored; all five tests then passed. See `adapter-red.log`,
   `adapter-green.log` and the machine-specific archived `adapter-proof.py`.
2. A rapid same-size/same-timestamp invalid `app.py` edit initially passed because
   Python reused stale bytecode. The new regression failed on that implementation;
   grading now explicitly compiles current source. Original red output is in
   `grader-original-red.log`.
3. Request evidence now snapshots serialized JSON instead of retaining a reference
   to a conversation list that grows later. Capability refusal now records any
   observed model response rather than incorrectly claiming inference never ran.
   All three Python fixes have temporary-copy removed-fix red/restore-green proofs
   in `harness-mutations/`. Replay with
   `python3 experiments/akv-prototype/verify_regressions.py --output NEW_DIRECTORY`.

Initial environmental/compiler/check failures are retained rather than called
passes: the inherited queue/ra-jit path reached sccache and returned `Operation
not permitted`; an initial integer counter cleanup produced `E0689` until its
type was explicit; the driver's first formatting check reported drift before
formatting was applied. A final sandboxed `py_compile` could not write its cache;
read-only AST parsing passed instead. See `initial-compile-failure.log` and
`papercuts.md`. None required weakening a hook or changing shared tooling.

## Mechanical results and interpretation

Each fixture contains 73 messages and 24 completed tool groups. With the explicitly
scaled 4,096-byte OptChat budget, each produces three view folds and 43 scripted
compressor calls. AKV preserves the full text and schedules 12 older tool-result
messages for drop plus one reposition. These are fixture counts only. The
scripted summaries are not model-generated and the task implementations are not
solved by a model in this validation.

Quality, dollar cost and inference latency remain null. The live harness uses
OptChat's production default 128,000-byte view budget unless explicitly changed,
and refuses to label a task run long-context evidence unless the relevant
fold/drop paths are exercised. AKV preserves reasoning while the OptChat journal
summarizes public replies/tool declarations; future measurements compare those
complete memory paths, not only kernel operations. Shared-cache arm order is
counterbalanced, without a server cache flush. These small workloads are not a
substitute for a larger coding benchmark.

Official inference requires Linux/CUDA and a suitable supported model; this
Darwin ARM Mac cannot run its Drop/Reposition kernels on CPU/Metal. Pinned source
hashes and the no-GPU owner decision are in `hardware.json`. No attempt to install
the large CUDA dependency graph or download a model was made.

## Not run / remaining gates

- **Not run:** actual AKV inference, same-model coding quality/latency/GPU-memory
  comparison, dollar-cost accounting, Linux server setup or model loading.
- **Not run:** default-feature/native HTTP integration suite, full Hearth
  workspace tests, Control/database integration, physical-host qualification,
  deployment or push. The new request seam is exercised via an in-memory public
  transport; ordinary hosted providers were not contacted.
- A real GPU comparison is the next validation step, using the documented
  `experiments/akv-prototype/run.sh run` command. Production configuration and
  durable cache-operation integration are separate follow-up implementation.

The full staged whitespace check reports three `new blank line at EOF` diagnostics
in byte-preserved evidence logs (`adapter-green.log:13`,
`adapter-unit-tests.log:26`, `optchat-tests.log:61`). The source diff excluding
that evidence directory passes. Raw log output is retained unchanged; see
`artifact-whitespace.log`.

Hooks **passed**: merge conflicts, case conflicts, added large files, TOML,
JSON, ShellCheck, gitleaks staged scan and per-file rustfmt. Hooks **skipped**
(no applicable files): YAML, guarded-table columns, migration numbering and
configuration-eval verdict. No hook failed or was bypassed.

Hook output is recorded in `hooks.log`; source hashes in `source-manifest.json`.
