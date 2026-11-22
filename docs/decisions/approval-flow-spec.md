# Approval-flow model: decision log

Append-only, newest last. Correct an entry with a new one rather than editing it.

## 2026-11-05: First draft, and a gap found while writing it

The model is `docs/formal/ApprovalFlow.tla`, drafted by hand from
`feat/integration-candidate` at `5777d1dd`, following the method of `tlaplus-from-source`
from `tlaplus/AgentSkills`. The invariants were written by hand.
`NoDoneBeforeApproval` is the one that matters.

**TLC:** v1.7.4, pinned by hash in `scripts/tlc.sh`. The AI-tools plugin uses v1.8.0, a
prerelease whose asset can be replaced, so the plugin's commit pin does not pin its TLC.
The gate does not depend on the plugin.

**Gate:** `scripts/gate-approval-flow.sh`, not GitHub Actions: this follows the gate
convention in `AGENTS.md`. It is not wired into `.githooks/pre-push`.

**Gap, from reading the code; not reproduced against a running control plane.** A call
can stay `running` after its turn has ended, with no `tool.result`:

1. A run commits `running` and `tool.started` for a call, and its process dies mid-call.
2. A person cancels. `Threads::cancel` writes `turn.cancel_requested`. No local run gets
   the signal.
3. The lease expires and `recover` starts a new generation.
4. `drive` sees the durable cancel (`threads/run.rs:143`) before `resolve_calls` looks at
   any row, and returns `Ending::Cancelled`.
5. `Threads::finish` cancels `proposed`, `pending_approval` and `approved` rows, and turns
   `running` rows `uncertain` only when the thread is execution-blocked
   (`threads/run.rs:1042`). The thread goes `idle` with the row still `running`.

The next turn's `resolve_calls` selects by `run_seq`, so it never returns to that row.
`turn_entries` builds memory from `tool.result` events, so the model is not told that a
call which may have changed something may have run. The same ending is reachable through
lost access (`threads/calls.rs:60`) and through an `Err` from `drive` after the call ran
(`threads/mod.rs:2613`).

`legacy_running_calls_become_uncertain_once_even_when_cancel_races_recovery` covers this
race only for execution-blocked threads. No fix is made here.
`NoRunningCallAfterTurnEnds` records it in `ApprovalFlow_orphan.cfg`, where the gate
requires it to fail until it is fixed.

**Checked and not a bug:** a stale generation cannot end a newer run. `finish` looks
unfenced, because it starts with `lock_ancestry`, but non-waiting endings then take the
fenced `lock` (`threads/run.rs:1015`).

**Not run when this entry was written:** TLC, SANY, the gate and the red proofs. The
tooling install was stopped by the session's permission classifier.

## 2026-11-05: First TLC run

The owner ran the install and the full gate by hand, in a throwaway committed copy of
these files. TLC 2.19 (v1.7.4) on Homebrew OpenJDK 27, 4 workers, on the Mac.

| Run | Result |
| --- | --- |
| `ApprovalFlow.cfg`, N=2, MaxGens=4, MaxReplays=1, MaxAdmin=1 | No error. 7,623,378 distinct states, depth 25, 1m46s |
| The same with MaxReplays=2 | No error. 11,655,838 distinct states, 2m37s |
| `ApprovalFlow_orphan.cfg` | `NoRunningCallAfterTurnEnds` violated, as expected |
| `tests/mutations/approval-flow-*` | 7 of 7 caught, with MaxReplays=1 |
| Plugin's `tlaplus_mcp_sany_parse` | No errors |

`ApprovalFlow.cfg` now uses MaxReplays=2, which is `tools::MAX_REPLAYS`.

The gate's trace reaches the gap through `RunErrors`, the shortest path. A scratch copy
with `RunErrors` and `AccessEnds` removed from `Next` reaches it through the path in the
entry above: `Starts`, `LeaseExpires`, `RequestsCancel`, `Recovers`, `CancelEnds`. Both
traces are of the model. **The gap is still not reproduced against a running control
plane or in a Rust test.**

The gate is not in `.githooks/pre-push`: `core.hooksPath` is unset in `~/hearth`, so
nothing installed would run it.

## 2026-11-05: The gap fixed, and reproduced in Rust

`Threads::finish` now marks every `running` row `uncertain`, with a `tool.result` and a
papercut, not only on execution-blocked threads. `open_run` stops at any `TERMINAL` event,
including `turn.stopped`, so no later run would read such a row. The recovery path's
cleanup moved to `lost_call_note`, which `finish` also uses, so a trial's copy is deleted
here too. `finish` takes those notes before its transaction, because deleting a copy
reaches a host, and takes the fenced `lock` first, so a stale generation deletes nothing.

Red proofs ran on fcnest (Linux):

| Proof | Result |
| --- | --- |
| `turn-end-settles-running-call` | Caught: `left: "running"`, `right: "uncertain"` |
| `turn-end-deletes-lost-trial` | Caught, on its second version; the first did not compile, and `expect` refused it |

The first proof is the reproduction: with the old behaviour restored, a real control plane
leaves the call `running` after a cancel beats recovery.

`NoRunningCallAfterTurnEnds` moved into `ApprovalFlow.cfg`, and `ApprovalFlow_orphan.cfg`
and its gate step are gone. On the Mac the full gate passed: 11,552,828 distinct states,
8 of 8 model defects caught.

**Not run:** the wider test files, strict clippy and `--release` on anything beyond these
two tests. `/Volumes/LaCie` and `/Volumes/HearthVM` dropped during the build of the wider
files at about 11:35, and fcnest returned `Input/output error`. That build never compiled
to a test, so it says nothing about the code either way. The lost-access and `drive`-error
paths reach the same code but have no Rust test of their own.

**Limit:** a detached command still running on the machine stays running after this. The
call is `uncertain` and its text says to check the machine, but nothing stops the process.

**Second attempt, 12:17:** fcnest was stopped and rebooted, with a clean journal recovery and
fsck. Six test files were started at `-j 1`, and the 4 GiB guard stopped cargo 2m40s later,
during compilation, so no test ran. Swap went from 6 to 9 GB in that time. Then another
LaCie-backed VM, `hearthtest`, started, and the Mac fell to 2.1 GiB free with fcnest stopped.
The wider files and clippy remain not run.

**Correction to the first entry's session report:** "critic" does exist on this branch:
`CriticVerdict` and `gate()` in `crates/hearth-control/src/improvement.rs`. The search that
missed it used `critic\b`, which cannot match `CriticVerdict`. This model does not cover it.

## 2026-11-21: Journals checked against the model

Plan and runs: `docs/plans/approval-log-conformance.md` (PR #20). Decisions taken:

- Each call a turn's end cancels gets its own `tool.cancelled` event, and `tool.started`
  carries the call's `class`. Without them a journal could not tell a cancelled call
  from an untouched one, or an outside call started on a policy from a write.
- The model follows the code where the event map found them apart: `Finish` journals
  cancels, `Reattached` journals `reattached`, and `ReattachLosesAccess` was added.
- A journal is checked one model reply at a time. A step that leaves no journal line
  is unseen, at most `MaxUnseen` = 1 in a row, the smallest the known good journals
  need. No known bad journal depends on the cap: with it raised to 50 all are still
  rejected, since the model's generation and admin bounds also limit unseen steps.
- Journals come from the test harness, not production, by the owner's choice: the two
  heartbox journals recorded in `docs/verification/` and the live instance's build
  both predate `admitted_by`. Checking production journals waits for a redeploy.
- The gate is `scripts/gate-approval-conform.sh`, check-only, about a minute and a
  half on the Mac with its red proofs.
