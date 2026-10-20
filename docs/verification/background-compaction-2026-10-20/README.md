# Background compaction (2026-10-20)

**Background.** The architecture specification (§6.2) asks for background
compaction. The conformance review marked it "Contradicts", because
summaries were built inline at turn start. The OptChat position was:
"background compaction is worth measuring against that contract". This
builds it as an opt-in, `background_compaction = true` in `control.toml`
(default off). Guide: [thread memory](../../operations/thread-memory.md).

## How it works (`threads/compaction.rs`)

- **When it runs.** After a turn ends, the control plane that ran it starts
  one pass for that thread, if none is running.
- **What it plans from.** The pass plans from one locked version of the
  thread's memory: the log length and the view.
- **What it builds.** It makes one compressor call at a time, the same calls
  inline compaction makes:
  - each is a `model_calls` row with owner `<instance>:compact:<id>`;
  - each counts against the thread's budget;
  - its summary carries the same provenance (migration 32).
- **When it stores.** Each summary is stored only if, under the thread lock,
  the thread is still idle, with no lease, and its memory is still the
  planned version. Otherwise the pass journals `superseded` and stops, and
  the next turn builds what is left inline.
- **What it never touches.** It holds no lease and touches no tool call,
  grant or approval. Its journal events (`context.compaction`,
  `"background": true`) fall between turns, where the memory rebuild
  ignores them.
- **Recovery.** Turn recovery no longer abandons background calls. Instead,
  `recover()` settles a background call that is still open after the
  compressor's timeout plus one lease, and journals it as failed
  (`control_plane_restart`).

## Results (aarch64 `fcnest`, scripted models)

`tests/optchat_journal.rs`:

| Test | What it shows | Result |
|---|---|---|
| `background_compaction_builds_what_the_next_turn_would_wait_for` | The summary is built after turn 1, before any next message. The next turn makes no compressor call, and its prompt carries the summary. The call's owner is a background owner. | ok |
| `a_turn_that_starts_during_background_compaction_wins` | A message arrives while a slow background call runs. The turn builds its own summary; the background one is not stored, and the journal says `superseded`. Both calls are billed. | ok |
| `a_stopped_background_call_is_settled_by_recovery` | The process is killed mid-call. Too young, the call stays open; past timeout plus lease, it is `abandoned` and journaled. Settling twice adds nothing. | ok |
| `turn_recovery_leaves_a_background_call_to_its_own_settling` | A background call and a turn's inline call are both in flight when the process dies. Turn recovery abandons only the turn's call, and the resumed turn completes. | ok |
| `measure_background_compaction_against_inline` (M2) | Below. | ok |

All 14 tests in the file pass, with 1 ignored. Every test checks that
memory matches the journal.

### M2: summaries a person waits for

Eight turns, each starting with a long message, scripted compressor.

| | Inline (off) | Background (on) |
|---|---|---|
| compressor calls | 7 | 8 |
| summaries built inside a turn, before it started (waited for) | 7 | 0 |
| summaries built between turns | 0 | 8 |

**The trade-off measured.**

- With background compaction, no turn waited for a summary.
- It paid one extra call: the last message was summarized though no next
  turn came.

**This is the best case.** Each next message arrived after the pass
finished, because the test waits for it. When a message arrives sooner, the
race test above shows the cost: the turn waits as it would inline, and the
background call is paid for anyway.

No real provider was called; these are counts, not latency or money.

### Red proofs

`mutants.py`, `run_mutants.py`, results in `mutants.json`. Each mutant went
red at its target.

| Mutant | Red at |
|---|---|
| stores without re-checking idle and version | the race test |
| a pass never starts | "the summary is built after the turn" |
| `recover()` never settles background calls | the settling test |
| settles regardless of age | "too young to settle" |
| turn recovery takes background calls too | "turn recovery must not claim the background call's outcome" |

## Checks run on the final tree

All on aarch64 `fcnest`:

- `cargo test --workspace --no-fail-fast`: 958 passed, 0 failed, 30
  ignored.
- `hearth-control` with `HEARTH_TEST_DATABASE_ROLE=hearth_app`: 357 passed,
  0 failed, 3 ignored.
- Console: 201 of 201 tests pass, and the typecheck is clean.
- `cargo clippy --workspace --all-targets -- -D warnings` and
  `cargo fmt --all -- --check`: clean.
- A first workspace run failed `file_edits` at random. The cause was the
  test sshd's `MaxStartups` default, now fixed in the fixture
  ([note](../test-sshd-maxstartups-2026-10-20.md)).

## Not covered

- **Default.** Background compaction is off unless configured. Turning it on
  by default should wait for real latency and cost measurements.
- **A pass started by another instance.** A pass starts only where the turn
  ran, and nothing stops two instances racing on the same thread. If they
  do, nodes are insert-only and the version check stores at most one; the
  other call is wasted and billed.
- **Real providers and real latency.** See above.
