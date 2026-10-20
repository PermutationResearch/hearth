# Provider stops other than the token limit (2026-10-20)

**Found by** the DeepInfer review. DeepSeek's chat completion API documents
these `finish_reason` values:

- `insufficient_system_resource` ("interrupted due to insufficient resource
  of the inference system");
- `aborted`;
- `content_filter`.

DeepInfer's engine has the same reasons (`csrc/engine/sequence.hpp:30-64` at
`774ce244`). Hearth's OpenAI-compatible decoder treated only `length` as
incomplete, so all three passed as complete replies. Their text became a
turn's final answer, and their tool calls ran.

## What changed

- **Transport** (`crates/agent`, recorded in `PROVENANCE.md`).
  - `ChatResponse::output_stop`: `OutputStop::Interrupted(reason)` or
    `Filtered`. Replays carry it.
  - The OpenAI-compatible codec maps the three reasons, buffered and
    streamed (`ProviderStreamEvent::OutputStopped`). Unknown reasons stay a
    normal finish.
  - A reply with no content refuses with the matching wording.
- **Thread runtime** (`hearth-control`).
  - **Interrupted.** The turn fails, and nothing from the reply is journaled,
    put in memory or run. The ledger row ends `error` with the reply's usage,
    so the call is still billed, and a `model_interrupted` papercut is
    recorded.
  - **Filtered.** The answer is kept with
    `[response filtered: the provider's content filter withheld some of this answer]`
    and `"filtered": true` in its journal event. Its tool calls are refused
    before admission (`filtered_call`, papercut `filtered_call`). A
    whitespace-only filtered reply fails the turn; an empty one is refused by
    the transport.
  - **The compressor.** An interrupted or filtered summary is a failed
    attempt. It is retried, then replaced by the deterministic cut, and never
    installed.
- **The lifted executor.** Same rules: an interrupted reply fails the turn; a
  filtered answer is marked and its calls are never admitted.
- **The scripted model.** `Reply::finishing(reason)` reports a chosen
  `finish_reason` on the OpenAI chat wire.

## Results (aarch64 `fcnest`)

| Tests | Result |
|---|---|
| `hearth-agent-provider-http` unit tests, including the three new codec tests (buffered and streamed) | 16 passed |
| `hearth-agent-transport` `tests/stack.rs`, including 2 new executor tests | 53 passed |
| `hearth-control` `tests/provider_stops.rs` (new) | 5 passed |
| `tests/truncated_replies.rs` (unchanged) | 3 passed |
| `tests/optchat_journal.rs`, with the new `an_interrupted_summary_is_never_installed` | 9 passed, 1 ignored |

The five `provider_stops` tests check the following:

1. **Interrupted, with a tool call and text.** Nothing is journaled and the
   tool does not run. The ledger row is `error`, keeping 40 input and 7
   output tokens. Memory holds only the person's message.
2. **Aborted text.** The turn fails, and the text is not memory.
3. **Filtered answer.** It is kept, marked, and flagged in the journal and in
   memory.
4. **Filtered tool call.** It is never admitted, and the model is told why.
5. **Wholly filtered reply.** The turn fails.

Each test checks that memory still matches the journal.

Whole-tree checks on the final state:

- `cargo test --workspace`: 953 passed, 0 failed, 30 ignored (941 before;
  12 tests were added since, 11 of them in this change).
- `hearth-control` with `HEARTH_TEST_DATABASE_ROLE=hearth_app`: 352 passed,
  0 failed, 3 ignored.
- `cargo clippy --workspace --all-targets -- -D warnings`: clean, after one
  `unnecessary_unwrap` in a new test was fixed.
- `cargo fmt --all -- --check`: clean.
- `scripts/check-before-commit.sh` on the changed files: passed or skipped.
  The gitleaks hook scans only staged files and nothing was staged, so
  `gitleaks dir` was also run on the new files: no leaks.

### Red proofs

Each mutant was applied to the VM copy, run against its target test, and
reverted (`mutants.py`, `run_mutants.py`, results in `mutants.json`). Each
went red at its intended assertion.

| Mutant | Red at |
|---|---|
| codec: interrupting reasons unmapped | interrupted turn test, "a tool call from an interrupted reply ran" |
| the same | codec unit test for interrupting reasons |
| codec: `content_filter` unmapped | filtered tool call test, "a tool call from a filtered reply ran" |
| runtime ignores an interrupted reply | interrupted turn test, "a tool call from an interrupted reply ran" |
| admission ignores a filtered reply | filtered tool call test |
| filtered answer not marked | "a filtered answer must say so" |
| compressor accepts an interrupted summary | `an_interrupted_summary_is_never_installed` |
| executor ignores an interrupted reply | `an_interrupted_reply_fails_the_turn_and_none_of_it_is_used` |

## Not covered

- **Anthropic and OpenAI Responses stop reasons**, such as Anthropic's
  `refusal` and Responses `incomplete` details other than the token limit.
  Only the OpenAI-compatible decoder changed.
- **Automatic retry of an interrupted call.** None is made: the person sends
  again. Any streamed partial text was already shown live and is not kept.
- **A real DeepSeek endpoint.** The wire shapes come from DeepSeek's API
  reference and the scripted model.
