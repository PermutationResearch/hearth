# The agent chain: where it comes from

These crates are copies of the Company OS agent chain, lifted for Hearth's built-in agent ([plan](../../docs/plans/slice-threads.md), decision T-D6).

| | |
|---|---|
| Source | Company OS (`hyper-stigmergic-morphogenesisII`), local `main` |
| Source commit | `5da7e66ce3c2f3df26a6fd4eb07f49fc734a4f78` (2026-10-16) |
| Taken with | `git archive main crates/hsm-agent-…` (committed content only, nothing from a working tree) |
| Lifted on | 2026-10-17 |
| Source licence | MIT with the OpenAI/Anthropic rider, Copyright (c) 2026 Permutation Research: [LICENSES/company-os/LICENSE](LICENSES/company-os/LICENSE). Company OS added the rider on 2026-10-22; it was plain MIT when these crates were lifted. |

| Here | Was |
|---|---|
| `core` (`hearth-agent-core`) | `crates/hsm-agent-core` |
| `tools` (`hearth-agent-tools`) | `crates/hsm-agent-tools` |
| `tools-macros` (`hearth-agent-tools-macros`) | `crates/hsm-agent-tools-macros` |
| `transport` (`hearth-agent-transport`) | `crates/hsm-agent-transport` |
| `provider-http` (`hearth-agent-provider-http`) | `crates/hsm-agent-provider-http` |
| `context` (`hearth-agent-context`) | `crates/hsm-agent-context` |
| `runtime` (`hearth-agent-runtime`) | `crates/hsm-agent-runtime` |

`runtime` came along earlier than the plan said: the transport crate's own tests use it, and they are the evidence that the lift works. It holds the session kernel (`rewind`, `fork_at`) that the Orbs slice needs anyway.

## nanocodex

