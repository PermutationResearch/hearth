# Slice 3, piece 0: spike findings (2026-10-17–18)

Status: **probe work finished; implementation remains gated on K-D9.** The gateway, auth-helper recovery, managed configurations, content controls and vsock were exercised without provider keys or live model calls. The Claude subscription-login entry point did not refuse login as the plan expected. No piece 1 implementation was started.

The initial results were committed as `becad57`; this continuation recovered the running batch, finished the remaining probes, and preserved [redacted fixtures](../fixtures/slice-3-piece-0/README.md). Raw recordings and throwaway tools remain in `fcnest:~/spike-s3/`, outside the disposable pool. The gateway records credentials only as length and hash. All grants in this spike were fake stand-ins, and all CLI runs were as root: this is protocol evidence, not proof of K-D1 person attribution, signed grants, gateway authorization, real usage pricing or provider billing.

## Setup and provenance

- Outer VM: `fcnest`, 4 CPUs / 4 GiB RAM. No Rust or Nix builds and no new CLI downloads in the continuation.
- Isolated pool: `hearthspike`, a 6 GiB sparse backing file, with state root `/var/lib/hearth-spike`. Ubuntu: `ubuntu3`, machine `ubu2`, 172.30.0.6, 2 vCPUs / 1536 MiB / 3 GiB. NixOS: existing `hearth-nixos/result-git`, imported as `nixspike` with the same CPU/memory/disk allocation, 172.30.0.10.
- Kernel: Firecracker CI 6.1.188. The temporary Python gateway listens on 8790 and OTLP/HTTP JSON on 4318. It returns scripted Anthropic Messages and OpenAI Responses SSE; no upstream provider is contacted.
- Claude Code **2.1.302**, glibc aarch64 binary (285 MB); Codex **0.163.0**, static musl aarch64 binary (258 MB). The earlier download session matched npm sha512 and GitHub's asset sha256 respectively. **Sigstore cryptographic verification was not run.** Downloads were not repeated or reverified in this continuation.
- Configs: `/etc/claude-code/managed-settings.json`, `/etc/codex/requirements.toml`, `/etc/codex/managed_config.toml`. The split Claude `managed-settings.d` layout was not tested.

## Claude Code on Ubuntu

| Probe | Observed result |
|---|---|
| Plain prompt / lock-down | `spike ok`; gateway request and custom OTLP export. Earlier debug probes found no Anthropic-host attempts with `DISABLE_TELEMETRY=1` and `CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC=1`. No packet capture was performed. |
| Tool call, corrected stub | Bash wrote `/tmp/spike-claude.txt`, final text `spike ok`, exit 0; two Messages requests; 146.46 seconds. |
| 401 | One 401, then 200; helper ran twice; final `spike ok`. |
| Budget 429 | One request; `API Error: Request rejected (429) · Hearth: this month's budget is used up (spike).`; reported child exit 1. |
| Shell base URL override | `ANTHROPIC_BASE_URL=http://127.0.0.1:9` still reached the managed gateway and returned `spike ok`. |
| Stray OAuth environment token | A deliberately fake `CLAUDE_CODE_OAUTH_TOKEN` did not replace helper auth; gateway received the helper credential and returned `spike ok`. This does not test a completed subscription login. |
| `claude auth login` | **Did not refuse at entry.** Printed `Opening browser to sign in…`, an OAuth authorization URL and a code prompt, then the 60-second test timeout exited 124. No credentials were supplied and no login completed. |
| Prompt/tool content | With `OTEL_LOG_USER_PROMPTS=1` and `OTEL_LOG_TOOL_DETAILS=1`, OTel carried the synthetic prompt plus `tool_input` and `tool_parameters`. Without those flags, prompts were redacted and tool input was absent. |
| Intended 1-second JWT expiry | Two successful Messages calls, one helper invocation and the same credential hash on both. This probe set `HEARTH_TOKEN_TTL=1` in the CLI environment, but did not separately record the helper's resolved expiry. **Automatic JWT-expiry refresh is not established.** Use the proven 401 recovery and an explicitly bounded helper cache lifetime; the NixOS probe tests the latter. |

Wire and telemetry:

- `POST /v1/messages?beta=true`, `HEAD /api/hello`; default model `claude-opus-5-5`. These prompts did not call `count_tokens`.
- `x-claude-code-session-id` is present; `x-client-request-id` is absent on this gateway path.
- **The join is `api_request.request_id` → the provider `request-id` response header**, scoped by machine/session. `session.id` equals `x-claude-code-session-id`. Preserve the response header through the gateway.
- The helper credential appears in both `Authorization` and `x-api-key`. Forwarding upstream must replace/remove guest credentials rather than leak them.
- Observed OTel events include `user_prompt`, `api_request`, `assistant_response`, `tool_decision`, `tool_result`, `api_error`, `managed_settings_resolved`, `plugin_loaded` and `retention_sweep`; metrics include session/token/cost/active-time series. Cost is the CLI's price-table cross-check, not the ledger's authority.
- `success` and counters can arrive as different OTLP value types across events. Preserve typed parsing and normalize deliberately.
- The default 2000 ms shutdown flush timed out in the initial runs. Even 15000 ms had an export warning; a later content run used 30000 ms. Do not interpret missing events at exit as proof the task never ran.
- Tool search is disabled behind this non-first-party URL unless enabled explicitly. API-key precedence disables claude.ai connectors.

## Codex on Ubuntu

| Probe | Observed result |
|---|---|
| Plain prompt | `spike ok`, turn completed, exit 0; 14.84 seconds, three helper invocations across startup/model requests. No `auth.json` or provider-key environment variable was needed. |
| Tool call, default sandbox | Function call and tool result round-tripped, but the child panicked with exit 101: `bubblewrap is unavailable: no system bwrap was found on PATH and no bundled codex-resources/bwrap binary was found next to the Codex executable`. Marker absent. **CLI exit 0 was not task success.** |
| Legacy Landlock option | Also failed the child with exit 101: `filesystem-restricted execution requires bubblewrap to isolate app-server sockets`. It is not a working substitute in this image. |
| Tool execution control | In this disposable microVM, `--sandbox danger-full-access` executed the scripted marker command with child exit 0 and `spike-ok`, then completed the turn. This is a diagnostic control, not a proposed image default. Install/package the required sandbox helper in piece 5. |
| 401 | One 401 then 200, helper count four instead of the plain run's three; `codex.auth_recovery` says external refresh succeeded. |
| Budget 429 | One Responses request, exit 1. An OpenAI-shaped `insufficient_quota` refusal shows **`Quota exceeded. Check your plan and billing details.`** The custom Hearth message is not displayed. This proves this error shape, not every possible 429 shape. |
| Provider pin | With requirements pinning both selection and provider definition, `-c model_provider=openai` and a wrong provider base URL still reached Hearth. An independent test put conflicting provider defaults in the managed file; Codex explicitly reported that `/etc/codex/requirements.toml` overrode them. |
| Login with no credentials | `codex login --device-auth` exited 1 immediately: `ChatGPT login is disabled. Use API key login instead.` |
| Access-token login | A fake token on stdin was refused immediately: `Access token login is disabled. Use API key login instead.` |
| Auth refresh interval | `refresh_interval_ms = 1` with two model calls reran the helper 14 times. The interval path works; this intentionally tiny test setting is not a production value. |
| Managed content/exporter | A CLI `-c otel.log_user_prompt=true` could not override managed false: prompt stayed `[REDACTED]`. With system-managed true, CLI `-c otel.log_user_prompt=false -c otel.exporter=none` could neither hide the prompt nor disable the configured custom exporter. |
| Vendor analytics switch | `[analytics] enabled=false` **kept custom OTLP logs exporting**. It did not eliminate the gateway's `/analytics/codex/turn-costs` lookup. |

Wire and telemetry:

