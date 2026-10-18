# Agent sessions: what people's own Claude Code and Codex do inside machines — plan

Status: **AS-D1 to AS-D4 approved as written, 2026-10-17 ("Approve AS-D1 to AS-D4 in the Hearth agent-sessions plan as written."). Build order decided the same day: together with slice 3, now carried by [slice-3-keyless-models.md](slice-3-keyless-models.md) K-D8, which identifies machines by their vsock socket rather than their /30 link if K-D2 is approved ("Build the agent-sessions plan together with slice 3, so the gateway ledger records session ids from the start."). Not built.** Written at your request ("write a Hearth plan for capturing users' own Claude Code/Codex sessions inside machines, comparing Claude Code's built-in OpenTelemetry export against agent-trace hooks").

It builds on slice 3 in [DESIGN.md](../DESIGN.md) (keyless models, the gateway, Claude Code and Codex pre-installed with managed settings), which is not built yet. It also fills the "AI usage" row of the console table there, whose harness scorecard covers "the built-in agent, Claude Code and Codex".

## Goal

A person signs in to a machine and runs their own `claude` or `codex` in a terminal. The team can see what that session did, next to the threads of Hearth's own agent, without steering it.

Done means:
1. **The session appears.** On a real Firecracker machine, run `claude -p …` and `codex exec …`. Within about 10 seconds of each event, the machine's page lists the session:
   - who ran it, the CLI and its version, start and end;
   - prompts (as lengths, or as text if the team allows it, AS-D2);
   - each tool call with its name, duration, success and decision (allowed or denied, by configuration or by the person);
   - errors, compactions and subagents;
   - commits, pull requests and lines changed (Claude Code's metrics).
2. **Tokens and cost are exact.** They come from the gateway's ledger, as reported by the provider. The CLI's own `cost_usd` and `codex.turn_cost` are shown only as a cross-check.
3. **Usage can't be hidden from inside.** Removing the telemetry configuration inside the machine does not hide model usage. The gateway still records every request under the session's id, and the session is marked "telemetry missing".
4. **No telemetry goes to the vendors through the configuration Hearth writes** (see AS-D6 for what Hearth controls and what it does not).
5. **Tests and proofs:**
   - every rule below has a test, and every new guard a red proof;
   - a smoke test does all of this on a real machine, with both CLIs pointed at the scripted model server, so it spends nothing.

## The comparison

Five ways to see a CLI session, from what each tool's own documentation and source say. Codex's attributes come from its source (the docs page is a stub); confirm them live in piece 0.

| | **A. Gateway** (slice 3) | **B. Built-in OTel** (both CLIs) | **C. agent-trace hooks** | **D. Hearth's own managed hooks** | **E. Transcript import** |
|---|---|---|---|---|---|
| **Prompts** | Full text, in every request body | Length by default; text with `OTEL_LOG_USER_PROMPTS=1` (Claude Code) or `log_user_prompt = true` (Codex) | Full text, uncapped | Full text (`UserPromptSubmit`) | Full text |
| **Tool calls** | As `tool_use` and `tool_result` blocks in the next request; no timing | Name, `tool_use_id`/`call_id`, duration, success, decision and its source; Claude Code adds input with `OTEL_LOG_TOOL_DETAILS=1` | Input in full; output cut at 1,000 characters (a literal); errors at 500 | Input, output (`tool_response`; whether it is complete is not documented), duration | Everything, after the fact |
| **Tool output** | Yes, as the model sees it | Claude Code: sizes only in log events; content only in beta trace spans. Codex: a truncated preview in `codex.tool_result` (from source) | Cut at 1,000 characters | Yes | Yes (`tool-results/` holds large outputs) |
| **Tokens and cost** | Exact, provider-reported | Claude Code `api_request` and `cost.usage`/`token.usage`; Codex `codex.sse_event` token counts. Both are the CLI's own figures | None for Claude Code or Codex | None | Claude Code per-message `usage` |
| **Session id** | Claude Code sends `x-claude-code-session-id`, plus agent ids on subagent requests. Codex: unverified | `session.id` / `conversation.id` | First 16 characters of the CLI's id | `session_id` | File name |
| **Needs in the guest** | Nothing beyond slice 3 | Settings only | Python 3.10+, a PyPI install, PostHog on unless `DO_NOT_TRACK=1` | Settings only (HTTP hooks POST directly) | Nothing; read over SSH |
| **Can a person turn it off?** | No: the machine holds no provider key (D8) | Yes, as root (edit the managed file) | Yes | Yes, as root | Yes (delete the files; Claude Code also prunes after 30 days) |
| **Stability** | Hearth's own code | Documented and versioned; Claude Code tracing is beta | Alpha: one maintainer, 79 releases in 7 months | Documented hook events (33 in Claude Code); Codex hooks may sit behind a feature flag (its docs disagree) | Formats are undocumented |
| **Live?** | Yes | Logs every 5 s, metrics every 60 s by default | Yes | Yes | No |

**Reading the table.**
- The gateway is the only view a person cannot switch off, and the only one with exact cost. It sees what the model saw, but not what happened on the machine between requests: durations, decisions, commits.
- Built-in OTel adds that missing structure, and is documented by both vendors. It is metadata-first, which suits a team surface.
- agent-trace records no model calls or tokens for either CLI, cuts tool output it cannot be told not to cut, and puts Python plus product telemetry in every image. Its strengths, replay and eval tooling, are for a person's laptop. Hearth's journal and ledger already do the replay part.
- Hearth's own managed hooks and transcript import are kept as later options for tool output content (see "Not in this plan").

## Decisions

**AS-D1 (approved 2026-10-17). Two layers: the gateway for usage, built-in OTel for structure. No agent-trace, no hooks.**
- **The gateway ledger** (slice 3) stays the source of truth for model calls, tokens and cost. Each row also records:
  - the CLI's session id (`x-claude-code-session-id`; Codex `session-id` / `thread-id`, confirmed by piece 0);
  - the provider's request id.
- **Built-in OTel** from both CLIs goes to a receiver in the control plane (AS-D5). It records the session's structure.
- **The join.**
  - **Confirmed by [piece 0](slice-3-piece-0-findings.md):** Claude Code 2.1.302 sends no `x-client-request-id` through the custom gateway. Join `api_request.request_id` to the provider's `request-id` response header, which the gateway must preserve, scoped by machine/session.
  - `session.id` equals `x-claude-code-session-id`. Codex's `conversation.id` equals `session-id` / `thread-id`; its `x-client-request-id` is that same session UUID, not a unique model-call key. The tested Codex OTel events did not expose a provider request-id join.
- **Rejected:**
  - agent-trace, for the reasons under the comparison;
  - storing gateway request bodies by default. They repeat the whole conversation on every request, and they hold the most personal content.

**AS-D2 (approved 2026-10-17). Content is off by default; a team can turn on prompt text and tool input.** A team setting `agent_session_content` takes one of three values:
- `none` (default): lengths and sizes only;
- `prompts`: `OTEL_LOG_USER_PROMPTS=1` and Codex `log_user_prompt = true`;
- `prompts_and_tool_input`: also `OTEL_LOG_TOOL_DETAILS=1`. Claude Code truncates each value over 512 characters.

How the setting holds:
- **Recorded at capture time.** The receiver stores content only if the setting allowed it when the event arrived. Turning content off later does not delete what was stored; that needs a retention decision of its own (not in this plan).
- **Codex's tool fields are dropped unless allowed.** Piece 0 confirms Codex's `codex.tool_result` carries `arguments` and output with prompt logging disabled; its `success=true` can also accompany a shell child exit 101. The receiver keeps them only under `prompts_and_tool_input`.
- **The setting applies at the next machine start** (AS-D6).

**AS-D3 (approved 2026-10-17). Visibility follows threads.** A CLI session is a person's work on a team machine. Every editor of the machine sees it, as with threads on a shared machine (DESIGN.md §7).
- The machine's SSH login banner says what is recorded, and at which content level.
- No one can steer or approve a terminal session from Hearth. That is ACP's job, for the Claude Code and Codex threads that Hearth starts itself (D5).

**AS-D4 (approved 2026-10-17). An honest tamper posture.** A person with root inside the guest can edit or delete the managed settings and stop the OTel stream. Hearth does not claim tamper-proof session telemetry. What it does claim:
- **Model usage is always recorded:** the gateway holds the only route to a model.
- **A gap is visible.** A session with gateway traffic but no telemetry for 2 minutes is marked "telemetry missing".
- **A loaded policy is visible.** Claude Code's `managed_settings_resolved` event (v2.1.274+) tells the receiver that the policy loaded, so a session that never sent it is marked "unmanaged".

**AS-D5. A small OTLP/HTTP receiver in `hearth-control`, not a Collector.**
- **Endpoints:** `POST /otlp/v1/logs`, `/otlp/v1/metrics` and `/otlp/v1/traces`, accepting both `application/x-protobuf` and `application/json`. Requests may be gzip-compressed, and the reply is HTTP 200 with partial-success counts (OTLP spec).
- **Decoding:**
  - `opentelemetry-proto` 0.33 with `gen-tonic-messages`, `logs`, `metrics`, `trace` and `with-serde`; no gRPC;
  - `tower-http`'s `RequestDecompressionLayer`;
  - a raised body limit (axum's default is 2 MB).
- **Traces** are accepted and dropped at first (Claude Code tracing is beta).
- **Identity: the machine comes from the network path, not from a token on disk.**
  - Each machine has its own fixed /30 link (slice 1), so the receiver attributes a request by the link it arrived on, with a reverse-path check.
  - If slice 3 chooses vsock instead, the receiver uses the same path and identity as the gateway.
  - Claude Code can also send the token helper's grant through `otelHeadersHelper` (HTTP only, refreshed every 29 minutes).
  - Codex's OTLP headers are static in its configuration, so it relies on the path.
- **The person comes from slice 3, not from this plan.** The gateway's grant is scoped to (user, machine, thread), but how the token helper knows which person is running a CLI on a shared machine is not designed yet. The receiver records the person from the same mechanism, and leaves a session unattributed until it exists.

**AS-D6. The machine's configuration is written by the host at start, from the team's settings.** It is not baked into the image, so the content level and endpoint follow AS-D2 without rebuilding images. `hearth-host` writes it into the guest disk the way it writes identity files (slice 1: real directories, `O_EXCL`, no symlink following).
- **Claude Code:** `/etc/claude-code/managed-settings.d/50-hearth-telemetry.json` with an `env` block:
  - `CLAUDE_CODE_ENABLE_TELEMETRY=1`;
  - `OTEL_LOGS_EXPORTER=otlp` and `OTEL_METRICS_EXPORTER=otlp`;
  - `OTEL_EXPORTER_OTLP_PROTOCOL=http/protobuf` (there is no default) and the endpoint;
  - `OTEL_METRICS_INCLUDE_VERSION=true`;
  - `OTEL_RESOURCE_ATTRIBUTES=hearth.machine=<id>`;
  - the content flags from AS-D2.

  Setting the endpoint, protocol and headers in managed settings locks them against the person's own values (v2.1.217+). The exporter selectors (`OTEL_*_EXPORTER`) are locked from v2.1.223. A repository's `.claude/settings*.json` cannot set exporter variables.
- **Codex:** `[otel]` in `/etc/codex/managed_config.toml`:
  - `exporter = { otlp-http = { endpoint = ".../otlp/v1/logs", protocol = "binary" } }`;
  - `trace_exporter = "none"`;
  - `metrics_exporter = "none"`, because the default `statsig` sends metrics to `ab.chatgpt.com`;
  - `log_user_prompt` from AS-D2.

  Codex passes the endpoint to its OTLP exporter as written, and its docs' example ends in `/v1/logs`, so the path is written in full. `protocol` has no default. Piece 0 observed the configured `/v1/logs` path unchanged with the JSON protocol; the binary protocol variant was not separately tested. Piece 0 confirms the managed content and exporter settings apply without an Enterprise login and beat CLI overrides. `[analytics] enabled=false` kept custom OTLP logs exporting in the pinned version.
- **Vendor product telemetry outside these exporters.** Claude Code's own operational telemetry is separate from the exporter, and this plan has not verified its switch. Slice 3 finds and sets it, or this plan states that it stays on.
- **Pinned versions.** The image pins both CLIs, at least Claude Code v2.1.274 for `managed_settings_resolved`. Each image build runs the canary in DESIGN.md §7, plus this plan's smoke test.

**AS-D7. An allow-list, per CLI and per pinned version.**
- **What is stored:** events and attributes named in a mapping table. Unknown events and attributes are counted per session ("12 unknown attributes dropped") and never stored.
- **Account fields are dropped:** `user.email`, `user.account_uuid`, `user.account_id` and `organization.id`. Hearth knows who the person is, and a vendor account is not that person.
- **A version bump** that adds events changes the table in a reviewed commit.

**AS-D8. A calm surface.**
- **The machine's page** gets Sessions next to Threads.
- **A session's page** reads like a thread's journal:
  - prompts;
  - tool calls folded into one line ("Ran 3 commands · edited 2 files"), with decisions and errors shown;
  - model calls with their cost from the ledger.
- **Status:** a session shows its status (active, ended, telemetry missing, unmanaged) and its content level.
- **AI usage** reads its harness scorecard for Claude Code and Codex from these rows: turns, median and p90 turn time, interrupts, subagent use, and cached-input share.

## Data model (migration 0015)

- `agent_sessions`:
  - columns: `id`, `team_id`, `machine_id`, `person_id` (null until attribution), `harness` (`claude_code` | `codex`), `harness_version`, `external_id` (`session.id` / `conversation.id`), `content_level` (as of the first event), `started_at`, `last_event_at`, `ended_at`, `telemetry` (`ok` | `missing` | `unmanaged`);
  - unique on (`machine_id`, `harness`, `external_id`).
- `agent_session_events`: append-only and dense per session, like `thread_events`. Columns: `seq`, `kind`, `at`, the allow-listed `attrs` (jsonb), and `content` (null unless AS-D2 allowed it). Size limits are per value and per event.
- `agent_session_metrics`: one row per (session, metric, attributes, window), with delta temporality as both CLIs send it.
- The gateway's ledger (slice 3) gains `agent_session_id` and `provider_request_id`.
- Nothing is deleted. Retention is a later decision, together with the content level's retention.

## Pieces

0. **Spike on a real machine, before any code is kept.**
   - **Setup:** pin both CLIs and point them at `hearth-testmodel` through a stub gateway. Run a throwaway OTLP sink that writes each request to a file.
   - **Record**, at each content level, exactly which events and attributes arrive.
   - **Confirm:**
     - `session.id` equals `x-claude-code-session-id`;
     - `client_request_id` arrives through the gateway as `x-client-request-id`, or else `request_id` matches the provider id the gateway relays;
     - which header, if any, groups Codex's requests;
     - whether a person can override either policy with an exported variable or a user settings file;
     - what root can do;
     - whether either CLI slows down or fails when the receiver is down;
     - which endpoints the CLIs call that the scripted server must answer (for example model lists or token counting).
   - **Output:** redacted fixture files for the tests, and a short findings note.
   - **Gate:** if a finding contradicts AS-D1, the plan is re-proposed before piece 1.
1. **Receiver and store:**
   - migration 0015, the OTLP handler, the allow-list mapping, and machine attribution;
   - tests built from piece 0's fixtures;
   - red proofs for: an unknown attribute stored; content kept under `none`; a request attributed to another machine; an append-only update; an oversized body.
2. **Machine configuration:** `hearth-host` writes both files at start, from the team's setting; the image pins both versions; the SSH banner.
3. **Gateway join:**
   - the session id and request id on ledger rows;
   - "telemetry missing" and "unmanaged";
   - the cross-check between the CLI's own cost and the ledger, shown and never trusted.
4. **Console:** Sessions on the machine page, the session page, and the AI usage scorecard rows. Vitest, Playwright and axe, at phone and desktop widths.
5. **`scripts/smoke-agent-sessions.sh` on a real Firecracker machine.** Both CLIs run against the scripted model through the gateway, and the smoke checks:
   - both sessions appear, with tool calls, durations and decisions (including a denial);
   - tokens match the ledger;
   - with content at `none`, no prompt text is stored anywhere;
   - with content at `prompts`, it is stored;
   - with the managed file removed as root, the session shows "telemetry missing" and the ledger still records every call.

## Risks

| Risk | Response |
|---|---|
| Vendors rename events or attributes; Claude Code's docs change weekly and gate many facts by version | Pinned versions, the allow-list per version, dropped-attribute counts, and the canary per image build |
| Codex's event attributes come from its source, not its docs | Piece 0 captures them live; nothing is built on a field the spike did not see |
| Prompts in a person's own terminal are personal | Content off by default (AS-D2), the login banner, and visibility as for threads (AS-D3) |
| Root in the guest can stop telemetry | Stated, not hidden (AS-D4); usage stays exact at the gateway |
| Attribution on a shared machine is not designed yet | Inherited from slice 3; sessions stay unattributed until then, never guessed |
| The scripted model may not satisfy a real CLI | Piece 0 lists what each CLI calls; the scripted server gains only those endpoints |
| The receiver becomes an ingestion path from every guest | Path-based identity, body limits, per-machine rate limits, and an allow-list before storage |

## Not in this plan

- **Tool output content.** It needs Claude Code's beta trace spans (`OTEL_LOG_TOOL_CONTENT=1`), managed HTTP hooks (approach D), or transcript import (E). Revisit when a team asks for it, with retention.
- **Steering a person's terminal session.** That is ACP for the threads Hearth starts itself (D5).
- **Exporting to external observability.** A native OTLP exporter over `thread_events`, the ledger and these tables could follow agent-trace's `gen_ai` mapping (its ADR-0011) as a spec. Later, if anyone needs it.
- **agent-trace** in any form (AS-D1).

## Needs from you

- AS-D1 to AS-D4: approved as written, 2026-10-17.
- Order: together with slice 3, decided 2026-10-17.
  - The gateway's ledger gets `agent_session_id` and `provider_request_id` in its first migration, not added later.
  - Piece 0's spike runs against slice 3's own gateway as it comes up, so no stub is needed.
  - Slice 3's plan carries these pieces as its own.

## Sources (2026-10-17)

- **Claude Code:** monitoring, managed settings, settings, hooks, the `.claude` directory, and the LLM gateway protocol and connection pages (code.claude.com/docs/en/monitoring-usage, managed-settings, settings, hooks, claude-directory, llm-gateway-protocol, llm-gateway-connect). The docs were current to about v2.1.295 when read.
- **Codex:**
  - learn.chatgpt.com/docs config-reference, config-advanced, enterprise/managed-configuration and hooks;
  - source on github.com/openai/codex: `codex-rs/otel/src/{config.rs,provider.rs,events/session_telemetry.rs,events/shared.rs}`, `codex-rs/config/src/types.rs` and `codex-rs/rollout/src`;
  - Codex 0.163.0, 2026-10-15.
- **OTLP:** opentelemetry.io/docs/specs/otlp; docs.rs `opentelemetry-proto` 0.33.1; tower-http `RequestDecompressionLayer`; axum `DefaultBodyLimit`.
- **agent-trace:** github.com/siddhant-K-code/agent-trace at df2cb2c (v0.95.0, MIT). Read, not run: `src/agent_trace/{cli.py,hooks.py,otlp.py,redact.py,store.py,telemetry.py,jsonl_import.py}`, `ADRs/0004`, `0006`, `0007`, `0008` and `0011`.
