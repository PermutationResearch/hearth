# Fixes for defects 1–7 of the real-model journey (2026-10-20)

The [real-model journey](../real-model-journey-2026-10-20/README.md) found
seven defects. Each is fixed below, with a test that fails without the fix.

## 1. An early cancel no longer leaves the command running

- **Cause.** A cancel or timeout ends the remote process group by the id the
  group reports on stderr when it starts. One that came before the report
  ended only the local `ssh`, and the command kept running in its own
  session.
- **Fix** (`sshexec::AgentKey::run`). When the id is not known yet, the
  cancel waits, up to 10 s, for the report or for `ssh` to end, then ends
  the group through the cleanup channel opened at the start.
- **Test.** `command_writes::a_cancel_at_any_moment_leaves_nothing_running`
  cancels `bash` 16 times, at 0 to 150 ms. After each cancel it checks that
  nothing is left running.
- **Kept as designed.** A cancelled command still makes its call uncertain
  (`completion_uncertain`), and the turn ends as "reconciliation required":
  it may have done part of its work. The journey report wrongly listed this
  as part of the defect.

## 2. A request must fit the model's window

- **Before each turn call**, the request's size is estimated as in
  `context.request` (serialized UTF-8 bytes / 4). It is compared with the
  model's window plus room for a reply:
  - for Anthropic, its output limit, which is sent;
  - for other servers, which are sent no limit, `min(max_output_tokens,
    1024)`.
- **Too big:** the call is not made. The turn fails with what the request
  needs, the window, where the number came from, and how to raise it, and a
  `context_window` papercut is recorded.
- **The window** (`Model::window`) is the smaller of:
  - `context_window_tokens`, configured;
  - the window the server reports (`Model::served_window`): llama.cpp's
    `/props` (`n_ctx`), or Ollama's `/api/ps` (the loaded model's
    `context_length`). Only OpenAI-compatible servers are asked.
    - A known window is believed for a minute.
    - A server that cannot say is believed for ten minutes.
    - An Ollama whose model is not loaded yet is asked again at the next
      call. A first rerun of the journey against Ollama showed why: the
      "not known yet" answer had been believed for a minute, and four
      scenarios went through unchecked.
- **Tests.** In `model_call_rules`:
  - refused by the configured window;
  - refused by a server that reports 2,048 while 32,000 is configured;
  - an Ollama-style server: sent while its model is not loaded, then
    refused once it lists the model at 2,048;
  - allowed with room.

  The scripted server gained a settable `/props` and `/api/ps`.
- **Not covered.**
  - Ollama reports a window only once the model is loaded, so the first
    call after it unloads goes unchecked; the next one is checked.
  - Prompts are only estimated, so a request close to the limit can be
    refused, or let through, by a few percent.

## 3. Transient model failures are retried

- **What.** A turn call is asked again, up to 3 times. The pause starts at
  250 ms and doubles each time, or is what `Retry-After` asks, at most
  30 s. A person's cancel ends the wait.
- **When.** Only when the transport's own rule
  (`ProviderRetryPolicy::may_retry`, for a client that cannot reconcile)
  says a retry is safe:
  - the request never left;
  - or the provider refused it for a reason that can pass: a 429, or an
    empty reply.
- **Not retried.** A 5xx (or 408) is ambiguous to the transport: the
  provider may have run, and billed, the request. Only a client that can
  reconcile with the provider retries it. Changing that would risk paying
  twice, so it is a policy decision, not part of this fix.
- **Empty replies.** The HTTP client
  (`provider-http/src/generic.rs`, `empty_reply_is_final`) used to call
  every empty reply temporary. Now:
  - one withheld by the content filter, or cut off at the output limit
    before any content, is final (`permanent: true`): asking again would
    pay for the same result;
  - one with nothing in it, or interrupted by the provider, stays
    retryable.

  The first full test run showed this: the filtered-reply and cut-off-reply
  tests failed when such replies were retried. Pinned by the new client
  test `an_empty_reply_that_would_come_back_the_same_is_final`.
- **Records.** Each attempt is its own ledger row. Each retry is journaled
  as `model.retry` with the error and the pause.
- **Tests:**
  - an empty reply is asked again, and the turn completes;
  - four 429s → 4 requests, then "the model call failed after 4 tries: …";
  - a 503 → 1 request;
  - a 400 → 1 request.

## 4. Errors in words

`Model::converse` now returns `ModelError { message, retryable,
server_delay }` instead of `format!("{e:?}")`.

