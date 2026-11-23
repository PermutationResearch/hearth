# Hearth research MCP bridge review (2026-11-07)

## Status of this review

An external review of the working tree on the evening of 2026-11-07, filed at the owner's request. It covers branch `feat/research-mcp-client` (`~/hearth-wt/research-mcp`, committed as `6acce45b` plus uncommitted work) and its market-desk half (`web/market-desk/research/` in hyper-stigmergic-morphogenesisII). The reviewer read code and docs and did not run tests.

The tree moved after the review. Each finding below has a response, checked against the code later that night. The review text follows unchanged.

**Prototype:** the bridge runs in the local and Lima development context. **Production-verified:** none.

## Responses

| # | Finding | State after the review | Evidence |
|---|---|---|---|
| 1 | The transport accepts SSE, then refuses it | **Fixed (uncommitted).** `crates/hearth-mcp-http` now parses a bounded SSE reply. It returns the event whose id matches the request, skips notifications and comments, refuses server-initiated requests, and stays within the byte cap and call deadline. Stream resumption is still not supported. | `cargo test -p hearth-mcp-http`: 18/18 (2026-11-07), including tests for an oversized stream, a stream ending without the response, a server-initiated request, and an event split across chunks. No mutation run on the parser yet, and no test sends an event with a different response id. |
| 2 | One comparison at a time | **Fixed (owner decision, 2026-11-08).** Two comparisons run at once. A third waits in a bounded queue (two places, up to 30 s) and reports `queued_ms`. Only a call beyond the queue, or one that timed out in it, is refused, and neither started a batch, so a retry no longer duplicates a run. A caller that disconnects while queued never runs. | `web/market-desk/tests/research-hearth-mcp.test.mjs`: queue, full queue, queue timeout, disconnect while queued, bounds; 16/16, with 4 of 4 mutants caught. |
| 3 | The receipt proves less than it looks | **Agreed; scoped in the docs.** Hearth keeps the receipt, the server keeps the evidence, and verification replays the server's retained data. The guarantee is that the server stands behind the run, not independent proof. | `docs/operations/research-mcp.md`, "Research surfaces" and "Limits". |
| 4 | No approval is an exception to "the model can't self-authorize" | **Fixed: the exception is removed.** A later security review found the carve-out also let model-written text (`question`, `polymarket_query`) leave the control plane unapproved. `compare_venue_prices` is now `Class::Outside`: every call waits for a person, in every mode, and is never replayed after a restart. `verify_research_run` sends only a server-issued run id and still runs unasked. | `crates/hearth-control/src/research.rs`; `tests/research_tools.rs` asserts that nothing is sent before approval; `docs/operations/research-mcp.md`, "Tools". |
| 5 | OptChat kind gap | **Narrower than stated.** The fixture lists six kinds and Hearth maps three. An unknown kind is not silently dropped: the control plane fails with "unknown memory kind" (`crates/hearth-control/src/memory.rs:319`). What remains is that the fixture's scope is wider than Hearth's enum. | Code reading; not changed. |
| 6 | Two research chats, one store | **Decided by the owner (2026-11-08).** The market-desk research chat is the main research surface, and the registry of research servers lives at the desk. Hearth is a client over this bridge: it journals receipts and holds each comparison for approval. Replies now carry the reproduced cards, and a console panel (`web/console/src/components/ResearchEvidence.tsx`) draws them in threads. | `docs/operations/research-mcp.md`, "Research surfaces". Console tests for the panel were not run when this was filed. |
| 7 | Timeout stack invites orphaned runs | **Fixed; the cause was different.** The reproduction check takes milliseconds, and the batch is capped at 12 s per source against a 45 s call deadline. The real gap was that a caller who disconnected still left a saved run. The research server now aborts the batch when the request closes; that run is recorded as failed ("Stopped before saving") with no receipt. | `web/market-desk/tests/research-hearth-mcp.test.mjs` ("a caller that disconnects before the reply leaves no saved run behind"); fails with either half of the fix removed. |
| 8 | `hearth-control serve` does not construct gateway or native providers | **Not checked here.** | — |

## Review text

Found it and read it end to end. It's the Hearth worktree at `~/hearth-wt/research-mcp` — the console chat plus the new MCP research bridge — with the other half in `hyper-stigmergic-morphogenesisII/web/market-desk`. (Not the Thelma Finance Research view in alloiq-replica — different project, ruled out.) Scope note: I reviewed the working tree as of tonight; I read code and docs on both sides but did not run the test suites.

### Verdict

It makes sense. The architecture is coherent and the docs match the code to an unusual degree — I verified the operator doc's claims line by line against both implementations and they hold. The issues below are real but they're seams and tradeoffs, not rot. The biggest gap is naming vs. scope: "Research chat" currently means one BTC comparison tool.

### What it actually is

