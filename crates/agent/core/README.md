# hearth-agent-core

`hearth-agent-core` is the dependency-light lifecycle kernel for embeddable HSM
agents. It owns one ordered driver, accepted `Turn` handles, typed lifecycle
events, explicit cancellation, and the executor-facing trait. It does not own
providers, tools, context policy, persistence, tenancy, credentials,
governance, HTTP, Console behavior, or Company OS state.

## Public API

| Type | Contract |
|---|---|
| `Agent`, `AgentBuilder` | Cheap cloneable command handle and driver construction |
| `AgentRuntime` | Two-operation runtime seam: spawn the driver and create a lazy cancellation deadline |
| `Prompt`, `Turn`, `TurnResult` | Accepted input, completion handle, and typed terminal result |
| `TurnCancellation` | Per-turn capability observed by the driver and executor adapter |
| `TurnExecutor` | The only seam implemented by transport/product adapters |
| `AgentError` | Lifecycle, cancellation, reconciliation, and executor failure classes |
| `AgentEvent`, `AgentEventKind`, `AgentEvents` | Versioned ordered event protocol and receiver |
| `EventSink`, `EventError` | Executor-facing typed event emission |

The machine contract in `scripts/runtime-inventory-contract.mjs` freezes these
fourteen public types and the six allowed direct dependencies (`serde`,
`serde_json`, `thiserror`, `event-listener`, `futures-channel`, and
`futures-util`). Tokio is a dev-only test executor here; the production Tokio
adapter lives in `hearth-agent-runtime`.

## Lifecycle

- `Agent::new(executor, runtime)` returns a result-only agent with a true no-op
  event sink. `AgentBuilder::with_events` opts an observing surface into the
  ordered stream. `hearth-agent-runtime::TokioRuntime` is the canonical Tokio
  adapter.
- `Agent::prompt` validates and queues one turn, returning immediately after
  admission. Turns execute strictly in submission order.
- Dropping a `Turn` abandons result interest without cancelling work.
- `Turn::cancel` is explicit and idempotent. An already-cancelled queued turn
  never polls its executor. Cancelling active work drops the executor future,
  resolves `Turn::result` with `AgentError::Cancelled`, emits `run.failed`, and
  leaves the driver available for later turns.
- Executors receive `TurnCancellation` for cooperative child cleanup. Product
  adapters remain responsible for proving their child-process/provider
  finality when their future is dropped.
- Dropping every `Agent` handle closes the command stream; dropping the event
  receiver never breaks turn execution.

## Dependency direction

Provider-neutral transport, context, tool contracts, governed execution, and
Company OS adapters depend on this crate. This crate never depends back on
them. Ambiguous external outcomes are typed as
`AgentError::ReconciliationRequired`; retry, recovery, journals, and receipts
remain adapter responsibilities.
