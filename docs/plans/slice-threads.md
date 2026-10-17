# Threads: the built-in agent — plan

Status: **approved 2026-10-17 (T-D1 to T-D5 as written); pieces 0–2 done.**

Piece 2 evidence (2026-10-17):
- Migration 0006:
  - `threads`;
  - `thread_events`: the journal, append-only, with seq dense from 1 enforced by a trigger;
  - `thread_memory_log` and `thread_memory_nodes`: append-only;
  - `thread_memory_view`: the stored view;
  - `model_calls`: the ledger, written before each call and finished once, both enforced by a trigger.
  - Threads keep their machine's id without a foreign key, so their history outlives the machine.
- `models.rs`: `[[models]]` in the control plane's config (`anthropic`, `openai-compatible`, `openai-responses`), keys read from files, prices per million tokens. Usage is normalized: Anthropic reports cached input apart, OpenAI includes it. The cost is in micro-dollars, and a budget counts every input token, cached or not, plus output.
- `memory.rs`: the OptChat store. It loads with `Tree::restore` (never re-folds), loads message text only for leaves still to summarize, and stores nodes insert-only.
- `threads.rs`, chat only:
  - a message claims the thread (refused while a run is going or the budget is spent) and starts a run;
  - the run waits until every view line has a summary and no batch is half done, so the view is complete and in budget. Compressor calls are in the ledger and count against the budget; 10 failures leave the fixed cut;
  - it sends `[system + view doc][view + message]` and streams the text to subscribers;
  - the answer, the ledger row, the tokens, the memory entries, `turn.completed` and the lease release commit in one transaction, so a crash never answers twice;
  - cancel, the budget stop (raised again with `PATCH`), and failures all record the person's message in memory.
  - A run holds a lease renewed every third of its length. Recovery takes over only expired leases, marks the dead attempt's ledger row `abandoned`, and runs the message again; `main.rs` checks every half lease.
- HTTP:
  - `GET`/`POST /api/v1/teams/{team}/machines/{machine}/threads`;
  - `GET`/`PATCH /api/v1/threads/{id}`;
  - `POST …/messages` and `…/cancel`;
  - `GET …/events`: SSE that replays from `after` or `Last-Event-ID`, then goes live; stored events carry their seq as the SSE id, `delta` events stream text, and `resync` tells a client that fell behind to reconnect;
  - `GET …/model-calls`.
  - New policy actions: `thread.view` needs viewer; `thread.create`, `thread.message` and `thread.cancel` need editor. All are in the authorization table test and audited.
- 9 thread tests (scripted models), all passing:
  - streaming plus a dense journal, with a priced ledger row (1,500 micro-dollars, checked by hand);
  - memory carrying between turns, with a long message summarized by the compressor model;
  - a failing compressor leaving the fixed cut after 10 tries;
  - cancel by a person, recorded as theirs;
  - budget stop and raise;
  - recovery after a crash: resumed once, the same request bytes sent again, `abandoned` then `ok` in the ledger;
  - viewers versus editors;
  - no model configured;
  - append-only and dense guards in SQL.
- 10 of 10 red proofs: cancel, budget stop, lease expiry before takeover, abandoning dead attempts, waiting for summaries, ten tries before the cut, streamed text reaching clients, steering needing editor, the dense journal, the finish-once ledger. Workspace: 488 passed, 0 failed; fmt and clippy clean.
- **Live, in the VM:** `dev-stack.sh` with a real host and `hearth-testmodel` running as a process.
  - A thread over curl streamed 4 text pieces and journaled `thread.created … turn.completed`.
  - `kill -9` of `hearth-control` in the middle of a slow turn, then a restart: the control log says "resumed 1 thread run(s)", the journal shows `turn.resumed`, then the answer and `turn.completed`.
  - The ledger shows `ok`, `abandoned`, `ok`; the thread ended idle at 144 tokens.
- Found while testing: the lifted client requires idempotency keys of the form `session:turn`; Hearth now uses `thread-<id>:<call>`.
- **Not done here:** summaries are built when the next turn starts, not in the background after a turn, so a long message delays the next answer. No retries on 429 or 5xx: a failed turn is recorded, and the person sends again. Tools, approvals and AHP come in pieces 3 and 4.