Twelve files derive from [nanocodex](https://github.com/gakonst/nanocodex) at commit `81386c9885c96c91fba235d634e391b198e660f1`, licensed `MIT OR Apache-2.0`. Each keeps its "Provenance (Apache-2.0 §4)" header listing what changed from upstream. The licence texts and Company OS's record of that copy are in [LICENSES/nanocodex](LICENSES/nanocodex). The upstream source itself was not copied here; the headers' mention of `third_party/nanocodex/` refers to the Company OS repository.

- `context/src/estimate.rs`, `context/src/manager.rs`
- `core/src/agent.rs`, `core/src/events.rs`
- `tools-macros/src/lib.rs`
- `tools/src/lib.rs`, `tools/src/mcp_config.rs`, `tools/src/mcp_protocol.rs`, `tools/src/tool_search.rs`
- `transport/src/attempt.rs`, `transport/src/executor.rs`, `transport/src/retry.rs`

## What changed in the lift

- **Names.** Package and crate names `hsm-agent-*` / `hsm_agent_*` became `hearth-agent-*` / `hearth_agent_*`; path dependencies point at the new directories. No other identifiers, wire strings or schema names were changed.
- **TLS.** `provider-http` uses the workspace's `reqwest` 0.13 (rustls without a bundled provider) instead of `reqwest` 0.12 with its default TLS, and `ReqwestTransport::new` installs rustls's `ring` provider if none is installed. The test servers use the workspace's `axum` 0.8 instead of 0.7.
- **Left out:**
  - `tools`: the `code-mode` protocol (`code_mode.rs`) and the `web-search` wire (`web_search_wire.rs`), with their features (at the original lift; Code Mode adoption is recorded below);
  - `provider-http`: the browser Fetch and WASI transports (`js_fetch.rs`, `wasi_http.rs`), their wasm dependencies and features, the WASI probe example and its live test script;
  - `transport`: the `observation_projection_experiment` example.
- **Not lifted at all:** `hsm-agent-cli` (its ACP server is agent-side and carries Company OS scopes and handoff), `hsm-agent-adapters`, `-bindings`, `-web`, and `company-os-run-capability`.
- **Lints.** The crates keep `lints.workspace = true`; Hearth's workspace now carries the same `unsafe`/clippy lint table Company OS had.

## Evidence

In the dev VM on 2026-10-17, `cargo test` over the seven crates: 354 passed, 0 failed, 1 ignored (ignored upstream too); `hearth-agent-tools --features full`: 52 passed.

Fixes found later should be made here; nothing syncs these copies with Company OS.

## Changed here since the lift

- `provider-http/src/openai.rs`: optional Anthropic-style prompt caching on OpenAI-compatible routes (`prompt_cache`: a breakpoint after the system prompt and the top-level marker, as OpenRouter accepts for Claude models), and cache writes read from `prompt_tokens_details.cache_write_tokens` too ([plan](../../docs/plans/slice-threads.md) T-D15).
- `provider-http/src/generic.rs`: an empty completed reply that the provider cut off at its output-token limit is refused as "provider hit its output-token limit before producing any content" (the executor's wording) instead of the generic "neither message content nor tool calls" (Hearth finding A25, 2026-10-20). Still refused either way.
- `tools/src/mcp_host.rs`: lazy discovery applies each server's enabled/disabled tool filters (through `deferred_entries_for_page`, as eager discovery does) and keeps every page of a paginated `tools/list`, committing them only at the last page and discarding partial pages when discovery fails (Hearth findings L01, L02, 2026-10-20).
- `transport/src/detach.rs`, `transport/src/executor.rs`: an aborted or crashed detached task lands as unknown effects with unconfirmed cleanup (was an ordinary error), and a landed result that requires reconciliation stops the loop before the model sees it, after journaling and without acknowledging delivery, as the foreground gate does (Hearth finding L03, 2026-10-20).
- `transport/src/attempt.rs`, `transport/src/executor.rs`, `provider-http/src/{generic,openai,anthropic}.rs`: `ChatMessage::cache_blocks`, byte offsets where a caching provider may cut a message into text blocks, the block ending at the last offset carrying a breakpoint (`content_blocks`). With `prompt_cache` on, the last message that has offsets is sent as text blocks with that one extra breakpoint (system, that block and the tail: three of a provider's four). Hearth's thread memory cuts its view every four lines, so the next turn reads the unchanged blocks from the cache (Hearth OptChat finding M1, 2026-10-20). Empty offsets encode exactly as before.
- `transport/src/{attempt,executor,replay,lib}.rs`, `provider-http/src/{generic,openai}.rs`: `ChatResponse::output_stop` (`OutputStop::Interrupted(reason)` or `Filtered`), carried through replays. The OpenAI-compatible codec maps `finish_reason` `insufficient_system_resource` and `aborted` (as DeepSeek documents them) to an interrupted reply and `content_filter` to a filtered one, buffered and streamed. The executor fails the turn on an interrupted reply, using nothing it returned; it marks a filtered answer (`FILTERED_RESPONSE_MARKER`) and never admits a filtered reply's tool calls (`filtered_call`), as it already does for the token limit. Before this, all three passed as complete replies (Hearth finding from the DeepInfer review, 2026-10-20).
- `provider-http/src/generic.rs`: an empty completed reply that the content filter withheld, or that hit the output-token limit before any content, is refused as permanent (`ProviderRejected { permanent: true }`), since asking again would pay for the same result; an empty reply with no stop reason, or one the provider interrupted, stays retryable (`empty_reply_is_final`). Hearth's turn loop now retries what the transport's retry policy allows (Hearth real-model journey, 2026-10-20).
- `provider-http/src/{lib,fuzzing,generic,openai,anthropic,responses}.rs`, `Cargo.toml`: a hidden `fuzzing` module and per-codec `fuzz_codec` constructors, compiled only under `--cfg fuzzing` (cargo-fuzz; declared in `unexpected_cfgs`), for the fuzz targets in the repository's `fuzz/`; `SseDecoder` and its frame are `pub(crate)`; SSE chunking properties (proptest) in `generic.rs` tests (Hearth properties-and-fuzz, 2026-10-20).

## Code Mode protocol adoption (2026-11-04)

The earlier decision to omit Code Mode is reversed for its sans-I/O protocol core only.
The source is adapted from Company OS `crates/hsm-agent-tools/src/code_mode.rs`
and retains its nanocodex provenance. The `code-mode` feature is opt-in and
included in `full`; no JavaScript host, sandbox, tool execution, journal, gateway,
egress or budget integration is provided by this change. Nested call admission
returns a distinct action for allow versus prompt/deny, and the v3 result wire
adds policy, projection and reconciliation evidence beyond Company OS v2. The
future executor must journal each call, enforce approvals and drafts-only policy,
route allowed effects through Hearth's applicable gateway and egress/budget
controls, enforce an aggregate output cap, and stop on unresolved effects.
