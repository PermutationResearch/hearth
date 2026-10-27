# Hybrid journal search verification — 2026-10-27

This change adds on-demand `thread_search` history scope to the built-in
agent alongside its existing OptChat view. It searches the recorded journal
and inherited predecessor ranges with lexical PostgreSQL ranking. It does
not install the benchmark's dense embedding/reranker, make a model-quality
claim, change native-provider tool access, or deploy a running installation.
[Behavior and limits](../../operations/hybrid-history-search.md).

Implementation base: `b13cb78`. A separate checkout at
`/private/tmp/hearth-hybrid-01a17afc` held the changes. The integrated
primary later advanced independently to `2ab7e56`, a documentation-only
commit outside this change's scope. Tests used a task-owned PostgreSQL 16
server on a private Unix socket; it was stopped afterward.

## Checks

- **Staged hooks passed:** merge conflicts, case conflicts, large files, JSON,
  gitleaks, Rust formatting, and configuration verdict. YAML, TOML, shellcheck,
  guarded-table, and migration hooks were skipped because no applicable files
  were staged.

- **Passed:** 31 focused tests: 18 hybrid-history tests, five existing journal-search
  tests, one recorded configuration-digest test, and seven tool-replay tests. One existing
  search test requiring the Linux SSH wrapper was explicitly skipped on
  macOS. [Final output](final-tests.log).
- **Passed:** mutation checks removed dispatch, journal-event coverage,
  passage bounds, overlap handling, metadata, search feedback filtering,
  and phrase/exclusion guards in isolated copies. The corresponding tests
  failed before restoration. The `mutation-*.log` files retain the expected
  red output. The same test bodies were moved into `hybrid_history.rs` after
  those runs, then rerun successfully in their final location.
  [SQL regression results](sql-regression.json) and [final SQL checks](sql-final-check.json) retain the direct PostgreSQL checks.
- **Passed:** Rust formatting check; configuration-exemption guard;
  parent-workspace shared-tree doctor (0 fatal, 0 warning) and
  red-squigglies. The parent-workspace checks do not qualify Hearth itself.
- **Failed, outside edited scope:** strict `cargo clippy -p hearth-control
  --lib -- -D warnings` reported seven existing fleet warnings: collapsible
  conditionals in `fleet/cleanup.rs`, `fleet/worker.rs` and
  `threads/fleet.rs`; nested `format!` in three `fleet/integration.rs`
  locations; and a `question_mark` warning in `fleet/worker.rs`. These files
  match the implementation base. [Full output](clippy.log).
- **Environment:** Rust emitted nonfatal `rust-objcopy` warnings because its
  runtime loader could not find `libLLVM.dylib`. The test binaries still ran.
  A test using a real bash diagnostic could not execute on macOS because the
  guest SSH wrapper requires Linux `setpriv`; its replacement inserts a
  synthetic stored tool-result event and still exercises the actual agent
  search tool and PostgreSQL journal.
- **Not run:** live-model quality evaluation, long-production-journal latency,
  native/external-provider integration, Linux SSH test, full workspace suite,
  deployment or remote push.

A development prototype scanned 2,000 synthetic events in 196.583 ms on a
shared Mac. This was measured before the final query refinements, is retained
only as an early local observation, and is not a production latency estimate.
[Details](sql-prototype-performance.json).

The schema change is accompanied by the repository's documented exemption for
new tool parameters, not a fabricated `improve` verdict. [Record](../evals/).
