# Slice 3: keyless models, the ledger, and people's own Claude Code and Codex — plan

**Superseding authority decision:** guest sudo is retired, including owner grants. The historical K-D1 sudo choice below is not current policy. Root work is limited to fixed audited lifecycle/filesystem helpers; all managed human and agent sessions must enter `no_new_privs` before user startup. Previously sudo-enabled accounts require explicit owner re-provisioning on a stopped machine; ordinary start or wake must not clear quarantine. Source and verification status: [architecture repair candidate](../ARCHITECTURE.md#working-tree-repair-status).

Status: **all decisions settled 2026-10-17; piece 0 done, piece 1 built 2026-10-18 (uncommitted at the time of writing), pieces 2 to 7 not built.** Written at your request ("Write the Hearth slice 3 plan document now from the research, with the agent-sessions pieces inside it and person attribution as a decision for me"). **K-D1 decided 2026-10-17: option B** ("K-D1: choose B, a Unix account per person with a personal certificate principal; root only through per-machine sudo."). **K-D2 to K-D7 approved as written the same day** ("Approve K-D2 to K-D7 in the Hearth slice 3 plan as written.").

This plan is slice 3 of [DESIGN.md](../DESIGN.md) §6 ("keyless models + ledger", D8). It also carries the approved [agent-sessions plan](agent-sessions.md) inside it (AS-D1 to AS-D4, and the decision to build both together). The research behind it, with sources, is in [BRIEFING.md](../BRIEFING.md) §8.2. Facts that only the vendors' source code supports, or that no source confirmed, are marked as such there and here. Piece 0 checks them before code is kept.

**Piece 0 update (2026-10-18):** see [findings](slice-3-piece-0-findings.md) and [fixtures](../fixtures/slice-3-piece-0/README.md). Probe work is finished. Piece 1 was gated on K-D9, because Claude's login entry point did not refuse OAuth login. **K-D9 was decided on 2026-10-18** (below), so piece 1 is unblocked.

**Piece 1 update (2026-10-18): built; smokes below.** People log in to their own accounts:
- **Logins and uids.** Each person gets one login and uid (from 2000), the same on every machine, assigned on first use and never changed (`0015_people_accounts`).
- **Certificates.** A certificate names one person on one machine (`<machine>.<login>`, see K-D1). Root has no certificate principal.
- **Accounts.** At every start, `hearth-host` writes an account and a home for each person allowed `machine.ssh`. It writes them into the stopped disk (mounted `nosuid,nodev,noexec`) before boot. Someone who lost access is locked (no shell, expired, no principals file) and keeps their home.
- **Sudo.** Sudo is off until the machine's owner grants it. The grant and its successful audit event commit in one database transaction and apply at the next start. An audit failure rolls back the grant or revocation.
- **Threads.** Threads, routines and teammates run as their person, in that person's home (`~`).
- **Review.** R1 (host path traversal), R4 (populated migration) and the smaller piece-1 findings were fixed earlier. R2 (starter-only steering) and R3 (owner-only shared verification) are implemented; selected Linux/PostgreSQL regressions and the complete tested Ubuntu/NixOS account-cutover smoke sequence passed. See the [account-cutover report](../experiments/account-cutover-verification-2026-10-18/README.md) for scope, explicit skips and independent review.

**Account recovery and workspace cutover:**
- New homes are prepared privately in sibling staging directories, assigned their owner and mode, synced, and only then renamed into place. Existing homes are not recursively chowned or changed. Interrupted staging directories are never adopted as completed homes.
- Before writing accounts, the host durably writes `machines/<name>/accounts-incomplete` in its own state directory. It clears the marker only after account reconciliation and successful unmount. Direct starts without accounts and clones of that source are refused while it remains. Resolve any mount/unmount failure, then start through the control plane to retry with the current authorized account list; do not remove the marker to bypass reconciliation.
- Stop old control-plane processes before applying `0016_legacy_root_threads`. It marks existing threads whose workdir is `/root` or beneath it as `requires_workspace_migration`; it does not move files, change ownership, rewrite their workdir, or alter journal/memory history. Those threads remain readable and cancellable but cannot continue executing. An operator must select the workspace files and intended ownership, migrate them to an owned directory, and create a new thread there. Do not clear the flag or bulk-chown shared root data as a substitute for that decision.
- New Agent Host Protocol sessions advertise the same resolved directory their threads execute in, including the default personal home and `~/path`.
- The Accounts panel refreshes after machine lifecycle, grant, and team-membership changes.
- **R2:** only the starter, still an editor, may message, approve/deny or change mode/budget. Other authorized editors may read and cancel. Starter mismatches are audited; HTTP and Agent Host Protocol share the guard.
- **R3:** setting, clearing or revalidating a shared teammate `verify` requires owner-equivalent `machine.configure` authority (including existing team-admin authority). Creation/updates and their successful audits commit together. Updates lock and read the latest teammate row, so a concurrent editor's brief edit cannot restore a stale command.
- Stop old control-plane processes before applying **`0017_verify_review`**. Existing teammate checks require an owner to explicitly save the reviewed command or clear it. Old teammate threads with saved checks cannot continue; create a new thread after review. Copied legacy routine checks require explicit command acceptance by their new runner. Commands, profile digests, memory, journals and audit history are not rewritten. Removed definitions are untouched.

**Verification gate passed (2026-10-18):** the user authorized the five thread-interface improvements before real-stack proof; their details and limits remain in [console C2](console-c2-chat.md#thread-interface-improvements-2026-10-18). The Linux/PostgreSQL/Firecracker account-cutover functional prerequisite is now satisfied for the tested Ubuntu/NixOS fixtures. This is not release approval or completion of slice 3. **No commit, push, release or further feature work is authorized by the current handoff.**

**Additional requested interfaces — verification update (2026-10-18):** `/usage`, request-local context, compaction lifecycle and streamed reported progress are implemented and functionally verified, following the user's instruction to finish live-data verification first. See [console C2](console-c2-chat.md#usage-context-management-and-streamed-tasks-2026-10-18) and the [live-data report](../experiments/live-data-verification-2026-10-18/README.md). The later account proof satisfies that separate prerequisite; neither report completes slice 3's gateway/provider pieces or authorizes publication.

**Current checks:** the live-data session passed 99 selected control tests (including all eight account-cutover suite families) and 64 host tests. Console full-suite evidence is 150 passing before the final browser fixes; 53 focused tests passed after the offline/context fixes and the 49 affected tests passed again after the timeline fix. Final application/E2E TypeScript, console build and desktop/phone live-data acceptance passed. Rust verification used the release profile with control opt-level 0; see the report for exact limits and source hashes.

**Real-guest gate results, independently reviewed:** selected PostgreSQL suites passed 79/79; Ubuntu/NixOS SSH passed 27 checks with one explicit Ubuntu sudo skip; repaired threads passed 50 checks; teammates passed 31 checks plus 3 browser tests with one deliberate skip; final console passed 4 browser tests with 26 scenario-gated skips. The permission-preserving TAP fault retained the SSH papercut assertion and added exact non-null scripted replies, successful settled ledger outcomes and final answers. Console's only final correction waits for the server-controlled checkbox in the E2E test; no production code or frozen binary changed. Threads/teammates were not rerun after that unrelated test-only change. [Report and coordinator records](../experiments/account-cutover-verification-2026-10-18/README.md) retain both red attempts, source/binary continuity and cleanup. Control verification used release opt-level 0, not a fully optimized production/performance proof. fcnest stays running at temporary 2.5 GiB; restore its original 4 GiB only when coordinated idle. **No commit/push/release authorized. Nix remains blocked on dedicated remote-builder access, with no fcnest fallback.**

**Guest matrix:** the user reports Arch, AlmaLinux, FreeBSD, NixOS, OmniOS, Ubuntu and Windows Server working. This checkout's account writer still dispatches only Ubuntu/NixOS, treating every non-NixOS image as Ubuntu. Reconcile that implementation with the reported guest matrix before claiming per-person account/certificate/revocation support across all seven; boot support alone does not prove it.

## Goal

A person signs in to a machine and runs `claude` or `codex`. Both work, with no provider key anywhere on the machine. Every request is metered to a person, and the team sees what each session did.

Done means:
1. **Both CLIs work.** On a real Firecracker machine (NixOS and Ubuntu), `claude -p …` and `codex exec …` complete a task through Hearth's gateway.
2. **No key on the disk.** `grep -r` of the machine's disk finds no provider key and no subscription token.
3. **Every model request has a ledger row.** Each row has its person, machine, CLI, session id, model, exact tokens and cost, latency, and the provider's request id.
4. **Budgets refuse.** An exhausted person or team budget refuses the next request with an error the CLI does not retry, and the CLI shows it.
5. **Subscriptions cannot be used.**
   - A Claude or ChatGPT subscription login on the machine cannot complete. Codex refuses it at entry. Claude Code may start its login flow, but it cannot finish without a route, and the helper's grant still carries every request (K-D9).
   - The gateway cannot be configured with a subscription token (D8's policy line).
6. **Sessions are visible.** The agent-sessions done-means hold: the session appears with prompts (as lengths, by default), tool calls, decisions, errors and cost; it is marked "telemetry missing" if a root user stops its telemetry; and usage stays exact.
7. **Hearth's own agent** keeps calling models from the control plane, but now shares the same ledger, budgets and price table.
8. **Proof.** Every rule has a test, and every new guard a red proof. Smoke tests do all of this on real Firecracker with both CLIs pointed at the scripted model server, so they spend nothing. One live run per CLI follows, with your OK and your key.

## Where things stand

Research, 2026-10-17: the Hearth code, Claude Code docs at about v2.1.296, and Codex 0.163.0 docs and source.
- **Guest to control plane.** A guest reaches only its host address `172.30.x.1`. There is no default route or NAT, the control plane listens on `127.0.0.1:8080`, and no vsock device is configured.
- **People.** Everyone lands in **root**, and all of a machine's certificates carry one principal, `m-<id>`. The person shows only in the certificate key id.
- **Grants.** Signed grants were never lifted from Company OS.
- **Ledger.** `model_calls.thread_id` is NOT NULL, `purpose` is a closed set, and there are no request-id or latency columns.
- **Budgets.** Per thread only, checked before and settled after each call, with no reservation.
- **Writes into the guest disk** happen only at create and clone.
- **Images.** Neither has Node.js or the CLIs. The Ubuntu image is Firecracker's CI rootfs, downloaded, with no build path.
- **The test server.** `hearth-testmodel` has no Responses route.

## Decisions

**K-D1 (decided 2026-10-17: B, a Unix account per person). Who a model call belongs to on a shared machine.** A gateway grant names a person, so something must decide which person is running a given `claude` or `codex`. Whatever runs as root inside the guest can, in the end, act as anyone on that machine: it can read another person's environment and files. So no option makes attribution stronger *inside* a machine than that machine's root. Every option keeps the gateway closed to anyone outside the machine.

| | **A. The machine** | **B. A Unix account per person** (recommended) | **C. The person's SSH connection** |
|---|---|---|---|
| **How** | Calls are attributed to the machine. The person is its owner, or "shared" | Each person with access gets their own account. Their certificate carries a personal principal `u-<user id>`. The token helper's request carries its Unix uid, which the guest daemon reads with `SO_PEERCRED`, and the host maps (machine, uid) to a person | `hearth ssh` asks for a grant for (person, machine), valid while that person's tunnel is open, and passes it into the session (`SetEnv`). The helper trades it for 5-minute tokens |
| **Budgets** | Per machine and per team | Per person and per team | Per person and per team |
| **Shared root** | Unchanged (everyone is root) | Gone by default. People are not root unless the machine grants them `sudo` (an owner choice per machine) | Unchanged |
| **Who can misattribute** | Nobody needs to: there is no person | Anyone with `sudo` on that machine | Anyone with root on that machine, while the victim is connected |
| **Work after you disconnect** (tmux, `claude -p` in the background) | Keeps working | Keeps working | Stops when the tunnel closes, unless grants outlive it |
| **Plain `ssh machine.team.hearth`** | Works | Works | Needs `hearth ssh`, because `ssh_config` cannot set a per-person value |
| **Cost to build** | Smallest | Medium: accounts, principals, home directories on the persistent disk, the sudo choice | Medium, plus the disconnect problem |
| **Agent sessions** (AS-D3) | No per-person rows | Per-person rows | Per-person rows while connected |

**Chosen: B** (recommended, and chosen by you on 2026-10-17).
- It matches what a dev machine is: people share a box, but not a login.
- It makes per-person budgets mean something against honest use.
- Because people are no longer root by default, it also narrows AS-D4's tamper problem.
- The certificates and principals from slice 2 change, and so do people's habits: anyone used to root needs `sudo`.
- What B means for this slice:
  - certificates carry a personal principal. **As built in piece 1 (2026-10-18), it is `<machine>.<login>`, for example `m-0123456789ab.alice`, not `u-<user id>`.** Every machine trusts the same user CA, so a bare `u-<user id>` certificate minted for one machine would also log its holder in to any other machine where they have an account. Prefixing the machine keeps slice 2's rule that a certificate names exactly one machine. Say if you want `u-<user id>` instead;
  - each person with access gets an account, with a home directory on the persistent disk:
    - written by the host at every start, from the machine's grants;
    - and created just in time when a newly granted person first connects to a running machine. When it mints that person's certificate, the control plane asks `hearth-guestd` over the host-to-guest vsock channel to create the account, so nobody waits for a restart. Access ends with the person's last five-minute certificate, and the account is locked at the next start;
  - root only through `sudo`, granted per machine by its owner;
  - the token helper's uid is read with `SO_PEERCRED` and mapped to the person.
  - Piece 1 carries the accounts written at start, so attribution is settled before any transport or grant work. Piece 2 adds the just-in-time path, which needs vsock. smoke-ssh and smoke-console move to non-root logins.

**K-D2 (approved 2026-10-17). Transport: vsock, with a small guest daemon. Not a listener on the TAP address.**
- **The host side.** Each machine gets a vsock device before boot, through `PUT /vsock`. The control plane binds that machine's host sockets, `<uds_path>_<port>`, when the machine starts.
- **A socket per machine, so identity comes from the socket.** The host knows which machine a connection came from without trusting an address. This needs no firewall rules, and keeps working if guests later get a network.
- **`hearth-guestd`**, a static musl binary started by systemd in the guest:
  - It listens on `127.0.0.1` ports for the gateway (Anthropic and Responses) and for OTLP, and relays each connection to vsock CID 2.
  - It serves a metadata socket at `/run/hearth/meta.sock` (mode 0666). Per K-D1 B, it reads the caller's uid with `SO_PEERCRED` and adds it to the request.
  - One binary replaces socat and adds the uid.
- **The guest kernel.** Firecracker's CI kernels, which Hearth uses for NixOS, build `CONFIG_VIRTIO_VSOCKETS=y`. Piece 0 checks the Ubuntu image's kernel.
- **The CLIs see only `http://127.0.0.1:<port>`.**
- **Snapshots** reset vsock connections, and the host must re-bind its listeners after a restore. That matters when memory snapshots arrive (slice 6), not now.
- **Rejected:** a listener on each `172.30.x.1`. It works today, but its identity rests on the link plus host firewall rules, and Firecracker does no traffic filtering.

**K-D3 (approved 2026-10-17). Grants are short JWTs signed with Ed25519, written in Hearth, not lifted.**
- **The claims:** `sub` (the person), `machine`, `team`, `aud` (`gateway` or `otlp`), an optional `thread`, `exp` (5 minutes), and `jti`.
- **Under K-D1 B, uid 0 and unmapped uids get no grant.** A CLI started as root through `sudo` cannot be tied to a person, so the helper's answer says to run it as yourself. A red proof covers it.
- **Signing.** A key in the control plane's state directory, through the `jsonwebtoken` crate already in use, with EdDSA.
- **Why a JWT:**
  - Piece 0 confirms Claude Code re-runs `apiKeyHelper` after a 401. Automatic JWT-expiry refresh was not established by the stand-in; explicitly bound `CLAUDE_CODE_API_KEY_HELPER_TTL_MS` below the grant's remaining lifetime and retain the gateway's expiry check/401 recovery. The documented cache-lifetime override is tested separately.
  - Codex re-runs its `auth.command` every `refresh_interval_ms` (default 300000) and once after a 401; both paths were exercised in piece 0.
- **Checks at the gateway:**
  - the signature;
  - `exp`;
  - `aud`;
  - that the grant's `machine` equals the machine whose vsock socket carried the request;
  - that the person still has access to that machine (checked per request, as tools re-check per call, T-D4).
- **Records.** Minting is recorded once per grant, in an append-only table, and audited.
- **The helper, `hearth-token`.** It prints a grant fetched from the metadata socket. It is installed for both CLIs: as Claude Code's `apiKeyHelper` (`hearth-token anthropic`) and as Codex's `auth.command` (`hearth-token openai`).
- **Rejected:** lifting `company-os-run-capability`. Hearth needs about 100 lines of claims and checks, not its capability model.

**K-D4 (approved 2026-10-17). The gateway is a byte-faithful pass-through with metering, in `hearth-control`.** Two wire families, each behind its own router with its own body limit:
- **Anthropic Messages, for Claude Code:**
  - `POST /v1/messages`, matched on the path, because it arrives as `?beta=true`;
  - `POST /v1/messages/count_tokens`, passed through when the upstream supports it, otherwise 404, which Claude Code tolerates;
  - `HEAD /api/hello`, answered 200;
  - `GET /v1/models` only if `CLAUDE_CODE_ENABLE_GATEWAY_MODEL_DISCOVERY` is ever turned on. It is off.
- **OpenAI Responses, for Codex:**
  - `POST /v1/responses`;
  - `GET /v1/models?client_version=…`, which lists the team's allowed models.
- **Rules from the vendors' gateway requirements:**
  - **Forwarding.** Forward every `anthropic-*` header and every body field unchanged. Never rewrite, redact or reorder a body: Claude Code's thinking-binding check fails on any change, and `cache_control` must survive.
  - **Streaming.** Stream SSE unbuffered (pings included), through `message_stop` or `response.completed`.
  - **Errors.** Return upstream errors unchanged, with integer `retry-after`.
  - **Model choice.** The only thing the gateway decides is where a request goes. It reads the `model` field, refuses models not allowed for the team, and picks the upstream route and key.
  - **Compressed bodies.** The pinned custom-provider path sent uncompressed bodies in piece 0; its source gates zstd on Codex-backend auth and the OpenAI provider. Keep tolerant zstd support: decompress a copy to read `model`, and forward the original bytes. The compressed fixture is synthetic, not a claimed CLI capture.
- **Metering.** The gateway reads the response stream as it passes and writes usage at the end; nothing is changed in the bytes.
  - **Anthropic:** `message_start` usage, then `message_delta` values, which are cumulative, so each overwrites rather than adds.
  - **Responses:** `usage` on `response.completed`, `.incomplete` or `.failed`, which may be null.
  - **Provider-reported usage is the truth.** A self-hosted backend that reports no usage gets an estimate, marked as an estimate on its row.
- **Which models each CLI can reach:**
  - **Claude Code: Claude models only.** Anthropic does not support Claude Code on non-Claude models through any gateway, so its route allow-list holds Claude ids from an Anthropic API key.
  - **Codex: OpenAI models** through an OpenAI API key, or self-hosted models on servers that serve `/v1/responses` (vLLM ≥ 0.10.0, Ollama ≥ 0.13.3 with stateless Responses, llama.cpp with partial Responses).
  - **Hearth's own agent** keeps its in-process client, and now writes the same ledger and budgets.
- **Rejected:** a separate gateway service. One process keeps one ledger transaction, one price table and one `authorize()`.

**K-D5 (approved 2026-10-17). Budgets per person and per team, reserved before a call and settled after.**
- **Shape.** Monthly budgets in micro-dollars, per person per team and per team, set by team owners. Thread budgets stay as they are, and count inside these.
- **Reserve.** Before forwarding, the gateway reserves an estimate under a row lock: the request's `max_tokens` (or a per-model cap) at output price, plus an input estimate. If any budget lacks room, it refuses.
- **Settle.** On the last usage event, the reservation becomes the real cost. A reservation still open after the stream's idle limit is settled as abandoned at its reserved amount, and marked so.
- **The refusal** must not be retried:
  - for Claude Code, a 429 with `x-should-retry: false` and an Anthropic-shaped error body, which Claude Code shows and does not retry;
  - for Codex, an OpenAI-shaped 429 with `error.code` / `error.type = "insufficient_quota"`. Piece 0 saw one request and exit 1; the CLI shows generic quota text instead of the custom Hearth budget explanation. Other 429 shapes were not tested.
- **Why reserve:** the current settle-after design lets concurrent calls overshoot. A 10-way parallel Claude Code session would make that common.

**K-D6 (approved 2026-10-17). Both CLIs are pinned, installed system-wide, and locked down by files the host writes at every start.**
- **Install.**
  - **Claude Code, Ubuntu:** from Anthropic's signed apt repository at a pinned version.
  - **Claude Code, NixOS:** from the published Linux binary in a hash-pinned derivation. NixOS is not a listed platform (unverified), so piece 0 runs it there.
  - **Codex:** the musl release tarball (`codex-{aarch64,x86_64}-unknown-linux-musl`, with sigstore files) in `/usr/local/bin` on both images. Include a compatible `bwrap` / sandbox resource: piece 0's bare-binary install could not execute tools under the default filesystem sandbox. Do not use the diagnostic no-sandbox run as the image default.
  - Updates are off (below), and each image build runs the canary from DESIGN.md §7.
- **The Ubuntu image gets a build path:** a script in `images/ubuntu/` that installs packages into Firecracker's CI rootfs in a chroot inside `fcnest`, then imports it as today.
- **Written by `hearth-host` at every start**, through a new mount step before Firecracker starts that uses the same symlink-safe helpers as identity files. These files come from the team's settings:
  - **`/etc/claude-code/managed-settings.d/50-hearth.json`:**
    - in `env`: `ANTHROPIC_BASE_URL=http://127.0.0.1:<p>` (pinned in managed `env`, so a shell export cannot override it), `DISABLE_TELEMETRY=1`, `CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC=1`, `DISABLE_ERROR_REPORTING=1`, `DISABLE_UPDATES=1` and `DISABLE_LOGIN_COMMAND=1`. The last hides `/login`, which is presentation only: K-D9's enforcement is the network and `allowedProviders`;
    - `"allowedProviders": ["customEndpoint"]` (v2.1.285+), so other providers, Anthropic sign-in included, are refused;
    - `"apiKeyHelper": "/usr/local/bin/hearth-token anthropic"`, `skipWebFetchPreflight: true`, `requiredMinimumVersion` and `requiredMaximumVersion`, `availableModels` and `enforceAvailableModels`.
    - **Not** `forceLoginMethod` or `forceLoginOrgUUID`: they block gateway credentials.
  - **`/etc/claude-code/managed-settings.d/50-hearth-telemetry.json`:** agent sessions' OTel settings (AS-D6).
  - **`/etc/codex/requirements.toml`:** `allowed_login_methods = ["api"]`, and the pinned `model_provider` and `model_providers` (requirement keys found only in the source; piece 0 confirms they are enforced).
  - **`/etc/codex/managed_config.toml`:**
    - the `hearth` provider: `base_url = "http://127.0.0.1:<p>/v1"`, `wire_api = "responses"`, and an auth command (`hearth-token openai`, `refresh_interval_ms = 300000`);
    - `[feedback] enabled = false` and `check_for_update_on_startup = false`;
    - `[otel]` from AS-D6, including `metrics_exporter = "none"`, so the default `statsig` exporter to OpenAI is off.
    - **Set** `[analytics] enabled = false`: the pinned schema and piece 0 confirm it keeps custom OTLP logs exporting. Codex still sends `POST /v1/analytics/codex/turn-costs` to the custom gateway; a quick 404 did not prevent completion. Other vendor traffic remains confined by the guest network.
- **The backstop** is that guests have no route anywhere except through `hearth-guestd`. Settings stop the CLIs from trying; the network makes trying useless.

**K-D7 (approved 2026-10-17). Who may use models, and who sees usage.**
- **Using models.** Anyone allowed `machine.ssh` on a machine may use models from it, within the budgets. A grant names the machine, and access is re-checked per request.
- **Reading usage.**
  - A person sees their own usage everywhere.
  - Team owners see everyone's, plus budgets.
  - Machine editors see a machine's sessions, under AS-D3.
- **New `authorize()` actions:** `model.use`, `usage.read_own`, `usage.read_team`, `budget.set` and `grant.mint` (System). The table test grows from 35 actions to 40.

**K-D8. The agent-sessions plan, folded in.**
- **AS-D1 to AS-D4 stand as approved.**
- **AS-D5 (the receiver)** changes one thing: a machine is identified by its vsock socket (K-D2), not its /30 link. Claude Code can also send the OTLP grant through `otelHeadersHelper`.
- **AS-D6 to AS-D8** are adopted as written: host-written telemetry settings, an allow-list per CLI version, and a calm surface.
- **The person on a session** comes from K-D1.
- **The ledger columns** AS-D1 needs are in this slice's first migration.

**K-D9. The subscription policy is enforced in four places** (D8 policy line):
1. Guests: `allowedProviders: ["customEndpoint"]` pins Claude inference routing; `allowed_login_methods = ["api"]` immediately refused both tested Codex subscription-login paths.
   - **Decided 2026-10-18** ("K-D9: accept the network and allowedProviders enforcement (no route except the gateway, helper credential first), hide /login, and add a smoke check that a subscription login cannot complete.").
   - Enforcement is the network and `allowedProviders`, not the login screen:
     - guests have no route except through `hearth-guestd` to the gateway, so a claude.ai OAuth login cannot complete;
     - the managed helper's credential outranks any saved login, so every request carries a Hearth grant;
     - `allowedProviders` refuses providers other than the pinned endpoint.
   - `DISABLE_LOGIN_COMMAND=1` hides `/login` (K-D6). `claude auth login` may still print an authorization URL; that is accepted.
   - Piece 7's smoke proves that a subscription login cannot complete and that no subscription credential is used.
2. The gateway accepts only Hearth grants.
3. Upstream routes take API keys or self-hosted URLs only. Configuration refuses a key file holding a known subscription-token format, so Claude OAuth tokens and ChatGPT access tokens are refused. Piece 0 did not establish an exhaustive subscription-token format/prefix list; keep this guard unverified until its accepted/rejected formats have cited evidence.
4. This plan never adds a "sign in with your subscription" path.

## Data model (numbers fixed when built; 0015 through 0017 are taken by piece 1)

Piece 1 uses **`0015_people_accounts`**, **`0016_legacy_root_threads`** and **`0017_verify_review`**. Planned migrations now start at 0018: gateway ledger 0018, budgets and grants 0019, agent sessions 0020.

- **`0018_gateway_ledger`:**
  - `model_calls` changes: `thread_id` becomes nullable, and `purpose` gains `cli`.
  - New columns on `model_calls`: `harness` (`hearth` | `claude_code` | `codex`), `cli_session_id`, `cli_thread_id`, `client_request_id`, `provider_request_id`, `route`, `latency_ms` (T-D8 promised it), `http_status`, `usage_estimated`, and `agent_session_id` (filled by the receiver's join).
  - The finish-once trigger's frozen-column list is updated.
- **`0019_budgets_grants`:**
  - `budgets` (team, nullable person, month, limit in micro-dollars);
  - `budget_reservations` (reserved, settled, `abandoned`; append-only after settle);
  - `grants` (jti, claims, minted at; append-only);
  - (`machine_accounts` for K-D1 B moved to piece 1's `0015_people_accounts`: a login and uid per person on `users`, and per machine the `sudo` grant, when a start last wrote the accounts, and when an account was locked.)
- **`0020_agent_sessions`:** as in the agent-sessions plan (`agent_sessions`, `agent_session_events`, `agent_session_metrics`).
- Nothing is deleted.

## Pieces

0. **Spike, nothing kept but notes and fixtures.**
   - **Setup:** in `fcnest`, one NixOS and one Ubuntu machine, each with a vsock device and a throwaway bridge, plus both CLIs at the pinned versions. Both point at a *recording* stub gateway in front of `hearth-testmodel` (which gains Responses for this), with an OTLP sink.
   - **Record:**
     - every path, header and body each CLI sends, including `x-claude-code-session-id`, `x-client-request-id`, Codex's `session-id` and `thread-id`, and zstd;
     - the helper and auth-command behaviour, including 401 and expiry;
     - whether `allowedProviders` refuses a subscription login with no credentials;
     - whether Codex's `requirements.toml` provider pin beats `-c model_provider=openai`, and what `allowed_login_methods` does with no credentials;
     - what the 429 budget refusal looks like in each CLI;
     - startup time and errors with no route to Anthropic or OpenAI hosts;
     - OTel events at each content level;
     - whether the Ubuntu kernel has vsock;
     - which subscription-token prefixes to refuse.
   - **Output:** a findings note and redacted fixtures.
   - **Gate:** any finding that breaks a decision brings that decision back to you before piece 1.
1. **People on machines (K-D1 B), first, so every later piece has a person to attribute to:**
   - the start-time mount step;
   - personal principals `u-<user id>` in certificates;
   - accounts and home directories written at every start from the machine's grants;
   - the per-machine `sudo` choice;
   - `machine_accounts` (moved forward into its own migration, `0015_people_accounts`).
   - smoke-ssh and smoke-console updated for non-root logins.
   - Red proofs: a person without a grant has no account after a start; a revoked person's account is locked; a clone keeps no one's principal.
2. **Transport and grants:**
   - Firecracker's vsock device, and host listeners bound at start;
   - `hearth-guestd` (bridge plus metadata socket with peer uid) and `hearth-token`;
   - the JWT grants (K-D3);
   - just-in-time accounts over the host-to-guest channel.
   - Red proofs: an expired grant, the wrong `aud`, a grant for another machine on this socket, a person who lost access, uid 0, and an unmapped uid.
3. **The gateway:**
   - the Anthropic pass-through, then Responses, then self-hosted routes;
   - metering;
   - model allow-lists per team and per CLI.
   - Tests against the scripted server:
     - forwarded bytes equal received bytes, including `cache_control`;
     - SSE arrives incrementally;
     - errors pass through verbatim;
     - cumulative Anthropic usage is overwritten, not summed;
     - null Responses usage is estimated and marked.
4. **Ledger and budgets:** migrations 0015 and 0016, reserve and settle, the refusal shapes, and Hearth's own agent writing the same ledger and budgets. Console:
   - AI usage, with tokens and cost by person, machine, model and CLI;
   - Budgets, for owners.
5. **Images:**
   - the Ubuntu build path;
   - pinned CLIs, `hearth-guestd` and `hearth-token` in both images;
   - the host writing every managed file at start;
   - the image canary.
6. **Agent sessions:** the receiver, the allow-list, the gateway join, "telemetry missing" and "unmanaged", and the console Sessions pages (the agent-sessions plan's pieces 1 to 4).
7. **End to end:**
   - **`scripts/smoke-keyless.sh`** on real Firecracker, NixOS and Ubuntu, with both CLIs against the scripted model through the gateway. It proves:
     - the task completes;
     - no key or token is on the disk;
     - every request has a row with its person and session;
     - an exhausted budget refuses;
     - a subscription login cannot complete:
       - Codex: refused at entry (`allowed_login_methods`).
       - Claude Code: `claude auth login` cannot finish without a route, no Claude credential file is written, and the next request still carries the helper's grant.
       - `/login` is hidden;
     - another machine's grant is refused.
   - **`scripts/smoke-agent-sessions.sh`**, as planned there.
   - Then **one live run per CLI**, with your OK, on your Anthropic and OpenAI keys (mode-600 file in the VM, deleted after). The ledger must match the providers' usage, as it did for OpenRouter.

## Risks

| Risk | Response |
|---|---|
| Vendors change gateway behaviour, settings keys or events (Claude Code gates many by version) | Pinned versions with min/max in managed settings, the canary per image build, and piece 0's fixtures as regression tests |
| Facts only seen in Codex's source (requirements keys, headers, 401 refresh, zstd) | Piece 0 records them live; nothing is built on an unseen field |
| A pass-through bug changes bytes and breaks caching or thinking | Byte-equality tests on recorded fixtures, and a red proof that rewrites one byte |
| Streaming through axum stalls or buffers | The test asserts SSE events arrive before the stream ends; idle timeouts follow the CLIs' watchdogs (300 s) |
| Background calls to Anthropic or OpenAI hosts fail slowly in a guest with no route | Settings turn them off; piece 0 measures what remains |
| Reservations block honest use, or overshoot | Reserve on `max_tokens` with a per-model cap, settle on real usage; tests for concurrent callers |
| Shared-machine attribution can be forged by root | Stated in K-D1. Option B makes root opt-in per machine |
| NixOS is not a listed Claude Code platform | Piece 0 runs it. Fallback: Ubuntu-only Claude Code until it does |
| x86_64 never built | This slice is proven on aarch64 like the others; x86_64 stays a known gap |
| Self-hosting makes the operator own the isolation that a hosted product's team would own | Keep what must hold small and checked by smoke on every image build: no route out of the guest, no key or token on the disk, five-minute grants bound to one machine's socket, two small static guest binaries, and lock-down files the host rewrites at every start |

## Not in this plan

- **Hearth-driven Claude Agent and Codex threads over ACP** (D5): the [Hearth-owned provider registry and ACP adapter plan](provider-registry-acp.md) supersedes the earlier third-party-adapter choice. Its phase-0 qualification is separate from this slice; production enablement still requires the account, guest transport, gateway grant and reserve/settle budget gates.
- **Repos, forge credentials and git tokens** (D9, slice 5).
- **Egress settings for guests.** Guests stay without a route.
- **Retention of usage and session content.**
- **Prices from a provider catalog.** The price table stays hand-kept, as today.

## Needs from you

1. K-D1: decided, B (2026-10-17).
2. K-D2 to K-D7: approved as written, 2026-10-17.
   - One refinement to K-D1 B, added after approval: accounts are also created just in time on a person's first connection to a running machine. It changes no decision; say if you want it out.
3. Later: your OK, and your keys, for the two live runs in piece 7.
4. **From piece 1 (2026-10-18), open:**
   - **The certificate principal:** built as `<machine>.<login>`, not `u-<user id>` (reason under K-D1). Keep it?
   - **R2 decided:** only the starter steers; other authorized editors read and cancel. Implemented; real-stack proof pending above.
   - **R3 decided:** owner-only shared `verify`, explicit legacy revalidation and transactional audit. Implemented; real-stack proof pending above.
   - **Shared state between people.** As built, nothing is shared. Homes are private (0700), each thread's worktrees are under its person's home, and a refresh or worktree removal runs as the person asking. A team directory would be a later, explicit choice.
