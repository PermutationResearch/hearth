# A23: private provider continuation state (2026-10-20)

Platform: aarch64 `fcnest` (Ubuntu 24.04, Postgres 16), release profile with
`hearth-control.opt-level=0`, `-j2`, through `scripts/lima-dev.sh`. Scripted
OpenAI Responses server; no live provider, so real provider acceptance and the
cost effect of replay were not measured.

## Change

- `models::Reply` carries the provider's `reasoning` items (Responses reasoning
  with `encrypted_content`; Anthropic signed thinking uses the same type).
- Migration 25 `thread_provider_state`: one row per journaled assistant
  message, ≤1 MiB, keyed to its `thread_events` row. No API, SSE, AHP or console
  path reads it. Replies over the bound continue without replay (the pre-A23
  behaviour).
- The runner writes the row in the reply's journal transaction, attaches it to
  that assistant message when it rebuilds the run's messages, and clears the
  thread's rows when a new run starts.
- `hearth-testmodel` gained `/v1/responses` (JSON and SSE, `with_reasoning`).
  The agent test world can pick the thread model's wire format (`world_of`).

## Results

- Mutant (replay line removed, VM copy only): `provider_state` failed at the
  intended assertion, "the reasoning item was not replayed verbatim"
  (`mutant-tests.log`). The original pre-A23 source has no Responses test
  server, so this isolated mutant is the RED proof.
- GREEN: `provider_state` 1 (verbatim replay before its function call; secret
  absent from the journal, thread, tool-calls and model-calls APIs; next run
  neither replays nor keeps it), `migrations` 8 (populated 22→25 upgrade),
  `threads` 18, `thread_tools` 27, `truncated_replies` 3, `usage_accounting` 7,
  `optchat_durability` 5, `prompt_cache` 2; `hearth-testmodel` 7.
