# Formal models

`ApprovalFlow.tla` models one turn's tool calls: admission, a person's decision,
running, the journal, and restarts. Run it with:

```sh
bash scripts/gate-approval-flow.sh --quick
```

TLC proves properties of the model. It does not read the Rust. Each action names
the code it stands for. What checks that they still agree is the journal: recorded
journals are checked against the model (below), which catches the code doing
something the model forbids or the model no longer describing what the code writes.
It does not prove the code: a path no checked journal takes is not covered, so still
review the two together when either changes. The red proofs in
`tests/mutations/approval-flow-*` patch the model, not the code: they show that an
invariant can fail, not that Hearth holds it.

The Rust side of a call's states is `crates/hearth-approval`: the steps a row may
take, and the permit a call needs to run. Kani proves that crate
(`docs/verification/approval-path.md`). This model and that crate are two
descriptions of the same path, checked by different tools; a test compares the
crate's steps with the row's trigger. The crate is compared with this model only
through the journals the control plane writes, not directly.

## Where the facts come from

| In the model | In the code |
| --- | --- |
| `Forward` | the trigger `thread_tool_calls_forward`, migration 0074 |
| `Admission` | `tools::decide` |
| `Owner` | `lock` and `telemetry::require_lease` |
| `Finish` | `Threads::finish`, `threads/run.rs` |
| `Starts`, `Waits`, `Refused` | `Threads::execute`, `threads/calls.rs` |
| `RunsAgain`, `GivesUp`, `MarkedUncertain`, `Reattached` | the `running` arm of `resolve_calls` |
| `Approves`, `Denies` | `Threads::decide`, `threads/mod.rs` |
| `Answers` | `Threads::answer`, `threads/questions.rs` |

## What is left out

Nothing here covers these, so no result says anything about them:

- who may decide (`authz`, and the browser requirement in
  `docs/decisions/decisions-need-a-browser.md`)
- provider-native sessions (`threads/sessions/permissions.rs`), which are not
  decided by team rules
- the purchase broker and guest egress, which have their own approval paths
- the improvement critic (`CriticVerdict` and `gate` in `improvement.rs`)
- further model replies and later turns: one reply's calls, one turn
- budgets, verify, subagents, fleet workers, person commands, legacy
  execution-blocked threads
- the classification of a command as read-only: `kind` is given, not derived
- liveness: these are all safety properties, so "an approved call eventually runs"
  is not checked

The bounds are in each `.cfg`. A bug that needs more calls, generations or admin
changes than a configuration allows is not found by it.

## Checking journals against the model

`TraceApprovalFlow.tla` asks whether a recorded journal is a behaviour of
`ApprovalFlow`, one model reply at a time. `scripts/approval_trace.py` cuts a journal
into replies and maps its events to the model's records
([approval-flow-events.md](approval-flow-events.md)); `scripts/approval-conform.sh`
runs TLC on each reply. The gate runs every journal with a known answer
(`traces/expected.tsv`) and the checker's red proofs:

```sh
bash scripts/gate-approval-conform.sh --quick
```

Before a push, `.githooks/pre-push` runs the same quick gate on each pushed commit
that changes the checker, the model or its journals
(`scripts/approval-conform-pre-push.sh`), in a temporary worktree of that commit. A
push changing only `threads/mod.rs` runs the converter's tests. The full gate, whose
red proofs patch files, is left to a person.

The known journals are the recorded fixture, harness journals from nine tests, and
eleven bad journals that must fail at a known line ([traces/README.md](traces/README.md)).
No production journal has been checked: the live instance runs a build older than the
fields the check needs. A lost-access reattach (`ReattachLosesAccess`) is in the model
but in no checked journal.