- The turn's error is "the model call failed: <the provider's message>",
  or "…failed after N tries: …".
- Tests check that it has no `TransportError {` or `boundary`.

## 5. A debugger that dies is an error

A session that ended because the adapter exited (crashed, or refused the
program) returns `is_error: true`. Ending at the time limit, or when the
program exits, is still a result.

**Test:** `debug_tool::a_debugger_that_dies_is_an_error`.

## 6. `lsp_find` on a path with no extension

It now says:

> sub has no file extension, so no language server applies; give a source
> file (servers are configured for .txt)

It used to say "…configured for . files".

## 7. A call that would pass the budget is not made

- **Rule.** Before each turn call, the call is refused when the tokens
  already used, plus the call's likely prompt, would pass a budget: this
  thread's, or one up its chain.
- **The likely prompt** is the smaller of the request's estimate and the
  prompt the thread's last call reported. A conversation only grows, and
  the estimate over-counts.
- **A thread's first call** is admitted on the budget left, as before.
- **A reply** can still pass the budget, by at most its own length.
- **Test.** Budget 1,000; the first call used 700 (500 of it prompt). The
  second is not made: `waiting_budget`, 700 used, 1 request. Before the
  fix it ran, and the thread used 1,400.

## Results (aarch64 `fcnest`)

- **New tests.**
  - `model_call_rules`: 9/9.
  - `command_writes`: 5/5 (the cancel test is new).
  - `debug_tool`: 8/8.
  - `lsp_tools`: 5/5.
  - The `provider-http` client test file `openai`: 14/14 (one new).
- **Whole tree** (after `touch`ing every file the mutants edited; see
  below):
  - `cargo test --workspace --no-fail-fast`: 1,004 passed, 0 failed, 32
    ignored (164 suites).
  - `hearth-control` as `hearth_app`: 401 passed, 0 failed, 5 ignored.
  - `cargo clippy --workspace --all-targets -- -D warnings` and
    `cargo fmt --all -- --check`: clean.
- **Two runs before that were not clean, for reasons outside these fixes:**
  - **A stale mutant build.** A `-p hearth-control` run right after the
    mutants reused the mutated `provider-http` build: syncing from the Mac
    had set the restored file's time back to before the mutant build.
    Touching the edited files fixed it; the sync itself was fixed later
    the same day
    ([lima-sync-rebuilds](../lima-sync-rebuilds-2026-10-20/README.md)).
  - **A test-fixture race under load.** In one role run,
    `changes::a_run_records_what_it_changed` and
    `subagents::at_most_four_run_at_once` failed. The first shows "REMOTE
    HOST IDENTIFICATION HAS CHANGED": `TestSshd` picks a free port, lets it
    go, then starts sshd, so under load another test's sshd can take the
    port. Five reruns of both passed. The fixture race was fixed afterwards
    ([test-sshd-port-race](../test-sshd-port-race-2026-10-20/README.md)).
- **The journey against Ollama again** (`journey-ollama-4k-after.jsonl`).
  - With Ollama's 4,096-token window, every scenario now stops before any
    call that would not fit, with "the request needs about 3,9xx tokens,
    and 1024 more for the reply, but model chat has a 4096-token context
    window (what the model server reports); raise the server's context
    length (Ollama: OLLAMA_CONTEXT_LENGTH…".
  - Two threads made one call first, before Ollama had loaded the model.
  - Before the fix, the same run ended in empty replies, invented tool
    calls, and Rust error dumps.

### Red proofs (`mutants.py`, results in `mutants.json`)

All 10 went red at their target:

| Mutant | Red at |
|---|---|
| a cancel does not wait for the group's report | "cancelled commands left running": at 10 ms, `sleep 4701` was still running |
| no retry | the empty-reply test (the turn failed on the first empty reply) |
| errors as debug dumps | the turn's error was `TransportError { message: …, boundary: ProviderRejected { permanent: true }, … }` |
| no window check | "nothing was sent" (configured window) |
| the server's window ignored | "nothing was sent" (2,048 reported, 32,000 configured) |
| the budget not reserved | the thread was `idle`, not `waiting_budget`: the call ran past the budget |
| a dead debugger is a success | "nothing was debugged": `is_error` was false |
| the old `lsp_find` message | "no language server is configured for . files" |
| a "not loaded yet" answer is believed for a minute | "loaded at 2,048: not sent": the second call was sent anyway |
| a filtered empty reply is retried | `provider_stops::a_wholly_filtered_reply_fails_the_turn` (it was retried, and the turn failed on the script's end, not the filter) |