Piece 1 evidence (2026-10-17):
- `crates/hearth-optchat`: the Company OS Rust core (`main` `5da7e66ce`), pure, no dependencies. Before changing it, the unchanged copy passed its own 14 tests here, both fixture replays included.
- The four changes:
  - **persisted view:** `Tree::state()` / `Tree::restore()`. `restore` checks that the stored lines tile the log and that every merged line has its node;
  - **waiting for summaries:** an unbuilt line counts as the reference's placeholder, and `render()` refuses while one is in the view. After `FALLBACK_AFTER_FAILURES` (10) compressor failures, `give_up()` resolves the node with its deterministic cut. Nothing is dropped from a rendered view;
  - **our own prompts** in `src/prompts.rs`, written for a coding agent on a machine. The scale line is exactly 512 bytes, as before;
  - **a `tool` kind.**
- Also: retention and moderation hiding were removed, and timestamps are unix seconds instead of `chrono`.
- The gate: the reference fixture is copied unchanged (a test checks its SHA-256 against Company OS's), and both replays pass: 5 ranking cases and the 95-step scenario. Every step that can render renders exactly the counted bytes.
- 19 tests. Two numbers from them:
  - **re-folding from message 0:** in 7 of 40 threads where summaries arrived late, re-folding gave a different view than the live one. Restoring gave the identical view, and the thread carried on identically;
  - **a 600-message thread** under the default 128,000-byte budget: 3 batch reductions, and 596 steps that only appended, each view starting byte for byte with the previous one; all 600 turns had to wait for their new line's summary.
- 9 of 9 red proofs: restore re-folding, render showing unbuilt lines (it fails both the prefix test and the unit test), a batch starting before every line is built, the tool kind, the two restore checks, the tie rule, and an edited fixture.
- The tie rule needed a new test. The reference fixture pins only a near-tie, so flipping "strictly greater" to "greater or equal" passed it; a new exact-tie case (7 messages, two pairs both due 2) now fails that mutation.
- Workspace: 479 passed, 0 failed; fmt and clippy clean.
- Not done here: the Postgres store, the compressor calls and the wait deadline belong to piece 2. The prompts' summary quality is unmeasured (see Risks).

Piece 0 evidence (2026-10-17):
- The agent chain is in `crates/agent/` (core, tools, tools-macros, transport, provider-http, context, and runtime, which the transport tests need), taken with `git archive` from Company OS `main` `5da7e66ce`. Names changed to `hearth-agent-*`; reqwest moved to the workspace's rustls 0.13 (the lockfile has one reqwest and no OpenSSL or aws-lc); code mode, the web-search wire and the browser/WASI transports were left out. Provenance, the nanocodex headers and both licences are recorded in `crates/agent/PROVENANCE.md`.
- Three changes to lifted code for the VM's newer clippy, behaviour unchanged: a `?` in `context/src/deferred.rs`, a match guard in `runtime/src/diagnostics.rs`, an explicit allow on an eight-argument constructor in `runtime/src/resume.rs`; plus a struct literal and a type alias in two lifted tests.
- `crates/hearth-testmodel`: a scripted model server (OpenAI chat completions and Anthropic Messages, streaming and not), replies from a script, every request recorded; a request past the script or without its expected text gets an HTTP 400 naming the problem. A `hearth-testmodel` binary serves a JSON script for smoke tests and can append requests to a JSONL file.
- Tests: the lifted crates' own 354 pass (1 ignored upstream); 5 wire tests drive the lifted Anthropic and OpenAI-compatible clients against the server (text, two tool calls with split arguments, usage including cache reads and writes, errors, truncation); 2 run the whole agent loop over HTTP with a real tool and an in-memory tool journal, on both wire formats. The workspace: 460 passed, 0 failed; fmt and clippy clean.
- 5 of 5 red proofs: a request past the script, the expected-text check, refused requests recorded without a reply, cache reads on each wire.
- Found: the lifted loop refuses to run tools without a durable `ToolExecutionJournal`. That is the seam T-D4 implements on Postgres in piece 3; the tests supply an in-memory one. This refines DESIGN.md D5 (the agent), D6 (journal) and D7 (recursion) for the first agent slice. It builds on slice 2 (control plane, commit `1683653`) and the console (`51b2a26`).

## Goal

A person starts a thread on one of their machines from the CLI or the browser and gives it a task. The built-in agent works on it inside the machine: it runs commands, reads and edits files, and can hand parts to subagents in their own git worktrees. The thread lives in the control plane, so it keeps going after the person closes their laptop. While the thread waits (on the model, on an approval, on the person) the machine may stop; the next tool call wakes it. Anyone with access can attach from another device and see the whole history. No provider key ever reaches a machine, and every model call is metered.

**Done means:** `scripts/smoke-threads.sh` passes in the dev VM against Dex, Postgres, `hearth-control` and a real Firecracker host, with a scripted model server (so every run is the same) and, separately, one live run against a real provider or a self-hosted model:
- alice starts a thread on a **stopped** machine; it wakes the machine, runs `bash`, and edits a file in a repo;
- in `ask` mode a tool call pauses; bob, attached from a browser, sees the pending call and approves it, and it runs; a denied call is reported to the model and does not run;
- alice's client disconnects; the thread waits for approval; the machine idle-stops; after approval the next tool call wakes it;
- `hearth-control` is killed in the middle of a tool call and restarted: the call is marked **uncertain**, is not run again, and the model is told so; the thread continues;
- a client reconnects with its last sequence number and receives exactly the events it missed; its rebuilt history equals the stored journal;
- a subagent works in its own worktree and commits on its own branch; the parent reads its result; the depth and concurrency limits refuse a third level and a fifth child;
- a scripted 400-message thread keeps OptChat's view under 128,000 bytes, and between batch reductions every request starts with the byte-identical prefix of the one before;
- every model call has a ledger row; a thread over its token budget stops with a clear message;
- `grep` over the machine's disk finds no provider key;
- every step leaves an audit row.

## Scope

In:
- the thread journal, scheduler and recovery in `hearth-control`;
- the built-in agent on the lifted Company OS agent chain;
- OptChat memory for threads (the Rust core, changed as below);
- tools that run inside the machine: `bash`, `read_file`, `write_file`, `edit_file`, plus OptChat's `zoom` and `date`;
- approvals (the pause-and-continue pattern) and the per-thread mode;
- subagents as child threads, optionally in git worktrees;
- a model client in the control plane with a ledger and per-thread budgets;
- an AHP host subset for clients; `hearth thread …` in the CLI; a Threads page in the console.

Out (later):
- Claude Code and Codex inside machines, the keyless gateway and the vsock token helper (the next slice, see T-D1);
- team and user budgets beyond a per-thread cap (with the gateway);
- agent profiles as Lisp-kernel data and approved self-updates (Bots/Orbs slice; this slice only records a profile digest per thread);
- children on cloned machines, fork-from-step, fan-out with a winner (Orbs slice);
- repos from forges, credential helpers (Repos slice). In this slice the agent works in whatever is already on the machine.

## Decisions

**T-D1 (needs your OK). Threads come before the keyless gateway.** Today's roadmap has keyless models (slice 3) before threads (slice 4). Swap them.
- The built-in agent calls models **from the control plane**, so it needs no gateway, no vsock helper and no key on the machine. A small model client with a ledger is enough.
- The gateway is then built for the in-machine CLIs (Claude Code, Codex) on the same ledger table, in the next slice.
- This puts the differentiating piece first. *Alternative:* keep the order; threads wait for the gateway, which is mostly plumbing for tools we did not write.

**T-D2 (needs your OK). Tools run over SSH with a control-plane certificate, not through a new exec daemon.**
- For each tool call the control plane mints itself a five-minute certificate for the machine's principal (`m-<id>`), with key id `thread:<id>:call:<n>`, and runs the command over SSH through the same path people use: wake if stopped, pinned host key, audit row.
- `bash` runs as `setsid sh -c '<command>'` in the thread's working directory, with a timeout. The first output line carries the process group id, so a cancel or timeout kills the whole group with a second call. Output is capped (head and tail, 30,000 characters) the way OptChat caps messages.
- File tools are small commands over the same channel: `read_file` streams the file, `write_file` writes from stdin to a temporary file and renames it, `edit_file` replaces one exact match and refuses zero or several.
- Why: it reuses code that is already tested and red-proven (CA, minting, wake, host-key pinning, audit) and needs nothing new in the guest image.
- *Alternative:* the Company OS exec daemon. The survey found it does not fit as it is: plain TCP rather than vsock, no streaming, no cancel call (timeout only), one exec at a time, programs only as uploaded digest-pinned artifacts, and grants that carry Company OS fields and pull in tree-sitter. A vsock daemon can come later if SSH latency or PTY needs demand it.

**T-D3 (needs your OK). OptChat: port the Rust core, changed in four ways, and gate it on the reference fixture.**
- Start from `src/company_os/chat_memory.rs` (pure, about 900 lines of core; imports only `std` and `chrono`). Leave `chat_memory_store.rs` (tenancy, row-level security, Company OS tables).
- **Persist the view.** Store the view's parts and its batch target with the thread, the way the JavaScript reference does, instead of re-folding from message 0 on every load. Otherwise the prompt prefix is stable only while no new summary lands between turns.
- **Wait for summaries.** A turn waits until every line in its view is built (with a deadline). Rendering an unbuilt line as a cut of its message, as the Rust port does now, changes that line's bytes when the summary arrives and breaks the cache. After repeated compressor failures the line becomes the deterministic fallback cut, which never changes again.
- **Our own prompts.** `prompts.mjs` is adapted from Victor Taelin's OptChat gist, which has no recorded licence; Hearth is OSS. Write new compressor prompts. The fixture checks ranking, batching, byte counts and views, not prompt text, so this does not affect the gate.
- **A `tool` kind.** The Rust core knows only `user` and `talk`. Add `tool` (the call and its capped result), which the contract already lists.
- **Gate:** copy `docs/company-os/optchat.v1.conformance.json` and its two replays (`ranking_matches_the_reference_fixture`, `the_view_replays_the_reference_scenario`). The port is not done until both pass unchanged.
- **Request shape:** `[system] [view + the new user message] [this run's steps]`, where a run is one task message and the model calls and tool calls that answer it. The run's messages enter the log when the run ends. The ledger's cache-read tokens then measure whether the cache really hits, which Company OS never measured.

**T-D4 (needs your OK). Approvals pause the thread; nothing runs until a person decides.** This is the pi-durable pattern.
- Each thread has a mode: **`ask`** (every tool call that changes something waits for approval; `read_file`, `zoom` and `date` never do) or **`auto`** (calls run and are recorded). Default `ask`. Only a person with `editor` on the machine changes the mode; the agent cannot.
- A paused call is stored as `pending_approval`; the scheduler ends the model loop there and the thread waits, holding no machine and no process. When a person approves (console button, `hearth thread approve`, or AHP `chat/toolCallConfirmed`), the stored call runs exactly once and the loop continues. A denial is returned to the model as the tool result.
- Approvers need `editor` on the machine. The first decision wins; later ones are refused.
- A call that was **running** when the control plane stopped becomes **uncertain**: it is never re-run, and the model is told the result is unknown and should check the machine's state. (The lifted chain's `ToolExecutionJournal` has exactly this `admit → Execute | Replay | ReconciliationRequired` seam; Hearth implements it on Postgres.)
- A thread acts **as the person who started it**. Every tool call re-checks that they still have `editor` on the machine; if not, the thread pauses with that reason.

