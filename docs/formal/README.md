# Formal models

`ApprovalFlow.tla` models one turn's tool calls: admission, a person's decision,
running, the journal, and restarts. Run it with:

```sh
bash scripts/gate-approval-flow.sh --quick
```

TLC proves properties of the model. It does not read the Rust. Each action names
the code it stands for, and nothing checks that they still agree, so review the
two together when either changes. The red proofs in
`tests/mutations/approval-flow-*` patch the model, not the code: they show that an
invariant can fail, not that Hearth holds it.

The Rust side of a call's states is `crates/hearth-approval`: the steps a row may
take, and the permit a call needs to run. Kani proves that crate
(`docs/verification/approval-path.md`). This model and that crate are two
descriptions of the same path, checked by different tools; a test compares the
crate's steps with the row's trigger, and nothing compares either with this model.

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
