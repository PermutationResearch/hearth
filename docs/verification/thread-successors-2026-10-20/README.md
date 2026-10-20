# Switching models with successor threads (2026-10-20)

**The rule.** A model swap is explicit (recorded), bounded (same authority,
budget, exits), reversible, a control-plane decision, audited, and never
chosen by the model.

**The owner's choice.** "A person-issued switch starts a new thread bound to
the chosen model, with an explicit, journaled context transfer; the original
thread keeps its pinned binding and can be resumed to reverse it."

The first draft rebound the thread in place (`PATCH model`). It collided
with the immutable, digest-pinned provider binding (migration 0018, whose
trigger already says "create a new thread"). It was reverted unapplied; the
patch is kept in `~/hearth-backups/model-swap-draft-2026-10-20.patch`.

## What was built

- **`POST /api/v1/threads/{id}/successor`** `{model, message}` →
  `Threads::succeed` (`threads/successors.rs`). It answers `201` with the
  new thread.
- **Who and when.**
  - Only the thread's starter may switch, with the same check as changing
    its mode. A refused attempt is audited as denied.
  - Only between turns. A running turn or a pending approval → `409`; a
    spent budget → `409`.
  - Only to another configured model. An unknown or the same model → `400`.
  - Not for a subagent, a teammate's thread or a native-provider thread
    (`409`).
  - The agent has no tool for it, so a model never picks its successor.
- **Same bounds.** The successor runs as the same person, on the same
  machine, with the same working directory, mode and verify check. Its
  binding is a fresh pin to the new model on the built-in provider, made by
  the normal thread-creation path, whose machine check runs again.
- **One budget.**
  - Migration 33 adds `threads.predecessor_thread_id`. A thread has one
    link up: a subagent's parent or a successor's predecessor, never both
    (`threads_successor_shape`). The link is frozen with the binding (the
    replaced `hearth_immutable_provider_binding`).
  - Usage, budget checks and lock order follow that link as they follow a
    parent. The successor's usage counts against its predecessor's budget,
    and work on either thread spends the same budget.
  - The gateway's chain queries were not changed: they serve native
    providers, which can be neither successors nor predecessors.
- **The transfer, in one transaction under the predecessor's lock.**
  1. The predecessor's memory log must be exactly what its journal implies,
     or nothing is created.
  2. The log is copied in order, then the summaries (with their provenance;
     their digests stay valid) and the view.
  3. The successor's `thread.created` carries `predecessor`: `{thread,
     model, through_seq, memory_messages, memory_sha256}`.
  4. Its first `user.message` follows.
  5. The predecessor gets `thread.succeeded` `{thread, model,
     through_seq}`.
  6. After the commit, the audit record `thread.create` carries
     `{thread, predecessor}`.
- **Still a function of the journal.** The memory check and the restore
  now rebuild a successor's expected log through the chain: each
  predecessor's log through its `through_seq`, then the successor's own
  turns.
- **Console.** The timeline notes both sides: "Continued on X from a thread
  on Y, with its memory (n messages)" and "Continued on X in a new thread…".
  There is no switch control yet; the switch is API-only.

## Results (aarch64 `fcnest`, real Postgres and sshd, scripted models)

`tests/thread_successors.rs`, 6/6:

| Test | Shows |
|---|---|
| `a_successor_continues_on_the_chosen_model_with_the_memory_it_took_over` | new thread on `small`, same mode, workdir, verify, title and person; the predecessor's binding is unchanged; `small` was sent the old memory and `chat` was not asked again; no tool offered to the model names or takes a model; both journal events and the audit row; the memory check passes, 4 expected and 4 stored |
| `the_predecessor_keeps_its_model_and_resuming_it_reverses_the_switch` | a message to the predecessor runs on `chat` without the successor's turn. Both models' first views have the same `view_sha256`. Switching the successor back to `chat` carries all of it; that chain of two checks with 6 messages. |
| `a_successor_shares_its_predecessors_budget` | budget 1000: 600 used before and 600 by the successor. The predecessor shows 1200, and the successor's next turn stops at the budget without a model call. |
| `only_the_starter_switches_between_turns_to_another_known_model` | refused during an approval (409), for an unknown model and the same model (400), for a viewer and for a team admin who did not start it (403); no thread made |
| `a_memory_that_does_not_match_its_journal_is_not_carried_over` | an extra log row → 409, no thread made |
| `the_link_is_fixed_and_shaped_at_the_storage_boundary` | clearing the link is refused by the trigger; a parent beside a predecessor is refused by the check |

Whole-tree checks:

- **Workspace** (`cargo test --workspace --no-fail-fast`): 981 passed, 1
  failed, 31 ignored. The failure was
  `migrations::legacy_root_threads_are_classified_without_rewriting_their_workspace_or_history`.
  It compares legacy thread rows before and after migrating, so the new
  NULL column showed up as a difference. Like the columns added before it,
  the column is now left out of that comparison and asserted NULL
  separately. `migrations` then passed 8/8. The whole workspace was not
  re-run after that test-only fix.
- **`hearth_app` role**: `hearth-control` with
  `HEARTH_TEST_DATABASE_ROLE=hearth_app`, run after the fix, passed 381, 0
  failed, 4 ignored.
- **Lint and format.** `cargo clippy --workspace --all-targets -- -D
  warnings` and `cargo fmt --all -- --check` are clean.
- **Console**: 202/202 tests (one new timeline test) and `npm run
  typecheck` pass.
- **Guards.** `scripts/ledger_column_guard.py` accepts migration 33: it
  replaces the one column-list guard on `threads`.

### Red proofs (`mutants.py`, results in `mutants.json`)

All 7 went red at their target:

| Mutant | Red at |
|---|---|
| the memory is not copied | "the successor's model sees \"what is the answer?\"" |
| usage does not roll up to the predecessor | the predecessor showed 600 used, not 1200 |
| the budget check does not look up the chain | the successor's next turn ran (state `idle`, not `waiting_budget`) |
| a switch is allowed mid-turn | `201` during a pending approval, not `409` |
| the switch is authorized as viewing the thread | `201` for a person who did not start it, not `403` |
| the memory precheck is dropped | `201` over a log with a message the journal never had |
| the memory check ignores the predecessor | `MemoryCheck { expected: 2, stored: 4, differing: [0, 1] }` |

## Not covered

- **No console control.** The switch is API-only; the console shows what
  happened but offers no button.
- **The views match only when nothing is left to summarize.** The test
  compares views when every line already has its summary. When lines are
  pending, each thread summarizes them separately, with the compressor, and
  the lines can differ.
- **No restart mid-switch test.** The switch is one transaction, so a crash
  leaves either nothing or everything. Its audit row is written after the
  commit, as for every created thread, so a crash between the two leaves
  the thread without its audit row.
- **Several successors.** A thread can be switched more than once, giving
  sibling successors. They all share its budget; nothing else ties them
  together.
- **Raising a shared budget.** A successor stopped by its predecessor's
  budget needs the predecessor's budget raised. A budget set on the
  successor caps only the successor.
- **Gateway accounting.** Native-provider usage does not follow predecessor
  links. No native thread can be in a chain today; that holds only while
  the switch refuses native threads.
