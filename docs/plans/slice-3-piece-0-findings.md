# Slice 3, piece 0: spike findings (partial, 2026-10-17)

Status: **in progress; stopped at a usage limit.** These findings come from the first Ubuntu machine only. Codex, NixOS and the vsock device test have not been run. Recordings are in `fcnest:~/spike-s3/rec-ubuntu/` (`gateway.jsonl`, `otlp.jsonl`, `probes.jsonl`, `probes/*.out`). The throwaway tools are in `fcnest:~/spike-s3/`: the recording stub gateway with an OTLP sink (`gateway.py`), the probe driver (`probe.sh`), and the config writers.

## Setup

- **Host side.** The spike pool is `hearthspike` (a 6 GiB file, zstd compression) with state root `/var/lib/hearth-spike`, in `fcnest`. The Ubuntu image is `ubuntu3` (CI rootfs, 3 GiB), and the machine is `ubu2` (172.30.0.6, 2 vCPUs, 1.5 GiB RAM).
- **The gateway** listens on the machine's host address, 172.30.0.5, ports 8790 (gateway) and 4318 (OTLP). It answers Anthropic Messages and OpenAI Responses with scripted replies, and records every request. Credentials are recorded only as length + sha256.
- **The CLIs, verified against published checksums:**
  - `claude-code-linux-arm64-2.1.302.tgz` from registry.npmjs.org: the npm sha512 integrity matched. The glibc binary is 285 MB.
  - `codex-aarch64-unknown-linux-musl.tar.gz` (rust-v0.163.0): its sha256 matched GitHub's asset digest. The binary is static, 258 MB. The `.sigstore` bundle was downloaded but **not** verified, since no verifier is installed.
- **Guest configuration:**
  - `/etc/claude-code/managed-settings.json`, written by `claude-managed.py`;
  - `/etc/codex/requirements.toml` and `/etc/codex/managed_config.toml`, written by `codex-config.sh`;
  - a stand-in `hearth-token` that prints a fake EdDSA JWT and logs each run.

## Findings so far

**hearth-host (two bugs, not fixed here):**
1. `machine create --disk-gib N` fails with `e2fsck: No such file or directory` on `/dev/zvol/...`. The zvol device node does not exist yet when the resize runs.
2. A failed `machine create` leaves its dataset behind. The next create with that name fails with "dataset already exists but has no machine record".

**The Ubuntu CI guest:**
- kernel 6.1.188, with `/dev/vsock` present;
- `python3`, `socat` and `curl` installed;
- no `git` and no `node`.

**Claude Code 2.1.302 behind the gateway (confirmed live):**
- **Requests.**
  - It sends `HEAD /api/hello` (user agent `Bun/1.4.4`), then `POST /v1/messages?beta=true` with SSE.
  - The default model is `claude-opus-5-5`.
  - Plain prompts never called `count_tokens`.
- **Headers.**
  - `x-claude-code-session-id` is sent.
  - **`x-client-request-id` is not sent** through a custom base URL, so AS-D1's join uses `request_id`.
  - The grant goes in **both** `Authorization` and `x-api-key` (186 characters each).
  - Also sent: `anthropic-version`, `anthropic-beta`, `anthropic-dangerous-direct-browser-access`, `x-app` and `x-stainless-*`.
- **The OTel join works:**
  - `api_request.request_id` equals the gateway's `request-id` response header (`req_spike_13`);
  - `session.id` equals `x-claude-code-session-id`.
  - Prompts arrive as `<REDACTED>` by default.
  - `cost_usd` and `cost_usd_micros` come from the CLI's own price table: a cross-check only.
- **Events seen:** `user_prompt`, `api_request`, `assistant_response`, `managed_settings_resolved` (`sources: file`, `first-wins`) and `plugin_loaded`.
- **Metrics seen:** `session.count`, `token.usage`, `cost.usage` and `active_time.total`.
- **Lock-down.**
  - With `DISABLE_TELEMETRY=1` and `CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC=1`, there were **zero** attempts to reach `api.anthropic.com`, and Hearth's OTel export **still works**.
  - Without them, the CLI keeps trying (and failing, `EAI_AGAIN`): Anthropic's first-party event logging, the BigQuery metrics opt-out check, and the MCP registry fetch.
- **The OTel flush at exit** times out at the default 2000 ms on this CPU-starved VM, losing data. Set `CLAUDE_CODE_OTEL_SHUTDOWN_TIMEOUT_MS`; even at 15000, one "Export took longer than … timed out" remained.
- **Tool search is disabled** behind a non-first-party base URL unless `ENABLE_TOOL_SEARCH` is set. **claude.ai connectors are disabled** because API-key auth takes precedence.
- **Speed in nested virtualization:** `claude -p` took 22 to 110 s of wall time, using 30 to 94 s of CPU; `claude --version` takes 0.29 s. Not representative of bare metal.
- **Probe gotcha:** `--debug` takes an optional filter argument, so `claude -p --debug "prompt"` swallows the prompt. Put `--debug` last.

## Not done yet

1. **Running when stopped:** the Claude Code probes `cc-tool`, `cc-401`, `cc-429`, `cc-override` (a shell `ANTHROPIC_BASE_URL`) and `cc-oauth` (a stray `CLAUDE_CODE_OAUTH_TOKEN`). Their rows land in `probes.jsonl`.
2. **All the Codex probes:**
   - a plain prompt;
   - a tool call, and sandbox behaviour;
   - 401 and the auth command;
   - the 429;
   - `-c model_provider=openai` against the managed pin;
   - `allowed_login_methods` with no credentials;
   - headers (`session-id`, `thread-id`) and zstd;
   - `GET /models`.
3. **NixOS:** whether Claude Code's glibc binary runs through the Nix store loader, and Codex as a static binary.
4. **The vsock device test:** a manual Firecracker boot with `PUT /vsock`, and a guest-to-host round trip through socat.
5. **Fixtures:** redacted copies of the recordings, for piece 3's tests.
6. **Clean-up:**
   - stop and delete the spike machines;
   - `zpool destroy hearthspike` and remove `/var/lib/hearthspike.img` and `/var/lib/hearth-spike`;
   - `sudo fstrim /`, then `limactl stop fcnest`.