- `GET /v1/models?client_version=0.163.0` (twice in several starts), `POST /v1/analytics/codex/turn-costs`, and `POST /v1/responses`. The cost lookup received 404 without preventing completion.
- `session-id`, `thread-id` and `x-client-request-id` all equal the thread/session UUID. **Codex's `x-client-request-id` is not a unique model-call ID.** The turn metadata and body `client_metadata` carry additional turn/window identifiers.
- `store=false`; the next request includes the tool history. No `previous_response_id` was observed.
- All custom-provider Responses captures were uncompressed. The pinned [HTTP client source](https://github.com/openai/codex/blob/rust-v0.163.0/codex-rs/core/src/client.rs) gates zstd on Codex-backend auth and the OpenAI provider. The zstd fixture is an explicitly **synthetic** gateway exercise, not a claimed CLI capture.
- The JSON exporter posted to the configured `/v1/logs` path. Events observed include `codex.conversation_starts`, `codex.startup_phase`, `codex.user_prompt`, `codex.api_request`, `codex.sse_event`, `codex.turn_ttft`, `codex.tool_decision`, `codex.tool_result` and `codex.auth_recovery`.
- `conversation.id` matches the session headers. No provider request-id attribute was observed on these custom-provider OTel model-call events; use the gateway for exact per-request accounting, and the session identifier for the OTel association.
- **Content-level filtering belongs at the receiver.** Even with prompt logging disabled, `codex.tool_result` included arguments and output. It also reported `success=true` for the sandbox panic: inspect the command's process exit code/output rather than interpreting this field as shell success.
- The pinned [configuration schema](https://github.com/openai/codex/blob/rust-v0.163.0/codex-rs/core/config.schema.json) agrees that custom OTLP exporters are independent of `analytics.enabled`. This corrects the earlier plan's contrary warning.

## NixOS

Both CLIs completed model tasks on **NixOS 26.05.20261015.26f4107**, aarch64, kernel 6.1.188. `/dev/vsock` was present; the routing table contained only the guest /30 link.

- The static Codex binary completed a plain gateway prompt, exit 0, in 29.45 seconds.
- The unpatched Claude glibc binary ran through `/nix/store/y8g2m8zha8fdwd6klf3jngqndf9nv9j2-glibc-2.42-100/lib/ld-linux-aarch64.so.1 --library-path <same lib directory> /usr/local/bin/claude.bin`. A wrapper with those arguments completed both `--version` and the task: Bash returned `spike-ok` with `is_error=false`, then final `spike ok`, exit 0, in 203.77 seconds.
- With `CLAUDE_CODE_API_KEY_HELPER_TTL_MS=1` in managed env and `HEARTH_TOKEN_TTL=1` directly in the helper command, the helper ran **three times across two Messages calls**. The explicit helper-cache refresh path works. This does not retroactively prove automatic JWT `exp` handling.
- The first boot failed the default 90-second readiness gate. A retry with `--boot-timeout-secs 300` reached a TCP listener, but the first SSH handshake timed out during banner exchange. A bounded retry of the SSH/version command succeeded. The final machine stop was recorded as **clean**.

This proves an existing Nix-store loader can run the published glibc binary for a task. It does not prove a reproducible hash-pinned CLI derivation, all bundled/self-reexec paths, an x86_64 image, or the Ubuntu apt installation path. No image build was performed.

## Vsock

A separate manual Firecracker boot reused only the stopped Ubuntu spike disk. Before boot, each API configuration request returned 204, including `PUT /vsock` with `guest_cid=42` and a per-machine Unix socket path.

All three checks passed:

1. Guest socat → CID 2 / port 8791 → host Unix listener at `<uds_path>_8791`, with a verified echo reply.
2. Guest `curl http://127.0.0.1:8792/v1/responses` → local socat TCP-to-vsock relay → host Unix listener, with the expected HTTP JSON reply.
3. Host connects to the base Firecracker Unix socket and sends `CONNECT 8793\n`; Firecracker replies `OK 1073741824\n`; a guest vsock listener echoes the payload.

Ubuntu's `/dev/vsock` is present on 6.1.188, with socat 1.8.0.0. These are separate transport probes: the CLIs used the TAP-address gateway, not a full Hearth guest-daemon/vsock model path. Production lifecycle wiring, jailer paths, snapshots, peer-uid metadata and multi-machine identity guards remain implementation work.

## Findings that affect the plan

- **K-D9 decided 2026-10-18:** network and `allowedProviders` enforcement accepted, `/login` hidden, and a smoke check that a subscription login cannot complete ([plan](slice-3-keyless-models.md)). Original finding: `allowedProviders` pins inference routing and the managed helper beats a stray OAuth token, but `claude auth login` still opens its login flow. The stronger requirement that subscription login itself is refused, and no subscription token can be saved, has not been proved. Decide whether inference/network enforcement is sufficient or an additional login-entry restriction is required. No policy was silently weakened here.
- Do not build a subscription-token classifier on an assumed universal prefix. The fake Claude token had the familiar `sk-ant-oat01-` form; that is not proof of an exhaustive format. No real vendor subscription tokens were fetched, and exhaustive token-format rejection remains unverified.
- Replace the assumed Claude client-request-id join with the confirmed provider `request_id` join. Keep Codex's per-session id distinct from a per-call id.
- Bound Claude helper caching explicitly below the grant's remaining lifetime; 401 recovery is confirmed. Automatic JWT-expiry handling was not proved by this stand-in.
- The Codex image needs its sandbox resources. Its success/event flags alone cannot certify a tool command completed.
- A Codex `insufficient_quota` 429 refuses promptly but hides the custom budget explanation behind generic quota text.
- Treat `[analytics] enabled=false` as compatible with the tested custom OTLP logs. Handle or cheaply reject the separate gateway cost lookup.

## Harness corrections and host findings

The earlier `machine create --disk-gib` hit a zvol-node readiness race at `e2fsck`, and a failed create left an orphan dataset (`ubu`). Neither production bug was fixed in this spike. Creating from an already-sized image avoided the resize path. Cleanup includes the orphan through destruction of the dedicated pool.

Follow-up: [host create fixes](host-create-fixes.md) add the missing device gate, ownership-aware rollback, bounded busy cleanup retries, and explicit cleanup diagnostics. All 12 new behavior regressions fail on the original code and pass with the fix; the full local host suite passes 39 tests. A subsequent [real Linux/ZFS smoke](../experiments/host-create-linux-2026-10-18/README.md) passed all 10 targeted checks; its resources were removed and fcnest stopped afterward.

The first Claude tool stub incorrectly checked only the last message for a tool result. Claude appends a system message, causing repeated tool calls until timeout. Searching all messages fixed it; the corrected run completed with two calls. The first malformed `--debug` probe consumed its prompt as a filter and made zero model requests. Neither run is positive task evidence.

Several early commands piped CLI output through `tail`, so their recorded wrapper exit 0 does not establish the child's exit. The 429 output separately reports child exit 1. Corrected probes preserve the child exit directly. An end index below a start index in probe row ranges means zero new rows, not an invalid capture.

Sending a multi-command script through `bash -s` allowed SSH to consume its remaining stdin. The continuation switched to saved script files. Secret-free papercuts are preserved with the fixture provenance.

## Verification and cleanup

**Passed:** the saved fixture validator checks 20 selected request captures and 21 OTel examples: Claude provider-request/session joins, Codex session headers, default/enabled content, SSE usage/function calls, error shapes, synthetic zstd round trip, all three vsock exchanges, the NixOS tool result, and selected probe outputs. Python compilation and shell syntax checks passed for the saved harness. The initial staged whitespace check failed on raw serial-log carriage returns/trailing spaces; saved log/version text was normalized, and the subsequent staged check passed. Raw recordings were preserved unchanged.

```sh
python3 docs/fixtures/slice-3-piece-0/validate-fixtures.py docs/fixtures/slice-3-piece-0
```

**Failed probes retained as evidence:** the default Codex sandbox and legacy alternative (missing bubblewrap), the initial NixOS 90-second readiness check, the malformed Claude debug invocation, and the initial looping tool stub. Claude login refusal was not observed; the probe timed out after displaying OAuth UI. Automatic JWT-expiry refresh, exhaustive subscription-token rejection, sigstore verification and live upstream billing remain **unverified**.

**Skipped:** Rust builds/tests and full product smoke suites (documentation/fixture spike, no production code changes); pre-commit/pre-push hooks (no hook scripts, configured hook path or pre-commit config in this Hearth checkout). No push was made and no skipped check is reported as passed.

**Completed:** both spike machines were stopped; no Firecracker process remained. The dedicated `hearthspike` pool (including the orphan dataset), `/var/lib/hearthspike.img`, `/var/lib/hearth-spike` and the two temporary CLI binary copies were removed. `sudo fstrim -v /` trimmed **1.7 GiB**. The outer VM had **3.6 GiB free** afterward. `fcnest` was then stopped, releasing its assigned 4 GiB of RAM.

The 25 probe rows, gateway/OTLP recordings, raw bodies, scripts and logs remain under `fcnest:~/spike-s3/`; redacted copies are in the repository. An additional complete archive was verified on the Mac before pool destruction. Re-running CLI probes now requires recreating the disposable pool and binaries; fixture validation needs neither.