* Console chat (C2) — a T3 Code-modeled thread workspace: sidebar of threads by machine, folded tool "work" rows, approvals replacing the composer, `html_render` demoted to static snapshots after a review found WebRTC escaping the CSP sandbox.
* OptChat memory — append-only log + binary summary tree (512-byte nodes, 128 KB byte-budgeted view), view persisted and frozen per run for prompt-cache stability, `zoom` reopens originals so nothing is ever compacted away. Same contract as Company OS, pinned by a shared conformance fixture across three implementations.
* The new piece (built tonight) — `hearth-mcp-http`: a hardened Streamable HTTP transport around the sans-IO `mcp_protocol` core. Session-per-call, bearer auth, no redirects, JSON replies only, 2 MiB cap, token never logged.
* The research loop — a thread calls `compare_venue_prices`; the control plane injects `caller_thread` (the model can't set it); the market-desk server fetches Backpack + Hyperliquid BTC perps and Polymarket, pins evidence snapshots, does decimal arithmetic, saves the run to SQLite, and returns figures + citations + a SHA-256 commit receipt. The control plane refuses any reply whose receipt doesn't agree with the figures; the thread's hash-chained journal keeps the receipt. `verify_research_run` reopens and recomputes a run from its pinned snapshots.

### What checks out

* Trust is verified, not assumed, at every hop. The server only claims `saved` after reopening the run and matching the receipt itself; the control plane re-checks receipt id, run id, output hash, and envelope agreement, and refuses an unsaved run carrying a receipt. The refusal matrix has unit tests.
* Token hygiene on both ends — 0600 enforced at startup by both processes, constant-time bearer compare, Origin-header refusal, loopback by default, bearer redacted in `Debug`, URLs kept out of error messages.
* Honesty in the docs — the op doc states its own limits (receipt ≠ evidence, one comparison today, duplicate runs possible after a restart) instead of hiding them. The positioning doc's word-level honesty rules match what the code actually guarantees.

### Where it doesn't fully make sense

1. The transport offers SSE, then refuses it. It sends `Accept: application/json, text/event-stream` but rejects any non-JSON reply. Your own server answers JSON, so the built path works — but a third-party MCP server that prefers SSE when offered will fail every call. Either drop `text/event-stream` from the Accept header or parse SSE. Right now it's the worst combination.
2. One-at-a-time research vs. a multi-person product. The server runs a single comparison at a time; a second thread gets an immediate error, and the model's natural move is to retry — which is exactly the duplicate-run path the doc acknowledges. Fine for one user. Hearth's whole pitch is teams sharing machines; this serializes badly there.
3. The receipt proves less than it looks like. Hearth holds the receipt, the server holds the evidence, and verification asks the server to check itself. If the server's store changes, figures and "reproduction" move together. The guarantee is "the server stands behind this run," not independent proof. Your positioning doc is careful about this — keep the research claims inside that same wording.
4. No-approval is a carve-out from your own headline invariant. "The model can't self-authorize" — yet `compare_venue_prices` writes a durable record on another machine with no approval. It's justified (public data, the server's own store, replay-safe) and the server annotation honestly says `readOnlyHint: false`. Just keep the justification attached wherever the invariant is claimed, because this is the exception.
5. OptChat kind gap. The shared contract lists six message kinds (`user, talk, tool, echo, note, world`); Hearth's enum implements three and `from_tag` returns `None` for the rest. Fine until a journal ever contains a `world` or `note` entry — then there's no kind to restore it as. Worth scoping the fixture or making the refusal loud.
6. Two research chats, one store. The market desk has its own chat workspace (being edited tonight, ~244 KB of JS) and Hearth threads reopen the same runs — but the desk's cards can't render in Hearth, and Hearth's approvals/journal don't exist in the desk. That split reads as accident, not decision. Pick which surface is canonical for research and say so in the doc.
7. Timeout stack invites orphaned runs. 3-venue batch + an immediate reopen/recompute check on every compare, under a 30–60 s client deadline depending on which config you read. A slow batch commits server-side after the client has given up: saved run, thread holds an error. Documented, but the built-in reproduction check on every call makes it more likely, not less.
8. Status reality check. Per the README, `hearth-control serve` still doesn't construct gateway/native providers — this is a prototype that runs in the dev/Lima context, not a shipped path. The review above is of a design and its local evidence, which your own docs are upfront about.

### How it compares

* vs. ChatGPT Deep Research / Perplexity — the inverse design: they do open-ended research with citations and no reproducibility; yours is one deterministic, recomputable, receipt-pinned comparison. Yours is a lab instrument, theirs is a research assistant. Both are legitimate; only one of them is "research" as users mean the word today.
* vs. standard MCP clients (official SDKs, rmcp) — you hand-rolled a sans-IO core plus a minimal transport: more audit surface owned, much less spec surface supported (no SSE, no resumability, exact protocol-version pin). Rational for one pinned server pair; it is not yet a general MCP client and shouldn't be described as one.
* vs. typical agent memory (Claude/ChatGPT compaction) — OptChat is strictly stronger: exact byte budgets instead of token estimates, originals always recoverable via `zoom`, frozen views for cache stability. This is the best-engineered part of the system.
* vs. T3 Code — a faithful study with one deliberate divergence: live agent-rendered pages became static snapshots after a real security finding. You traded interactivity for a sandbox that actually holds. Defensible, and the reasoning is documented.

Bottom line: build on it. Fix the Accept/SSE contradiction first (it's small and it's a landmine), decide the one-comparison-at-a-time and two-surfaces questions before team use, and keep the word "research" scoped to what exists — one excellent, verifiable comparison — until there's a second tool.
