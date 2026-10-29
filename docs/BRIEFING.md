# Hearth: briefing for another AI (2026-10-17)

This file explains Hearth from scratch: what it is, what is built and proven, how to work in the repository, and what is planned next. It is written to be handed to another model with no other context. Everything here is checked against the repository at commit `b1a193e` on branch `slice-2/control-plane`, unless it says otherwise.

**Read in this order when facts disagree:**
1. the code and tests;
2. the plan documents in `docs/plans/`;
3. `docs/DESIGN.md`. Its status line still says "design only, nothing built", which is stale;
4. `README.md`. It still says "there is no agent", which is stale.

## 1. What Hearth is

**Hearth** (a working codename) is a self-hosted, open-source platform for **persistent dev machines with a durable coding agent built in.**
- **Machines.** Each one is a Firecracker microVM with its own ZFS disk. It keeps its disk, name and address through stop, start, resize and clone.
- **Access.** People reach machines through a control plane: SSH with short-lived certificates, a CLI, and a web console.
- **The agent.** Hearth's own agent works in *threads* that live in the control plane and run tools inside the machine. A thread keeps working, and wakes a stopped machine, after you close your laptop.
- **Model it follows.** Hosted products of this kind (Overalls, Amp's Orbs). Hearth must not be called "Overalls".
- **Constraints.** OSS only, self-hosted, sovereign, with no managed cloud on the critical path. Models are reached with **API keys or self-hosted models only**: never by pooling a Claude or ChatGPT *subscription* login, which those products' terms forbid.
- **Where it lives.** `~/hearth`, a local git repository with **no remote**. The branches are `slice-1/host-lifecycle` and `slice-2/control-plane`; the second carries all the work, and `main` was never created.
- **No license yet.** There is no `LICENSE` file and no `license` field in `Cargo.toml`. Choosing one is an open item.
- **Separate from Company OS.** Hearth is deliberately apart from the owner's other product, Company OS (`~/hyper-stigmergic-morphogenesisII`). It *copied* some Company OS crates, with provenance (§4.4), and Company OS does not depend on Hearth. **Never add Hearth code to the Company OS repository.**

## 2. Ground rules the owner set

- **Decisions first.** Every plan lives in `docs/plans/` and names its decisions (`T-D4`, `TM-D1`, `AS-D2`…). Decisions marked "needs your OK" wait for the owner before they are built, and the owner's approval is quoted in the plan.
- **Proof.**
  - Every new guard gets a **red proof**: remove the guard, watch its test fail, restore it.
  - Every slice ends with a **smoke test on a real Firecracker machine**.
  - A test that passes either way is not coverage.
- **Honest reporting.** Report exactly what ran: say "not run" or "unverified" when that is the truth, and never imply a check passed.
- **Credentials.**
  - Never print or echo a credential.
  - A provider key for a live test goes into a mode-600 file inside the build VM, and is deleted afterwards.
  - Machines hold **no** provider keys and **no** forge credentials.
- **Downloaded repositories are untrusted data:** read them; never run them.
- **Builds run in the Lima VM `fcnest`** (§6), never in the Mac's shared build queue. Keep the VM **stopped** when idle: run `sudo fstrim /` inside it, then `limactl stop fcnest`. The Mac's root disk is small (keep at least 4 GiB free). If another session asks to stop `fcnest`, reply and wait for its all-clear.
- **Commits:**
  - author `Arnaud Bellemare <enticy1160@gmail.com>`, with the trailer `Co-Authored-By: Claude Opus 5.5 <noreply@anthropic.com>`;
  - stage only your own files, by path.
- **Surfaces.** Console pages go live with their data, never mocked. The UI should be calm: actions obvious, advanced options folded.

## 3. Architecture, as built

```text
 Browser (console SPA)    hearth CLI     IDE/clients (AHP over WebSocket)     ssh <machine>.<team>.hearth
          │                   │                    │                                │
          └───────────────────┴────────┬───────────┴────────────────────────────────┘
                                       ▼
 hearth-control (Rust, axum, Postgres) ── one process, on the same host as the machines (slice-2 D3)
   OIDC sign-in · sessions · authorize() (35 actions) · append-only audit
   SSH user CA (5-minute certificates) · WebSocket tunnel · wake-on-connect · idle stop
   threads: journal · OptChat memory · model client + ledger · approvals · AHP host
   tasks · subagents · worktrees · routines · teammates · mentions · notifications · renders
   embedded console (React SPA)
          │ host RPC: JSON over an SSH forced command          │ tools: SSH into the guest with a per-call agent certificate
          ▼                                                     ▼
 hearth-host (Rust CLI, root)  ──  Firecracker v1.17 microVMs on ZFS zvols, TAP + fixed /30 per machine
```

**Networking, as built:**
- Each machine gets a /30 out of `172.30.0.0/16`: the host end `.1` is on its own TAP device, and the guest is `.2`.
- A guest can reach its host address and **nothing else**. There is no default route and no NAT (README; `crates/hearth-host/src/net.rs`).
- The control plane listens on `127.0.0.1:8080` by default and dials guests on port 22.
- **Model calls are made from the control plane, never from the guest.**

**Guest users, as built** (slice 3 piece 1, 2026-10-18; it was everyone in **root** before):
- **Accounts.** Each person who can connect logs in to their own account, with one login and uid, the same on every machine and never reused.
- **Certificates.** A certificate names one person on one machine (`<machine>.<login>`). Root has no certificate principal: it is reached only through `sudo`, which the machine's owner grants per person (audited, applied at the next start).
- **Writing.** `hearth-host` writes the accounts into the disk at every start. Someone who lost access is locked and keeps their home.
- **Threads.** Threads, routines and teammates run as their person, in that person's home.

## 4. What is built and proven

The workspace was at **563 Rust tests passing, 0 failing, and 132 console tests** after the last code change (`5bd9675`). All seven browser and agent smoke tests were green then.

### 4.1 Machines on one host (slice 1: `08389b9`, `4e1c1cb`, `f42bfed`)

`hearth-host` runs as root and has these commands:
- `image import`: turns a squashfs or ext4 image into a sparse ext4 zvol with an `@base` snapshot;
- `machine create | start | stop | resize | clone | delete | list | show | ssh`;
- `rpc`: one JSON request in, one out. It is the control plane's interface.

Machine behaviour:
- **Identity.** A fixed address encoded in the MAC, new SSH host keys and machine-id per machine, and the operator key for root.
- **Stop.** A graceful guest poweroff, then SIGKILL after a timeout (recorded as `forced`).
- **Resize.** Stopped machines only. Disks only grow.
- **Clone and delete.** Clones are copy-on-write. Deleting a machine first promotes its clones, so they keep their data. A VMM that dies on its own is reconciled as `crashed`.

Two image paths:
- **NixOS** from the flake in `images/nixos`: no initrd, a CI kernel, `git` installed;
- **Ubuntu 24.04**: Firecracker's CI squashfs, downloaded.

**Security.** Identity files are written into a guest-controlled disk without following symlinks: `real_dir`, `replace_file` with `O_EXCL`, and a `nosuid,nodev,noexec` mount. This was red-proven.

**Proven:** `scripts/smoke-slice1.sh` passes on Ubuntu and NixOS (commit `f42bfed`), on Firecracker 1.17 with ZFS 2.2.2, nested in Lima. **aarch64 only.** x86_64 was never booted.

### 4.2 Control plane, identity and access (slice 2: `9bd5cda` to `1683653`)

`crates/hearth-control` and the `hearth` CLI (`crates/hearth-cli`) provide:
- a Postgres registry with checksummed migrations;
- one pure `authorize()` table for every action;
- an append-only audit log, enforced by triggers;
- host RPC over an SSH forced command.

**Sign-in and access:**
- **Sign-in:** OIDC with PKCE on both legs, hashed sessions, `hearth login` through a loopback redirect. Tested against Dex 2.45.1.
- **SSH:** a user CA signs five-minute, single-principal certificates. Use `hearth ssh team/machine`, or plain `ssh <machine>.<team>.hearth` after `hearth config ssh --install`. Certificates are fetched in a `Match exec`, because ssh loads the certificate before ProxyCommand runs.
- **The tunnel:** `hearth proxy` runs a WebSocket tunnel through the control plane. Connecting to a stopped machine starts it (a wake takes about 15 s nested). A machine with no connection for `idle_stop_minutes` (default 30) stops again.

**Proven:** `scripts/smoke-slice2.sh` passes 30 checks (login 11, ssh 11, wake 8).

### 4.3 Console C1 (`a204bc7` to `51b2a26`)

- **Stack.** React 19, React Router 8 (declarative), TanStack Query 5, Vite 8, TypeScript 7 and Vitest 5. The built app is embedded in `hearth-control` and served by it.
- **Browser sign-in.** An HttpOnly SameSite=Lax cookie. Every mutation needs a matching Origin and CSRF token, and so does the WebSocket upgrade. The CSP is strict.
- **Pages:** Overview, Machines (list, create, power, settings, share), Members, Audit log (filters in the URL, paging), Security (sessions, sign out elsewhere) and SSH keys (certificates).
- **Proven:** `scripts/smoke-console.sh` runs Playwright in the VM, with axe on every page, at desktop (light) and phone (dark) widths.

### 4.4 The agent: threads (plan `docs/plans/slice-threads.md`, decisions T-D1 to T-D17)

**Threads were built before the keyless gateway (T-D1).** The built-in agent calls models from the control plane.

**Piece 0** (`fdad765`): the Company OS Rust agent chain was copied into `crates/agent/*` as `hearth-agent-{core,runtime,tools,tools-macros,transport,provider-http,context}`, with `PROVENANCE.md` and `LICENSES` (nanocodex, MIT OR Apache-2.0). `crates/hearth-testmodel` is a scripted fake of the OpenAI Chat and Anthropic Messages APIs; it has no Responses route yet.

**Memory:**
- **Piece 1** (`40f2d98`): `crates/hearth-optchat`, the thread memory, with no dependencies. It keeps a durable log, a binary summary tree, and a fixed-byte view per turn, with `zoom` and `date` tools. The view is persisted, so the cached prompt prefix stays byte-stable. Hearth wrote its own compressor prompts.
- **Gated** on a fixed conformance fixture whose SHA-256 is checked.

**Threads, piece 2** (`81a460c`, migration 0006):
- Each thread is a dense, append-only journal (`thread_events`), streamed over SSE.
- A run waits for summaries, calls the model, then commits the answer, the ledger row, memory and the end of the turn in one transaction.
- It covers cancel, a per-thread token budget with a stop and a raise, and a lease with recovery. A process killed mid-turn resumes once.

**Model client and ledger:**
- **Configuration.** `[[models]]` in `crates/hearth-control/src/models.rs`, with kinds `anthropic`, `openai-compatible` and `openai-responses`, a key file, and prices per million tokens.
- **The ledger.** `model_calls` has one row per call: tokens including cache reads and writes, and cost in micro-dollars. A row is written before the call and finished exactly once.

**Tools, piece 3** (`477363f`, migration 0007):
- **The tools:** `bash`, `read_file`, `write_file`, `edit_file`, `zoom` and `date`. They run over SSH with a per-call agent certificate (key id `thread=…/call=…`), and each call runs in its own process group so it can be killed.
- **Approvals (T-D4).**
  - Every tool is declared *inside* (its effect stays on the machine) or *outside*.
  - In mode `auto` (the default), inside calls run and are recorded; outside calls pause for approval. In mode `ask`, every change pauses; a `bash` command that provably only reads runs (2026-10-22, T-D4).
  - Only machine editors approve, and the first decision wins.
  - A call that was running when the control plane stopped becomes `uncertain`, and is never re-run.
  - A thread acts *as the person who started it*, and every call re-checks that person's access.
- **Verify loop:** the spawn payload's `verify` command must pass before a thread ends (T-D13).
- **Papercuts:** friction is captured automatically and through an agent tool (T-D12).

**Pieces 4 to 6:**
- **Piece 4** (`35daba8`, migration 0008): an **Agent Host Protocol 1.0 host** per machine (`ahp_host/`, WebSocket). A thread is a session plus one chat.
  - `serverSeq` is assigned in commit order (a per-machine counter stepped in the event's transaction), and reconnect replays from Postgres.
  - State is folded with the official `ahp` reducers (=1.0.0, MIT).
  - The CLI's `hearth thread …` can attach as an AHP client.
- **Piece 5** (`5f539a7`, migration 0009):
  - **a task graph per machine** (blockers must be older than the task, so there are no cycles; readiness is computed on read);
  - **subagents** as child threads (at most 4 running, depth 2; tokens count up the parent chain), optionally in git worktrees.
- **Piece 6** (`2144770`): a console Threads page with a live journal and Approve/Deny, and a papercut inbox.
  - `scripts/smoke-threads.sh` passes 36 checks on real Firecracker.
  - **Live runs:**
    - a local qwen2.5:1.5b ran, but failed verify;
    - **Claude Sonnet 5.5 through OpenRouter passed first try**, at $0.026 for 3 calls. The ledger matched OpenRouter's billing to the micro-dollar.

**Later pieces:**
- **Piece 7** (`d45b1c9`, migration 0010): `changes.snapshot` journal events, from a fixed read-only git script run after each run that used tools, and a worktree list with guarded removal.
- **T-D15** (`f91cc44`): prompt caching for Claude on OpenAI-compatible routes. A live re-run read 73% of input from cache, at 15,692 µ$ for 4 calls against 26,278 µ$ for 3 before.
- **Piece 8, routines** (`0e6b3f6`, migration 0011, T-D16): scheduled prompts.
  - A 5-field cron in an IANA time zone; each firing starts a fresh thread.
  - A busy routine skips; missed times fire once.
  - Lost access pauses the routine. The shortest interval is 5 minutes.
- **Piece 9, pictures in replies** (`29327b1`, T-D17):
  - ```` ```svg ```` blocks are drawn while they stream, as data-URI images. There is no inline SVG, so the CSP is unchanged.
  - ```` ```mermaid ```` blocks go through Pele (MIT) in a Web Worker.

### 4.5 Teammates (plan `docs/plans/teammates.md`, `2de3005` and `bb91dc7`; migrations 0012 and 0013)

A **teammate** is a named agent: a handle, one home machine, a standing brief, and a stored spawn payload.
- **No authority of its own (TM-D1).** Every thread acts as the person who asked, or as the person a routine runs as.
- **An inbox** of asks, worked one at a time.
- **Memory** is a deterministic preamble: the final answers of its last 5 threads, at most 400 characters each, plus at most 20 open tasks.
- **Routines** may name a teammate.

**Phase 2:**
- `@handle` mentions in people's messages;
- `ask_teammate` and `teammate_result` agent tools (a chain cap of 4, a 10-minute wait);
- a notifications table, `hearth inbox`, a console Inbox, and opt-in browser notifications.

**Proven:** `smoke-teammates.sh` passes 26 checks and `smoke-groups.sh` 16, each with Playwright 3/3.

### 4.6 Console C2: the chat workspace (plan `docs/plans/console-c2-chat.md`, `9fc2a5f`, `1249c12`, `5bd9675`; migration 0014)

The layout follows T3 Code (MIT; studied from its source):
- **The workspace:**
  - a sidebar of team threads grouped by machine;
  - a chat timeline with a pinned composer (Stop, `@` suggestions);
  - an approval panel that replaces the composer while a call waits;
  - a Changes panel.
- **Content:**
  - Markdown replies;
  - code highlighted by Shiki in a worker;
  - **`html_render`** pages as **static snapshots** ([plan](plans/html-render-static-snapshots.md); branch `feat/render-snapshots`, not merged).
    - A page is drawn once, when it is published, by `hearth-render@.service`: headless Chromium in a unit with no network, with a vendored **d3 v7.9.0** via `<script src="hearth:d3">`.
    - It is drawn light and dark, at 728 px and 320 px, then cleaned of every script.
    - The reader sees the snapshot that fits their scheme and width, in a frame that may only open links in a new tab.
    - The tool is offered only where `[render] socket` is configured. Elsewhere it stays unoffered, as the [first trim](plans/eval-tool-sets.md#as-built-the-first-trim-2026-10-28) left it.
    - Pages from before are served as inert source through `/api/v1/renders/{id}`.
- **The look:** Zeron's design tokens (dark `#060606` with accent `#8b7cf6`), Geist fonts and lucide icons.
- **Numeric Markdown tables get a chart drawn by the console** (`src/tableChart.ts`): change, bars, share, progress, line, diverging. The palette is validated for contrast.
- **SVG and Mermaid** appear in cards (Source, Copy, Expand).

## 5. Data model (Postgres; `crates/hearth-control/migrations/`)

| # | Adds |
|---|---|
| 0001–0005 | registry (teams, users, machines, hosts, grants), sessions, SSH certificates, machine activity, web sessions |
| 0006 | threads, `thread_events`, OptChat log/nodes/view, `model_calls` ledger |
| 0007 | thread tool calls and approvals |
| 0008 | the per-machine event order (AHP `serverSeq`) |
| 0009 | tasks |
| 0010 | worktrees |
| 0011 | routines and firings |
| 0012 | teammates and asks |
| 0013 | mentions and notifications |
| 0014 | renders |

Journals, the audit log and ledgers are append-only, enforced by triggers. **Nothing is deleted.**

## 6. How to build, test and verify

- **The dev host is a Mac, and builds run in a Lima VM.** `fcnest` is Ubuntu 24.04 arm64 with nested virtualization, about 3–4 GiB of RAM and a 20 GiB sparse disk. Inside it: Firecracker, ZFS, Postgres 16, Dex, Node 24 and Playwright.
- **`scripts/lima-dev.sh`:**
  - `sync`: copy the working tree into the VM;
  - `cargo …`: run cargo in the VM, then pull `Cargo.lock` back;
  - `install`: build the console, then a release `cargo` build;
  - `npm …`: node_modules stay in the VM; only the lockfile comes back. Add dependencies to `package.json` on the Mac.
- **Build settings:**
  - the target directory is `~/hearth-target` in the VM;
  - `CARGO_INCREMENTAL=0` and `debug = "line-tables-only"` keep the cache near 1.5 GB;
  - run tests with `-j 2`, because the linker is OOM-killed otherwise;
  - use `--no-fail-fast` to get full counts;
  - run `cargo fmt` on the Mac.
- **Tests:**
  - **Rust tests need `HEARTH_TEST_DATABASE_URL`**, which `lima-dev.sh` sets.
  - **Tool tests run against a real non-root sshd** (`tests/common/sshd.rs`).
  - Automated tests use the scripted model server; only deliberate live runs spend money.
- **Smoke tests** (`scripts/smoke-*.sh`), on real Firecracker in the VM, sharing `scripts/lib/e2e.sh`:
  - slice1, slice2 (login, ssh, wake);
  - console, threads, changes, routines, teammates, groups, visuals.

  Most take `--kernel ~/fc/vmlinux` and a rootfs.
- **Console development:**
  - `scripts/dev-stack.sh` runs Dex plus the control plane;
  - forward ports with `ssh -F ~/.lima/fcnest/ssh.config -L 8080:… -L 5556:… lima-fcnest`.
- **Disk routine after work:** run `sudo fstrim /` in the VM, then `limactl stop fcnest`. The Mac file shrinks only once the VM is stopped.

## 7. Not built, and known gaps

- **Slice 3: none of it exists yet.** That covers the keyless gateway, guest-to-control-plane transport, token grants, Claude Code and Codex in machines, and team and user budgets (§8.2).
- **Later slices:** repos and forges, Orbs and time travel, Windows, regions and egress settings.
- **Platform gaps:**
  - x86_64 has never been built or booted;
  - the jailer and the filesystem appliance exist and are now required to start a machine, but neither has run on a real host, and the recorded real boots predate them (see `docs/reviews/architecture-conformance-2026-10-20.md`); there are no memory snapshots;
  - guests have no outbound network. T-D4's caveat that `bash` can reach the network describes the future, once egress settings exist.
- **Gaps inside built slices:**
  - web sessions never expire after idling;
  - audit rows name users by id, not email, and denials carry no detail;
  - the NixOS guest firewall is disabled, because its unit fails on the CI kernel (cause unconfirmed);
  - there is no LLM "judge" for table charts;
  - notifications have no Web Push, email or retention.
- **Documentation gaps:** DESIGN.md's status line and README.md are stale (see the top of this file), and there is no license.

## 8. Plans

### 8.1 Agent sessions (plan `docs/plans/agent-sessions.md`; AS-D1 to AS-D4 approved; built with slice 3)

**Goal:** when a person runs their own `claude` or `codex` in a machine's terminal, the team sees what that session did, next to Hearth's threads, without steering it.

**Five approaches were compared:** the gateway, the CLIs' built-in OpenTelemetry, agent-trace hooks, Hearth's own managed hooks, and transcript import. The approved decisions:
- **AS-D1:** two layers.
  - **The gateway ledger** is the source of truth for tokens and cost. It also records each CLI's session id: Claude Code sends `x-claude-code-session-id`; piece 0 also confirms Codex's `session-id` and `thread-id` headers.
  - **The CLIs' built-in OTel** goes to a small OTLP/HTTP receiver in `hearth-control`, and records the session's structure: prompts as lengths, tool calls with duration, success and decision, errors, subagents, commits and lines changed.
  - **The join**, confirmed in [piece 0](plans/slice-3-piece-0-findings.md), uses Claude Code's `api_request.request_id` and the provider's `request-id` response header. The custom gateway receives no Claude `x-client-request-id`. Codex's same-named header is a session UUID, not a per-call identifier.
  - **agent-trace is rejected:** it records no tokens or model calls for either CLI, cuts tool output at 1,000 characters, and needs Python plus opt-out product telemetry. **No hooks** either.
- **AS-D2:** content is off by default, at three team levels: `none`, `prompts`, `prompts_and_tool_input`.
- **AS-D3:** visibility follows threads (every editor of the machine), and the SSH login banner says what is recorded.
- **AS-D4:** an honest tamper posture. Root in the guest can stop OTel. Usage stays exact at the gateway, and sessions are marked "telemetry missing" or "unmanaged".
- **Not yet approved:**
  - **AS-D5 to AS-D8:** the receiver design, configuration written by the host at machine start, an allow-list per CLI version, and the calm surface;
  - **migration 0015** in that plan, which slice 3 renumbers.
- **Build order (decided):** together with slice 3, so the ledger records session and request ids from its first migration.

### 8.2 Slice 3: keyless models and the ledger (plan proposed: [plans/slice-3-keyless-models.md](plans/slice-3-keyless-models.md); every decision settled 2026-10-17; piece 0 done, piece 1 built 2026-10-18)

**DESIGN.md's scope** (§6 item 3 and D8):
- a gateway in the control plane that is the only holder of provider keys, speaking the Anthropic Messages, OpenAI Responses and OpenAI Chat APIs, plus self-hosted models (vLLM, llama.cpp, Ollama);
- a token helper in the guest that fetches a 5-minute signed grant scoped to (user, machine, thread);
- Claude Code and Codex pre-installed, with managed settings;
- a ledger row per request, and per-user and per-team budgets.

**Proof required:** both CLIs work on a machine; `grep -r` of the disk finds no provider key; every request has a ledger row; an exhausted budget refuses.

**What the research established** (sources: Anthropic's Claude Code docs, about v2.1.296; OpenAI's Codex docs and source; the Hearth code):

*Hearth gaps slice 3 must close first:*
1. **A path from guest to control plane.** None exists: guests reach only `172.30.x.1`, the control plane is on loopback, and no vsock device is configured. The options are a listener on each machine's TAP address, a host-side forwarder, or vsock.
2. **Who is the person?** *Closed by piece 1 (K-D1 B, 2026-10-18):* a Unix account per person, from a per-person certificate principal. Before it, everyone was root behind one shared principal.
3. **Signed grants were never lifted.** Company OS's `company-os-run-capability` is listed as "not lifted"; write the grants (Ed25519) from scratch, or lift them now.
4. **The ledger's shape.**
   - `model_calls.thread_id` is NOT NULL and `purpose` is a closed set, and the finish-once trigger lists the frozen columns. A migration must change all three.
   - The ledger has no latency or request-id columns, although T-D8 promised latency.
5. **Budgets** are per thread, checked before and settled after each call, with no reservation, so concurrent calls can overshoot. Team and user budgets need a reserve-then-settle design.
6. **Files written into the guest disk at start.** Today they are written only at create and clone, so a mount step before Firecracker starts is needed.
7. **The images.** Neither image has Node.js or the CLIs. The Ubuntu image is a downloaded CI rootfs with no build path, and NixOS images are built with `nix build` inside `fcnest`.
8. **The test server.** `hearth-testmodel` has no Responses route, which Codex needs.
9. **The router.** No body-limit layer is set, so axum's 2 MB default applies, and the guest routes can't use `principal()` (guests hold grants, not sessions).

*Claude Code behind a gateway (Anthropic docs):*
- **Endpoints.**
  - It calls `POST /v1/messages?beta=true`; `/v1/messages/count_tokens` is optional, and without it the CLI estimates.
  - `GET /v1/models` is called only with `CLAUDE_CODE_ENABLE_GATEWAY_MODEL_DISCOVERY=1`.
  - `HEAD /api/hello` is a warm-up probe.
  - Telemetry, error reports, feature flags, the fast-mode check and the WebFetch preflight go to Anthropic hosts, not the gateway. In Hearth's guests, which have no outbound network, those calls simply fail: check the effect in the spike.
- **The gateway must be byte-faithful.**
  - Forward every `anthropic-*` header and body field.
  - Stream SSE unbuffered, through `message_stop`, pings included.
  - Never rewrite bodies (the thinking-binding check fails), and keep `cache_control` intact.
  - Return upstream errors verbatim, with integer `retry-after`.
  - The client retries 429s up to 10 times.
- **Auth.** `apiKeyHelper` is a script whose output is cached for 5 minutes by default (`CLAUDE_CODE_API_KEY_HELPER_TTL_MS`). Piece 0 confirmed recovery after a 401 but did not establish automatic JWT-expiry refresh. Explicitly keep the helper cache lifetime below the grant's remaining lifetime and retain gateway expiry enforcement.
- **Lock-down** (`/etc/claude-code/managed-settings.json` or `managed-settings.d/*.json`):
  - managed `env.ANTHROPIC_BASE_URL`, plus `"allowedProviders": ["customEndpoint"]` (v2.1.285+), plus a managed `apiKeyHelper`;
  - **do not use `forceLoginMethod` or `forceLoginOrgUUID`**: they block gateway credentials;
  - in managed `env`: `DISABLE_TELEMETRY=1`, `CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC=1`, `DISABLE_ERROR_REPORTING=1` and `DISABLE_UPDATES=1`. Any non-empty value, even `0`, turns these on.
  - also `skipWebFetchPreflight: true`, and `requiredMinimumVersion` / `requiredMaximumVersion` to pin the version.
- **Models.** **Anthropic does not support Claude Code on non-Claude models through any gateway.** So Claude Code gets Claude models only (an Anthropic API key upstream), and self-hosted models serve Codex and Hearth's own agent. Use `availableModels` and `enforceAvailableModels` to lock the choice; some background calls request built-in model ids.
- **Install.**
  - Methods: the native installer (per user, `~/.local/bin`), Anthropic's signed apt/dnf/apk repositories, or npm (Node 22+).
  - Pin with `bash -s <version>` or `claude install <version>`.
  - NixOS is not a listed platform (unverified); musl and glibc binaries are published.
- **ACP** (for Hearth-driven Claude Code threads later, D5): there is no official Claude Code ACP. `@agentclientprotocol/claude-agent-acp` (Apache-2.0) is third-party.

*Codex behind a gateway* (Codex 0.163.0; docs at learn.chatgpt.com, and the openai/codex source; facts read only in the source are marked):
- **Provider config.**
  - Use `[model_providers.hearth]` with `base_url`. `wire_api = "responses"` is the only value; `"chat"` is rejected.
  - Retries: `request_max_retries` (default 4), `stream_max_retries` (default 5) and `stream_idle_timeout_ms` (default 300000).
  - Custom providers use HTTP SSE unless `supports_websockets = true`, so leave that key unset.
  - Project-local `.codex/config.toml` cannot set providers, `otel` or `notify`.
- **Auth.** `[model_providers.hearth.auth]` takes `command`, `args`, `timeout_ms` (default 5000) and `refresh_interval_ms` (default 300000, so 5 minutes, which fits the grants).
  - The command gets no stdin; its trimmed stdout is the bearer token.
  - In the source, a 401 refreshes once (re-running the command), and the request is retried.
- **Wire.**
  - `POST {base}/responses`, with `store` hard-coded false and the full history sent each turn on the HTTP path (no `previous_response_id`). Also `GET {base}/models?client_version=…`.
  - **Session headers** (source): `session-id`, `thread-id`, and `x-client-request-id`. Note that the last one carries the *thread* id, unlike Claude Code's per-request UUID.
  - Also `x-openai-subagent`, an echoed `x-codex-turn-state`, and `client_metadata` in the body. The tested custom-provider path sent uncompressed bodies; pinned source gates zstd on Codex-backend auth and the OpenAI provider. The compressed fixture is synthetic.
- **Lock-down.**
  - `/etc/codex/requirements.toml`: `allowed_login_methods = ["api"]` forbids ChatGPT login.
    - Piece 0 confirmed the source's `model_provider` and `model_providers` requirements keys pin both selection and provider definitions against conflicting CLI/managed defaults.
    - `/etc/codex/managed_config.toml` holds the provider, `[otel]` with `metrics_exporter = "none"` (the default `statsig` exporter sends to OpenAI), `[feedback] enabled = false` and `check_for_update_on_startup = false`.
    - **Set `[analytics] enabled = false`.** The pinned schema and piece 0 confirm custom OTLP logs still export. A separate `POST /v1/analytics/codex/turn-costs` lookup still reaches the custom gateway.
  - Piece 0 confirmed provider requirements, login restrictions, and managed OTel content/exporter settings without an Enterprise login.
  - The real backstop is that guests have no route anywhere but the gateway.
- **Install.**
  - npm `@openai/codex@0.163.0` (Apache-2.0).
  - Or the musl release tarballs (`codex-{x86_64,aarch64}-unknown-linux-musl.tar.gz`, with sigstore files) copied into `/usr/local/bin` for every user.
  - The standalone installer is per user.
  - The update check only notifies, and only when enabled.
- **Self-hosted.** Codex speaks only the Responses API, so a self-hosted backend must serve `/v1/responses`.
- **ACP** (later, D5): `agentclientprotocol/codex-acp`, third-party (Apache-2.0 per its README). It launches the Codex App Server. Whether it honours `/etc/codex` requirements is unverified.

*Self-hosted models:*
- **vLLM** serves `/v1/messages` with `count_tokens` (v0.11.1) and `/v1/responses` (v0.10.0). Streamed `message_start` usage was fixed in December 2025.
- **Ollama** serves `/v1/messages` (v0.14.0): approximate token counts, and no `count_tokens`, prompt caching or `tool_choice`. It serves a stateless `/v1/responses` (v0.13.3, per its docs).
- **llama.cpp `llama-server`** serves `/v1/messages`, with tools needing `--jinja`, and a partial `/v1/responses` translated to Chat Completions. Codex support landed in May 2026.
- **Meter tolerantly.** Each backend fills the usage fields differently, so the gateway's metering must tolerate missing fields.
- **Policy.** Anthropic's docs say Claude Code is not supported on non-Claude models. Even where a backend serves `/v1/messages`, Hearth would offer self-hosted models to Codex and its own agent, not to Claude Code.

*Usage fields the gateway reads:*
- **Anthropic.**
  - The stream's `message_start.message.usage` holds `input_tokens`, `cache_creation_input_tokens`, `cache_read_input_tokens` and `output_tokens`.
  - `message_delta` usage is **cumulative**: overwrite each field with the latest value, never sum.
  - Total input = cache reads + cache writes + `input_tokens`.
- **OpenAI Responses.** `response.completed` (or `.incomplete` / `.failed`) carries `usage`: `input_tokens`, `input_tokens_details.cached_tokens`, `.cache_write_tokens`, `output_tokens`, and `output_tokens_details.reasoning_tokens`. `usage` can be null.

*Transport (Firecracker vsock, v1.17.0):*
- **The device** is set before boot with `PUT /vsock` (`guest_cid` ≥ 3, `uds_path`).
- **Guest to host:** the guest connects to CID 2 on a port, and Firecracker forwards to the host Unix socket `<uds_path>_<PORT>`. The control plane can bind those directly, with no AF_VSOCK on the host. The connection carries the machine's identity, since each machine has its own socket path.
- **Host to guest:** connect to `uds_path`, send `CONNECT <port>\n`, and expect `OK …`.
- **Kernels.** Firecracker's CI guest kernels (6.1 and 6.18) have `CONFIG_VIRTIO_VSOCKETS=y`. Stock Ubuntu and NixOS kernels may build it as a module (unverified).
- **CLIs need TCP.** Both CLIs speak HTTP to a URL, so the guest needs a local bridge, for example socat ≥ 1.7.4 with `TCP-LISTEN:<p>,fork,reuseaddr` and `VSOCK-CONNECT:2:<p>`; NixOS has 1.8.1.3.
- **Snapshots** reset vsock connections, and the host must re-bind its listeners.
- **The jailer** with vsock paths is unverified.
- **The TAP alternative** is a listener on each machine's `172.30.x.1`. It works today, since the route already exists, but identity then rests on the link plus host firewall rules: Firecracker does no traffic filtering. Avoid `169.254.169.254` for a metadata service, because it collides with Firecracker's MMDS.

*Agent sessions:* the AS pieces (receiver, host-written telemetry settings, gateway join, console Sessions, smoke) are part of slice 3.

**The plan's decisions and pieces** are in [plans/slice-3-keyless-models.md](plans/slice-3-keyless-models.md). K-D1, who a model call belongs to on a shared machine, is decided: **B**, a Unix account per person with a personal certificate principal, and root only through per-machine `sudo` (owner, 2026-10-17). The earlier rough order, kept for reference:
0. A spike on a real machine: both CLIs pinned, against `hearth-testmodel` through a stub gateway, with an OTLP sink.
1. Transport and the guest token helper.
2. Signed grants.
3. The gateway: Anthropic pass-through first, then Responses, then self-hosted routes.
4. The ledger migration, plus reserve-then-settle team and user budgets.
5. Images with the pinned CLIs and managed settings written at start.
6. Agent sessions (receiver, join, console).
7. Smoke: both CLIs work, there is no key on the disk, every request has a row, and an exhausted budget refuses.

The owner must decide person attribution before piece 1.

### 8.3 After slice 3 (DESIGN.md §6)

- **Slice 5, repos and sharing:** Forgejo and GitHub credential helpers, prebuilds, openvscode-server.
- **Slice 6, time travel and Orbs:** checkpoints as (journal seq, zvol snapshot), fork-from-step, fan-out with a winner, and agent profiles as Lisp-kernel data.
- **Slice 7:** Windows on Cloud Hypervisor, cold moves, and a second region.
- **An idea after threads:** learn skills from a team's own repo history with GEPA on machine clones. Not planned in detail.

## 9. Gotchas that cost time before

**Rust and Postgres:**
- The lifted provider client requires an idempotency key in `session:turn` form.
- With deadpool, pass `&*tx` as a `GenericClient`.
- A failed insert aborts a Postgres transaction, so take the thread row lock before journal appends.
- The lease renewer must abort with its run.
- `cargo test --workspace` stops at the first failing binary, so use `--no-fail-fast`.
- The VM's Postgres may auto-upgrade and restart mid-run.
- `DROP DATABASE … FORCE` can be refused intermittently; the test helper retries.

**Test-writing traps:**
- A red proof that checks only an HTTP status stays green when another guard returns the same status: assert the message and the audit row.
- A permission red proof stays green if the test person has no access at all: give a weaker grant.
- Smoke waits must re-read state each loop. `until_true N test "$(cmd)"` evaluates `cmd` once.
- The scripted model's replies are consumed in request order across threads: keep concurrent tests deterministic.

**Playwright:**
- `page.request` sends no Origin, so Hearth's guard refuses it. Use `page.evaluate(fetch)`.
- Mobile emulation widens `innerWidth`: compare against `page.viewportSize()`.
- CSP `frame-ancestors 'none'` blocks iframe-based page checks.

**React and the browser:**
- react-markdown `components` must be defined at module level.
- Chromium's root `scrollHeight` is never smaller than the iframe's viewport: measure `html.getBoundingClientRect().height`.
- Vite inlines dynamic imports into workers unless `worker.format` is `"es"`.

**Build and environment:**
- A raw string containing `"#"` needs `r##"…"##`.
- `lima-dev.sh npm install X` pulls back only `package-lock.json`.
- `limactl copy -r` once silently copied nothing: use `tar`.
- ssh loads `CertificateFile` before `ProxyCommand` runs.
- NixOS openssh keeps the first `AuthorizedPrincipalsFile` value, so set it through `services.openssh.settings`.
- With `reqwest` 0.13, use rustls with ring (aws-lc needs cmake).

## 10. Glossary

| Term | Meaning |
|---|---|
| **Thread** | One agent conversation and its work on a machine; an append-only journal in the control plane |
| **Run** | One pass of the model loop within a thread |
| **Inside / outside call** | A tool whose effect stays on the machine, or leaves it (T-D4) |
| **Uncertain** | A tool call cut off by a restart; never re-run |
| **OptChat** | The thread memory: log, summary tree, fixed-byte view |
| **AHP** | Agent Host Protocol 1.0: JSON-RPC over WebSocket; Hearth is a host |
| **ACP** | Agent Client Protocol: how an editor drives an agent; for the Claude Code and Codex threads Hearth will start itself (D5) |
| **Spawn payload** | A thread's definition: model, mode, workdir, `verify`, budget (T-D13) |
| **Teammate** | A named agent with a home machine, a brief, a memory and an inbox, and no authority of its own |
| **Routine** | A scheduled prompt; each firing is a fresh thread |
| **Papercut** | A recorded piece of platform friction |
| **Red proof** | Removing a guard turns its test red |
| **Slice / piece** | A roadmap step / one commit-sized part of a slice |
| **`fcnest`** | The Lima VM where everything builds and every smoke test runs |
