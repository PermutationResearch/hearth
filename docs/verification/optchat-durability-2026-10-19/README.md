# OptChat journal and PostgreSQL durability spike

> Later: the whole-process crash is covered by
> [optchat-journal-2026-10-20](../optchat-journal-2026-10-20/README.md), F3
> and F4 (a SIGKILLed child control plane). A physical guest stop/start is
> still open.

Status: the scoped source fixes and Linux/PostgreSQL component tests pass.
Physical NixOS/KVM/Firecracker/ZFS qualification, actual guest stop/start and
whole-process control-plane crash acceptance remain **open**. No continuous
workspace UI, native enablement, commit, release or Nix build was performed.

This spike uses Hearth's existing OptChat tree and PostgreSQL thread journal.
No UniiChat implementation was copied, and no JSONL or guest-local store became
authoritative. PostgreSQL still owns journal outcomes, permissions and approvals;
summaries only provide a bounded model view. Raw history remains recoverable.

## Changes

- `memory::load` reads the log, summary nodes and persisted view in **one SQL
  statement**, so every caller receives one PostgreSQL snapshot. The prior
  three-statement loader could observe an old log with a newly committed view.
  Existing persisted-view/prefix behavior and thread scoping are preserved.
- Lease takeover records one failed/interrupted `context.compaction` event for
  each abandoned compressor call, in the same transaction as ledger disposition
  and recovery. Its `outcome=abandoned` and explicit error retain uncertainty;
  the previous model call is not reported successful. The event is published
  only after commit. Repeated recovery does not add another terminal event.
- Every compressor request now rechecks the thread/ancestor token-budget
  predicate. A summary that spends the budget pauses the run before another
  summary or main-model call. Raising the budget permits progress using the
  already committed summary. This is a token-spend stop rule, not a newly proved
  hard monetary reservation, provider billing contract or global concurrent cap.
- Recovery moved to the focused `threads/recovery.rs` module. Permissions,
  machine identity, tool effect admission and uncertain-tool reconciliation
  were not weakened. Retrying a pure summary does not authorize replaying an
  uncertain tool operation.

## Behavioral proofs

All new tests use real PostgreSQL and Hearth HTTP/service/store code. Model
servers are scripted loopback services; the host is FakeRpc/FakeSys. No actual
vendor/model account, guest, root fixture or external paid request is involved.

| Case | Evidence |
|---|---|
| Concurrent committed memory versions | A PostgreSQL table-lock barrier forces a writer commit between the old loader's reads. Baseline fails with a 2-message log/3-message view; the single-snapshot loader returns one valid committed version. The reader task is joined. |
| Concurrent client writers | Two requests from the initiating person's clients produce one accepted turn and one explicit conflict. Retrying the refused request later commits each message exactly once in the dense journal and recoverable memory. No automatic queue/merge is inferred. |
| Historical recovery after summarization | The model first receives the compacted view, then uses the real `zoom` tool to recover the original history including its tail marker. A fresh connection restores the stored view; the prior journal prefix and original raw message remain unchanged. |
| Interrupted summary and service recovery | The existing run-abort test seam plus a new Threads service waits for the old lease, abandons the unfinished model call, regenerates a pure summary, completes once and records exactly one interrupted lifecycle outcome. This is not an OS-process kill/restart proof. |
| Compressor budget | The first summary spends 100 tokens and must prevent the second call. After a budget increase, the second summary completes without regenerating the first; raw history remains available. An existing inherited-budget/accounting regression also passes. |

The isolated historical-lookup mutation returns a summary where zoom should
return original text. Its selected test fails at `zoom lost the original
history`. The mutation stays in an owned copy; the original is explicitly
recompiled before its GREEN regression run. This is a user-visible recovery
proof, not a claim that all possible storage-loss modes were simulated.

## Source and test records

Each phase retains its archive, complete per-file source hashes, commands,
stdout/stderr, exit, capacity and source-continuity receipts:

| Phase | Result |
|---|---|
| `baseline` initial cached build | Compile failed despite present registry APIs because zero archive mtimes reused an older local-crate artifact. This is not a behavioral RED. |
| `baseline` fresh timestamp build | 2 tests: historical recovery passes; controlled mixed-version read fails at the intended assertion. |
| `snapshot-fix` | 4 tests: 3 pass; interrupted lifecycle outcome fails at the intended assertion. |
| `final` after recovery fix | 4/4 spike tests pass. Broader tests pass: spike4, thread-tools27, threads18. OptChat core passes19 (zero-test library/doc targets contribute nothing). |
| `final/history-red.log` | 1 selected mutation test fails at the intended historical-lookup assertion. |
| `budget-red` | 5 tests: 4 pass; budget regression fails because 2 compressor requests ran instead of1. |
| `budget-green` | 5/5 spike tests pass; final-budget candidate also passes threads18 and the exact inherited-budget test1 (6 filtered). |

Counts from repeated runs are not added into a product-completion total. The
19 OptChat core and27 tool tests above ran before the additional budget guard;
the pure OptChat source is unchanged, and the later 18-thread/1-parent-budget
checks cover the newly changed control path. Broader final-platform acceptance
is still required. `source-continuity.json` verifies that the final 417-file
candidate matches shared source and changes only the five intended files
relative to the first captured candidate. Built console assets were retained as
build inputs, not UI evidence.

The platform is in `platform.json`: Ubuntu24.04/aarch64, PostgreSQL16.15 and
Rust1.99.1. Cargo used locked/offline/serial release-profile compilation with
`hearth-control.opt-level=0`; this is functional evidence, not optimized release
or performance qualification. A 4GiB Mac/1GiB VM watchdog remained above its
floors; individual receipts retain the actual minima. No shared source,
history, VM disks or existing target artifacts were deleted.

## Checks and remaining gates

Scoped rustfmt and diff-whitespace checks passed. Strict scoped Clippy exited101
on **10 existing findings outside the edited logic**, retained in
`final/clippy.log`: nested conditions in accounting/meter/HTTP/native dispatch,
two native receipt byte-processing lints, and two large argument lists. The
memory and new recovery logic produced no listed finding; the lint gate as a
whole is **not passed**. No lint was suppressed or weakened. Commit/pre-push
hooks were skipped because no commit or push was attempted.

Before the continuous-workspace experience is qualified, still prove the
approved physical host and appliance/jailer, real guest stop/start with the
same journal/history, real process/network/storage crash boundaries, coordinated
PostgreSQL/ZFS restoration, stale-runner and authorization fencing, native
provider integration and gateway monetary limits. Background compaction,
compactor-view separation, cache-prefix scheduling, real provider cache savings,
retrieval quality and latency/cost benchmarks remain separate measured work.
Nix stays blocked pending dedicated remote builder access with no fcnest fallback.
