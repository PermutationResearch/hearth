# A25: truncated replies fail closed (2026-10-20)

Platform: aarch64 `fcnest` (Ubuntu 24.04, Postgres 16), release profile with
`hearth-control.opt-level=0`, `-j2`, run through `scripts/lima-dev.sh`.
Component evidence only: no physical host, no live provider.

## Contract

- A tool call in a reply the provider cut off at its output-token limit is never
  admitted. It is recorded `failed` with a result telling the model nothing ran
  and why; a `truncated_call` friction row is kept; the model gets one more call.
  Calls a person already approved keep their exact, human-reviewed arguments.
- A cut-off answer is completed with the executor's visible marker appended
  (`[response truncated: …]`) and `truncated: true` in the journal and memory.
- A cut-off reply with nothing in it fails the turn with "output-token limit".
  On OpenAI-compatible routes the lifted client refuses it first (now naming the
  limit), so the ledger records `error` with unknown usage. Anthropic/Responses
  routes reach Hearth's runner guard, which journals the reply (usage billed)
  and fails the turn; that branch has no direct test here.

## Results

- RED on the pre-fix source (`red-tests.log`): 3/3 failed at the intended
  assertions: the cut-off `bash` call wrote its marker file; the cut-off answer
  had no marker; the empty reply's failure did not name the limit (the old code
  already refused to complete it).
- GREEN after the fix: `truncated_replies` 3/3, `threads` 18, `thread_tools` 27,
  `usage_accounting` 7, `optchat_durability` 5, `prompt_cache` 2;
  `hearth-agent-provider-http` 37/37.

Files: `crates/hearth-control/src/threads/run.rs`, `threads/calls.rs`,
`crates/agent/provider-http/src/generic.rs` (recorded in `crates/agent/PROVENANCE.md`),
`crates/hearth-control/tests/truncated_replies.rs`.
