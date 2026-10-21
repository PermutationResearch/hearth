# Eval harness, phase 1 (2026-10-21)

**Plan:** [trace-replay eval harness](../../plans/eval-harness.md), phase 1:
cases rebuilt from journals with the view digest check, graders with their
tested replies, offline tests.

**What was built:**

- **`hearth_control::eval`** (`src/eval.rs`): a case and its graders, as
  data a person writes.
  - **A case** names a decision point: a thread, its run's `turn.started`
    seq, and the model call (`step`) within the run. It stores no input.
  - **Graders:** `next_action`, `tool_args` (JSON Pointer predicates:
    `equals`, `matches`, `present`), `never`, `answer` (patterns to match and
    to avoid), combined with `all` and `any`.
  - **A verdict is a reason code,** such as `never.called:deploy` or
    `answer.missing:0`: tool names and pattern numbers, never words from the
    reply.
  - **Tested replies.** Each case carries replies that must pass and replies
    that must fail, each failing one with the reason it must fail for.
    `Case::problems` grades them before any model is called, so a grader
    that accepts everything, or refuses for the wrong reason, fails on its
    own.
  - **Unknown fields are refused** everywhere, so a misspelt option is never
    silently ignored.
- **`Threads::eval_case`** (`src/threads/eval.rs`): the request of a
  decision point, rebuilt, for someone who may view the thread
  (`Action::ViewThread`).
  - **The view** comes from the parts its turn recorded (`view_parts`),
    through `memory::load_view` and the tree's own renderer.
  - **The digest check.** The rebuilt view is checked against the turn's
    `view_sha256`. A difference that no redaction record explains is
    refused (`Error::Conflict`). A redacted view is rebuilt as it reads now
    and marked `view_exact: false`, never called exact.
  - **Redactions** are named by what they changed: `view` (a line of it),
    `run` (the message or an event before the call) and `thread` (its
    title, verify command or preamble).
  - **The run so far** is the run's events before the step's reply. The
    progress note is the last `todo.updated` before it. Private provider
    state is not replayed.
  - **The profile.** `same_profile` says whether the code's prompts and
    tools, with the thread's preamble and notes, still digest to the
    thread's `profile_digest`.
  - **The step's recorded reply** is returned as graders see it.
- **One request builder.** `request_messages` (`threads/run.rs`) now builds
  every model call's messages: system prompt, view with the ask, the run so
  far, progress. A run and a rebuild both call it, so they cannot drift.
  `progress_context` takes an optional upper bound for this.

**Not in phase 1:** storage (`eval_suites`, `eval_cases` and the rest), the
split by thread chain, the runner, verdicts, the API and the CLI. Those are
phase 2.

## Tests

These ran in the Lima VM `fcnest` through `scripts/lima-dev.sh`, against
PostgreSQL 16.15 in the VM.

| Run | Result |
|---|---|
| `tests/eval_graders.rs` | 12 passed, 0 failed |
| `tests/eval_cases.rs` | 5 passed, 0 failed |
| `cargo test -p hearth-control --no-fail-fast` | 94 suites: 515 passed, 0 failed, 5 ignored |
| The same, as `hearth_app` | 94 suites: 515 passed, 0 failed, 5 ignored |

Neither full run printed a warning or a "never executed" line. The
full suites ran after notes phase 1 (`62effdc`), so they cover both.

**`tests/eval_cases.rs`** (real PostgreSQL, scripted models, FakeRpc hosts):

- **A rebuilt request is what the model was sent at every step.** A thread
  runs two turns of two model calls each (a `todo` call then an answer; a
  `zoom` into the first turn's memory, then an answer). Each of the four
  rebuilt requests is encoded as the OpenAI-compatible wire carries it and
  compared with the request the scripted model recorded, messages and tools
  alike. The test also checks that the fixture means something: progress
  appears only after the `todo` call, and the second view holds the first
  turn.
- A step or turn the run does not have is refused.
- A view whose line was changed outside a redaction is refused.
- **A redacted view is rebuilt as redacted.** It runs the real redaction:
  the embedded rule set, a published profile and `scan::scan_thread` over
  a key in the first message. The view is then rebuilt with `view_exact:
  false` and `view` among its redactions, and without the key.
- Only someone who may view the thread can rebuild it.

**`tests/eval_graders.rs`** (offline): every grader passing and failing
with its reason code; `all` and `any`; a case proved by its replies; a
grader that accepts everything; one that refuses for the wrong reason;
missing replies; graders that cannot judge; unknown fields; a journaled
reply's arguments.

## Red proofs

Each mutant was applied in the VM copy, the named test run, and the file put
back (`run_mutants.py` from live usage, `mutants.py`); logs are in
`mutant-logs/`, results in `mutants.json`.

| Mutant | What it breaks | Caught by |
|---|---|---|
| `digest-unchecked` | the view digest is not compared | the tampered view is accepted |
| `redaction-unseen` | memory-line redactions are not looked up | a redacted view is refused as tampered |
| `step-includes-its-reply` | the run so far includes the step's own reply | the step-by-step comparison |
| `progress-as-of-now` | the progress note is today's, not the step's | the step-by-step comparison |
| `view-part-dropped` | the view's first line is dropped | the rebuild refuses a view that does not tile its log |
| `anyone-rebuilds` | the view authorization is skipped | bob rebuilds Alice's thread |
| `never-accepts-everything` | `never` finds no forbidden call | `never_names_the_forbidden_call` |
| `reason-renamed` | `never` gives another reason code | the case's failing reply names the old one |
| `all-asks-only-its-first` | `all` grades its first part only | `all_fails_on_its_first_failing_part…` |
| `tool-args-first-call-only` | only the first call to the tool is tried | a later call that meets every predicate |
| `any-reason-accepted` | a failing reply's reason is not compared | `a_grader_that_refuses_for_the_wrong_reason_fails_too` |
| `passing-failures-ignored` | a failing reply that passes is not reported | `a_grader_that_accepts_everything_fails_on_its_own_replies` |

**Two mutants were rewritten after a first run:**

- **`anyone-rebuilds`** first replaced the caller with
  `Principal::LocalAdmin`, which is refused too, so bob was still refused
  and the test passed. The mutant now skips the check (`self.thread(id)`).
- **`view-part-dropped`** first cut the last line. The first turn's view is
  empty (memory gets the message when the turn ends), so the cut underflowed
  and panicked inside the mutant, not in the test. It now drops the first
  line.

All twelve end red at their test.
