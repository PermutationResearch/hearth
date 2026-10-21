# Thread properties on a database (2026-10-21)

**Asked:** the two properties
[properties-and-fuzz](../properties-and-fuzz-2026-10-20/README.md) left
because they need a database: memory as a function of the journal, and
budget admission. Both code paths changed this week: model switches with
successor threads, and the budget check before each call.

**Where:** `crates/hearth-control/tests/thread_properties.rs`. No product
code changed.

**How they run:** each case builds a world (`common::agent::world_with`):
a fresh Postgres database, a local sshd as the machine, and two scripted
models, `chat` and `small`. Turns go through the real thread runner and the
HTTP API: messages, `POST /api/v1/threads/{id}/successor`, cancel, deny and
`PATCH` of the budget. The plan is generated first, so each model's script
is its turns' replies in order. Every reply expects its turn's message, and
both scripts must be used up by the end.

## The properties

| Property | Cases | What it says |
|---|---|---|
| `memory_is_a_function_of_the_journal` | 24 | After every turn, on every thread: `Threads::check_memory` is `ok()`, with `expected == stored` and nothing retimed. The stored log is also what the plan says: the predecessor's log as of the switch, then the thread's own turns. |
| `budget_admission_is_the_reference_model_and_its_bound_holds` | 32 | After every step, the runner's calls, budgets, usage, states and HTTP answers are a reference admission model's. From the database alone: usage rolls up, and a budget is passed only by its last call's unreserved usage. |

`PROPTEST_CASES` raises the counts. A failure shrinks for at most 64 steps,
each a new world. No regression files are written.

### Memory: what the generator makes

- **Up to six turns after the first.** Each turn goes to a thread so far:
  a predecessor can be resumed, or a successor messaged.
- **Switches.** A switch continues a thread so far on the other model, so
  chains of switches alternate models.
- **Each turn makes 0–2 calls of the `date` tool** (it runs inside, with no
  approval), then ends one of six ways:

| End | How |
|---|---|
| answered | a text reply |
| failed: refused | HTTP 400, not retried |
| failed: cut off | an empty reply truncated at the token limit |
| cancelled while waiting | a `deploy` waits for approval; `POST …/cancel` |
| denied | `deploy` denied; the model answers |
| cancelled while running | a reply streams for about a second; the cancel goes as soon as the scripted server has the request |

The plan's oracle compares (kind, text), and a tool entry by its tool's
name, since `date` output carries a time. Each turn's end kind
(`turn.completed`, `turn.failed`, `turn.cancelled`) is checked too.

### Budget: the reference model

A call on thread *t* is made unless some thread on *t*'s chain (*t*, its
predecessor, and so on up) has a budget *b* where `used ≥ b` or
`used + reserved > b`. Here `reserved` is the prompt *t*'s last call
reported, or 0 if *t* has made no call. A call's input plus output is added
to every thread on the chain.

- **A thread waiting for its budget:** a message to it, or a switch from
  it, answers 409.
- **Raising a budget** (`PATCH`) makes that thread idle. A thread with no
  budget gets one: what it has used, plus the raise.
- **Plans:** budgets of 1–3000. Calls report 0–500 input and 0–300 output
  tokens. A turn has 1–3 calls (`date` calls, then an answer). There are
  up to six steps: messages, switches and raises.

What it checks from the database alone, without the model:

- **Usage rolls up.** A thread's `tokens_used` equals the input plus output
  of the turn calls on it and on its successors.
- **The bound.** When `tokens_used > b`, the excess is at most the subtree's
  last call's output, plus that call's prompt minus the prompt it reserved.
  (A call stays under its budget once spent, and raises only go up.)