**T-D5 (needs your OK). Clients speak a small AHP host subset that Hearth implements itself.**
- The recorded Rust crates (`ahp`, `ahp-types`, `ahp-ws` 1.0.0) are client-side: wire types and reducers, no server, sequencing or subscriptions. The host side is ours: `initialize`, `listSessions`, `createSession`, `subscribe` (snapshot), `dispatchAction` (send a message, cancel, confirm or deny a tool call), and notifications carrying `serverSeq`. A reconnect replays from the client's last sequence number, straight from the journal.
- Use `ahp-types` for the wire types if its licence and state check out at step 4; otherwise our own serde types. Everything AHP lives in one module, because the spec is two weeks old with many open issues.
- Same authentication as the rest of the API: the CLI's bearer token, or the browser cookie with the Origin check on the WebSocket upgrade.
- *Alternative:* our own JSON-over-WebSocket protocol now, AHP later. Cheaper today, but Claude Code and Codex will come through an AHP host anyway.

**T-D6. Lift the agent chain as copies with provenance, and prune.**
- Copy `hsm-agent-core`, `-tools`, `-transport`, `-provider-http` and `-context` (about 21,000 lines; none depends on the Company OS crate, Postgres or tenancy) into `crates/agent/` as `hearth-agent-*`.
- Several files derive from nanocodex (`MIT OR Apache-2.0`); keep their provenance headers and add its licence files.
- Drop what the slice does not use: `code_mode`, the web-search wire, the wasm and WASI transports. Leave `hsm-agent-cli` (its ACP server is agent-side, and it carries Company OS scopes) and `company-os-run-capability` (Company OS claims, tree-sitter).
- `hsm-agent-runtime` (session kernel with `rewind`/`fork_at`) waits for the Orbs slice.

**T-D7. Subagents are child threads on the same machine, optionally in a git worktree.**
- Tools for the agent: `spawn_agent(task, worktree)`, `agent_result(id)`, `steer_agent(id, message)`, `stop_agent(id)`, `list_agents()` (from companyos-durable's design).
- A child is a full thread with its own journal and memory, `parent_thread_id` and `depth`. Limits: four children running at once per parent, depth two, and children's tokens count against the parent's budget. Children inherit the parent's mode; their approvals show in both threads.
- **Worktree** (logic of `subagent-worktrees.mjs`): path `/root/.hearth/worktrees/<sha256(child id)[:24]>`, branch `hearth/agent-<key>`, created with `git worktree add -b … HEAD`; idempotent; refuses a path inside the checkout; checks the branch belongs to this child. The child's working directory is the worktree.

**T-D8. Models are configured in the control plane; the ledger starts now.**
- `[[models]]` in `hearth-control.toml`: name, kind (`anthropic`, `openai-responses`, `openai-compatible`), base URL, key file (mode 0600, like the OIDC client secret), price table. A self-hosted model (vLLM, llama.cpp, Ollama) is `openai-compatible` with no key.
- `model_calls` gets one row per call: thread, person, machine, model, input, output, cache-read and cache-write tokens as the provider reports them, cost, latency, outcome. Budgets in this slice are a per-thread token cap only.
- API keys or self-hosted models only. No subscription logins (DESIGN D8 policy line).

**T-D9. Waking and idling.**
- Before every tool call the scheduler calls the same `ensure_running` the tunnel uses.
- A thread keeps its machine awake only while a tool call is running. Waiting on the model, an approval or a person does not count, so the idle sweep may stop the machine.

**T-D10. One runner per thread, recovery on start.**
- A thread is executed under a row lease, so a restarted (or, later, a second) control plane never runs it twice.
- On start: a model call in flight is issued again (both attempts are in the ledger); a tool call in flight becomes uncertain (T-D4); a thread waiting on approval or a person simply keeps waiting.

## Data model (Postgres, migration 0006)

- `threads`: id, team, machine, started_by, parent_thread_id, depth, title, model, mode (`ask`/`auto`), state (`idle`, `running`, `waiting_approval`, `waiting_budget`, `paused_access`, `failed`, `stopped`), working directory, worktree branch, token budget, profile digest, lease owner and expiry, created and updated times.
- `thread_events`: (thread, seq) dense from 1, at, actor (person, agent, system), kind, payload. Append-only (trigger). This is the journal and the source of AHP's `serverSeq`.
- `thread_tool_calls`: (thread, call id), tool, arguments, state (`proposed` → `pending_approval` → `approved`/`denied` → `running` → `done`/`failed`/`uncertain`), decided by and when, result, started and finished times. Transitions enforced by a trigger.
- `thread_memory_log`, `thread_memory_nodes` (insert-only), `thread_memory_view` (parts, batch target): OptChat per thread.
- `model_calls`: the ledger (T-D8).
- New audit actions: `thread.create`, `thread.message`, `thread.mode`, `thread.cancel`, `tool.approve`, `tool.deny`, `tool.exec` (with a digest of the command, not its output).

## Authorization (added to `authorize()` with table tests)

| Action | Needs |
|---|---|
| `thread.view`, attach | `viewer` on the machine |
| `thread.create`, `thread.message`, `thread.cancel`, `tool.approve`, `tool.deny` | `editor` on the machine |
| `thread.mode` | `editor`; never the agent |
| tool execution | the thread's starter still `editor` (checked per call) |

## Pieces of work

One at a time; each ends with its tests passing and every new guard proven red.

0. **Lift and harness.** Copy the agent crates (T-D6), prune, compile in the VM. Add a scripted model server for tests: OpenAI-compatible and Anthropic streaming, replies chosen by a script, records every request.
1. **`hearth-optchat`.** Port the core with the four changes (T-D3). Tests: the two fixture replays; prefix stability over a scripted 400-message run; a summary that fails ten times becomes the fallback cut and never changes; the view persists across a reload with identical bytes.
2. **Thread journal, model client, ledger.** Chat-only threads (no tools) over HTTP: create, message, stream the answer, cancel, budget stop, restart recovery for an in-flight model call.
3. **Tools in the machine and approvals.** SSH tool runner (T-D2), `ensure_running`, timeouts and process-group kill, the four tools, modes and the pause-and-continue flow (T-D4), uncertain calls after a restart, per-call access check, idle interplay (T-D9).
4. **AHP host subset and CLI.** T-D5; `hearth thread new <team>/<machine> "<task>"`, `attach`, `approve`, `deny`, `mode`, `cancel`, `list`. Test: reconnect from every sequence number in a recorded thread gives the same history.
5. **Subagents and worktrees.** T-D7, with the limits.
6. **Console Threads page and the smoke.** Thread list per machine and team, live view with streaming, pending approvals with approve and deny, mode switch. `scripts/smoke-threads.sh` for the "done means" list, plus the console's Playwright flow extended to approve a call from the browser.

Then one **live run** against a real provider or a self-hosted model, recording turns, tool calls, cost and the cache-read share. It is reported, not gated (real models are not deterministic).

## Risks

| Risk | Response |
|---|---|
| The lifted chain is large (about 21,000 lines) for what the slice uses | Prune at step 0; keep only what a test exercises; record what was dropped |
| AHP is young (spec two weeks old, many open issues) | Small host subset in one module; pin the version; own types if `ahp-types` does not hold up |
| Prompt injection through tool output (a README telling the agent to exfiltrate) | `ask` is the default; machines hold no provider keys or forge credentials; the agent cannot change its own mode |
| Our own compressor prompts summarise worse than the gist's | The live run reports `zoom` use and summary sizes; a summary-quality eval is a follow-up, not part of this gate |
| Cache hits never measured anywhere before | Ledger records cache-read tokens; the scripted test proves byte-stable prefixes; the live run reports the real share |
| SSH per tool call adds latency | Measure in the smoke; reuse one connection per thread (ControlMaster) if it matters; vsock daemon is the fallback |
| Model cost while testing | Every automated test uses the scripted server; only the one live run spends money, on your key or a local model |

## Needs from you

1. OK or changes on T-D1 (threads before the gateway), T-D2 (tools over SSH), T-D3 (OptChat changes), T-D4 (approvals, default `ask`) and T-D5 (our own AHP host subset).
2. For the live run: an API key you want used, or a self-hosted model to point at. (The Ollama model store is on the LaCie drive, so it needs to be mounted.)