The model's reservation is the last prompt, not `min(estimate, last
prompt)`. That holds only while every request's estimate is above any
scripted prompt. The test asserts it: every `context.request` estimate is
above 500 tokens.

## Results (aarch64 `fcnest`)

- **At the default counts:** both pass, in 16 s.
- **At `PROPTEST_CASES=256`:** both pass, in 152 s.

### Red proofs (`mutants.py`, `mutants.json`): 7/7 red, each shrunk

| Mutant | Property | Shrunk counterexample |
|---|---|---|
| check ignores the predecessor | memory | one switch whose turn is refused: the check expects 3 messages, 5 are stored |
| check ignores the switch point (takes all of the predecessor's journal) | memory | a chain of two switches, then the middle thread (a predecessor) resumed: its successor's check expects 10, 7 stored |
| a successor starts with no memory copied | memory | one switch: 3 expected, 1 stored |
| a cancelled turn leaves no memory | memory | one switch whose deploy waits and is cancelled: 4 expected, 2 stored |
| usage does not roll up to the predecessor | budget | budget 349, a successor's call of 446+191: the predecessor shows 241 used, the model 878 |
| admission reserves no prompt (`next * 0`) | budget | budget 1168, two turns: at 1142 used the runner makes a third call, which reserving the last prompt (470) refuses |
| admission checks only the successor's own budget | budget | budget 1, a successor turn of three calls: the runner makes a second call over the spent shared budget |

The logs are in `mutant-logs/`. The memory mutants were caught by
`check_memory`. Two of them, ignoring the switch point and the cancelled
turn, were caught only because the generator resumes predecessors and
cancels turns.

**One red proof fixed the test.** The budget mutants first showed up only
as a call whose outcome was `error`. The extra call had found the script
used up. The assertion now prints the calls made beside the model's, as
(thread, input, output, outcome), so the extra call reads as one.

## A finding: the bound that was asked for does not hold

The asked bound was: "`tokens_used` never exceeds the budget by more than
the last reply's output". It holds only when a call's prompt is no larger
than what it reserved.

Admission reserves the prompt the thread's last call reported
(`likely_prompt`, `threads/run.rs`). Its own doc says "a conversation only
grows", so the next prompt is usually larger, and the reserve is a floor,
not a cap.

**A thread's first call reserves nothing.** That includes a successor's
first call, though its prompt carries all of its predecessor's memory. So
a call admitted just under a budget can pass it by its whole prompt plus
its output.

The property checks the bound that holds: output, plus the prompt minus
its reserve. This is read from the code and matches the model that 256
cases agreed with. No case was written to show the larger excess on its
own.

**A possible follow-up, not made here:** reserve a successor's first call
from its predecessor's last prompt.

## Not covered

- **Summaries.** Default memory limits never summarize these short turns,
  and `small` is both a successor model and the compressor, so its script
  would interleave. Summaries stay covered by `optchat_journal.rs`.
- **Subagents, teammates and parent budgets.** Execution-blocked threads
  (`memory: false`) and retried model errors (429/5xx) are not generated
  either.
- **Anthropic-style cache tokens** in the reservation. The worlds speak
  OpenAI-compatible only.
- **Exact equality at the budget** (`used == b`, nothing reserved) is
  rarely generated. The `tokens_used >= token_budget` arm of the admission
  check is not shown to be needed.

## Whole suite

Both runs used `cargo test --release --locked --offline -j2 --config
profile.release.package.hearth-control.opt-level=0 -p hearth-control
--no-fail-fast` in `fcnest`. They ran after the last mutant, whose files
the runner had put back.

| Run | Suites | Passed | Failed | Ignored |
|---|---|---|---|---|
| as the database owner | 83 | 409 | 0 | 5 |
| `HEARTH_TEST_DATABASE_ROLE=hearth_app` | 83 | 409 | 0 | 5 |

- **What they ran on:** `HEAD` (`d40022c`) plus this test.
  - Another session's uncommitted edits to `threads/calls.rs`,
    `threads/mod.rs`, `tools.rs` and `tests/common/agent.rs` showed up in
    the shared tree at 03:36. That was after both runs had synced.
  - After the role run, the VM's copies of those four files still matched
    `HEAD`.
- **No compiler warnings** in either run, or in the property builds.
- **Not run:** clippy, and `--workspace`. Neither has a build in `fcnest`
  to reuse, and the VM had 1.3 GB free throughout.

## Running them

```bash
cargo test -p hearth-control --test thread_properties
```

```bash
PROPTEST_CASES=256 cargo test -p hearth-control --test thread_properties
```

```bash
python3 docs/verification/thread-properties-2026-10-21/run_mutants.py
```

The last runs inside the VM copy (`scripts/lima-dev.sh shell python3 …`),
one mutant at a time; the logs land in `~/mutants`.
