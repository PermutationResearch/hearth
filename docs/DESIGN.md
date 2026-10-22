# Hearth: self-hosted persistent dev machines with a durable agent (design draft)

Status: **design only, nothing built.** Written 2026-10-16.

Current contract: [Hearth architecture, authority and evidence requirements](ARCHITECTURE.md), agreed 2026-10-19. The status above describes this original draft, not the current implementation. The contract governs its storage/identity/protocol boundaries and physical-infrastructure acceptance order; later component evidence must be read with its recorded scope.
"Hearth" is a working codename; rename freely. Do not ship it as "Overalls", which is an existing commercial product this design is modelled on.

Evidence: three read-only research passes on 2026-10-16 (external docs; Company OS `origin/main` 0ea602b6d). External facts came through a summarizing fetch tool. Anything marked **UNVERIFIED** was not confirmed from a primary source.

## 0. Where this lives

The positioning memo adopted today (`claudedocs/2026-10-16-company-os-positioning-and-focus.md` §5) says no Firecracker or persistent workspaces **inside Company OS**. This design keeps to that. Hearth is a **separate repository**, licensed since 2026-10-22 under the MIT License with an OpenAI/Anthropic rider ([LICENSE](../LICENSE)). It lifts Company OS's tenant-free leaf crates and services as copies or vendored crates, and does not take on the Company OS Postgres governance layer. Company OS does not depend on Hearth.

## 1. What it does

- **Machines.** Every machine is a persistent microVM running NixOS, Ubuntu or Windows. It keeps its disk, name and address through stop, start, resize, clone and move.
- **Built-in agent.** Start a thread on any machine from the browser or the CLI. It keeps running after you close your laptop, and wakes the machine if it was stopped.
- **Claude Code and Codex** are pre-installed. No API key is on the machine, and every token is metered.
- **One-click repos.** Open a repo, branch or PR in a fresh machine, share it with coworkers, and work from the browser, SSH, VS Code or the CLI.
- **Hosts in every region.**
- **Protocol.** Speaks the Agent Host Protocol (AHP) to clients.
- **Agent tuning.** System prompt, tools and recursion (threads spawning threads on cloned machines) are versioned data.
- **Constraints:** OSS only, self-hosted, sovereign. No managed cloud dependency on the critical path.

## 2. Hard facts that shape the design

| Fact | Consequence | Source |
|---|---|---|
| Firecracker's documented guests are Linux and OSv. Windows is out of scope. | Windows needs **Cloud Hypervisor** (UEFI `CLOUDHV.fd`, VirtIO driver ISO, `kvm_hyperv=on`, no VGA, so RDP/SSH only). | firecracker FAQ.md; cloud-hypervisor docs/windows.md |
| Firecracker `/machine-config` is pre-boot only. Memory hotplug (virtio-mem) exists, but not on restored snapshots. | Resize = stop, reconfigure, boot. Live resize is not a Firecracker feature. | firecracker swagger; docs/memory-hotplug.md |
| A Firecracker memory snapshot restores only on the same Firecracker version, host kernel and CPU model. | "Move" is a **disk** move with a cold boot. A memory snapshot is a same-host cache with cold-boot fallback (Fly.io's stance). | docs/snapshotting/versioning.md |
| Firecracker takes raw block devices or files only, no qcow2. Disks are the caller's job. | Clone and move come from the host volume manager. | OpenNebula Firecracker driver docs |
| Firecracker needs Linux + KVM. | Nothing here runs on the Mac. A Linux host is required to build or verify anything (§9). | — |
| Claude Code honours `ANTHROPIC_BASE_URL` + `apiKeyHelper` (or `ANTHROPIC_AUTH_TOKEN`). Managed settings `allowedProviders: ["customEndpoint"]` pin it to the gateway. | Keyless Claude Code is supported by the vendor. | code.claude.com/docs/en/llm-gateway-connect |
| Codex `~/.codex/config.toml` `[model_providers.<id>]` takes `base_url`, `wire_api = "responses"` and `[...auth] command` for short-lived tokens. Project-local config cannot set providers. | Keyless Codex is supported. Write the provider into the home config at image build time. | learn.chatgpt.com config-advanced |
| AHP: JSON-RPC 2.0 over WebSocket. The host owns session state (`serverSeq`) and `reconnect` replays missed actions. Approvals go through `chat/toolCallConfirmed`. MIT, with Rust crates `ahp`, `ahp-types`, `ahp-ws`. A host speaks AHP to clients and ACP to agents. | The control plane is an AHP host. In-VM agents (Claude Code, Codex) attach over ACP. | microsoft.github.io/agent-host-protocol |
| omp-optchat has **no license**. | Reuse the idea only. Our own OptChat ports (Company OS) are ours to lift. | GitHub API, license `null` |
| Scion is server-side source control (BLAKE3 objects, CockroachDB + S3, two days old), not a reproducible-graph tool. MXC is an in-process sandbox SDK (bubblewrap/lxc/seatbelt) and never mentions Firecracker. | Neither is on the MVP path. Scion is a later option for fast checkout hydration. MXC is a later option for an inner sandbox in the guest. | repo READMEs |

## 3. Decisions

### D1. VMM: one `Vmm` trait, Firecracker for Linux, Cloud Hypervisor for Windows

**Decided 2026-10-16 by the owner:** Firecracker for NixOS and Ubuntu; Cloud Hypervisor only for Windows. Slice 1 targets Firecracker only. The alternative below is kept for the record.

Firecracker is what you asked for, and it is the best-trodden path for Linux microVM snapshots (E2B, Fly). Windows forces Cloud Hypervisor. Both are rust-vmm, Apache-2.0 (Cloud Hypervisor also BSD-3), and driven over a local REST socket, so one trait covers both.

**Open alternative, your call:** run **Cloud Hypervisor for everything**. That gives one VMM, live CPU/memory/disk hotplug for resize, virtiofs, and (from my knowledge, **UNVERIFIED** this session) built-in live migration between hosts (`ch-remote send-migration`). The cost is a larger device model than Firecracker and less snapshot-ecosystem prior art. For long-lived machines rather than throwaway sandboxes, Cloud Hypervisor's features matter more than Firecracker's boot time. The MVP is written against the trait so the choice stays reversible.

### D2. Storage: one ZFS zvol per machine

| Operation | ZFS mechanism |
|---|---|
| Disk persists | zvol lives on the host pool; the VM gets `/dev/zvol/...` as a raw block device |
| Clone | `zfs snapshot` + `zfs clone`: instant, copy-on-write |
| Resize disk | `zfs set volsize`, then `growpart`/`resize2fs` in the guest on next boot (cloud-init / NixOS `autoResize`) |
| Move | `zfs send` incremental streams while running, a final small incremental after stop, cold boot on the target |
| Thread checkpoint | a zvol snapshot tagged with the thread journal sequence (§3 D6) |
| Template / prebuild | golden zvol per (OS, repo) that new machines clone from |

ZFS is OSS (CDDL) and first-class on NixOS hosts. LVM-thin is the fallback if CDDL is a problem. Firecracker docs cover none of this, so the zvol approach is design-grade until slice 1 proves it.

### D3. Name and address: host-side mesh, nothing in the guest

The address must survive a move and must work on Windows without a proprietary client. (Tailscale's Windows GUI is closed source; the research flagged this.)

- Each **host** joins a **Headscale** (BSD-3) tailnet as a subnet router.
- Each **machine** gets a fixed private IP from the control plane, handed out by the host's DHCP keyed on machine ID. The host advertises that `/32`.
- **Move** = the new host advertises the `/32` and the old host withdraws it. The guest never notices.
- **Name** = `<machine>.<team>.<your-domain>` in the control plane's DNS (Headscale MagicDNS or a small authoritative server).
- People reach machines through the same tailnet (official OSS `tailscale` CLI on Linux) or through the control plane's SSH/HTTPS gateway.

### D4. Wake on demand: one activator for people and agents

- An **activator** in the control plane fronts SSH, HTTPS (browser IDE) and the agent's tool dispatch.
- If a machine is stopped, it asks the machine's host to start it, holds the connection until the guest port answers, then forwards.
- **Idle policy:** stop after N minutes with no session and no running thread. Take a memory snapshot as a same-host fast-resume cache; cold boot is the fallback, never an error.
- The thread scheduler calls the same `ensure_running(machine)` before every tool call. That is how a thread keeps working with your laptop closed.

### D5. The agent: threads live in the control plane, tools run in the VM

- **A thread is an append-only journal in the control plane, not in the VM.** The machine can be stopped while the thread waits on a model call or on you.
- **Tool calls run inside the machine** through an exec daemon on vsock: no shell interposition, cleared environment, process group per call. The daemon is lifted from Company OS `company-os-remote-execd`.
- **Context** uses OptChat: a durable log, a binary summary tree, a fixed-byte view per turn and `zoom`/`date` tools, laid out so the prompt-cache prefix stays stable.
- **Built on the Company OS Rust agent chain.** It is Postgres-free, has a session kernel with `rewind`/`fork_at`, Anthropic/OpenAI codecs, an MCP host and a sans-IO ACP server.
- **Three agent kinds behind one AHP host:**
  - the built-in agent;
  - Claude Code in the VM, over ACP;
  - Codex in the VM, over ACP.

  Browser, CLI and IDE all attach to the same thread and resume with `reconnect`.

### D6. Time travel = journal sequence + disk snapshot

This takes the Antithesis idea (rewind to any moment, branch, run a command, discard) without its deterministic simulator.

- At each tool-call boundary that wrote state, record a checkpoint: `(thread_id, journal_seq, zvol_snapshot)`.
- **Fork from step N:**
  - `zfs clone` the snapshot into a new machine;
  - `fork_at(N)` the journal;
  - start a new thread on the clone.
- **Probe:** clone, run one command, report, destroy. The original thread is untouched.

Be honest in the UI: this restores **disk state** (and memory state on the same host). It is **not** deterministic replay of execution.

### D7. Recursion (Orbs) and tuning are versioned data

- **Fan-out.** A thread may spawn child threads on clones of its machine, for example to try N approaches.
- **Winner selection.** The parent picks a winner with Company OS `run_fork` semantics: atomic, at most once, losers archived and never deleted.
- **Limits.** Depth and fan-out caps, plus a token budget charged against the parent's budget at the gateway.
- **Agent profiles** (system prompt fragments, tool allowlist, model routing, recursion limits) are data:
  - Profiles are expressions in the lifted **Lisp world kernel**: pure, fuel-bounded, with no I/O.
  - Each profile carries worked examples. The kernel checks them before a profile can be activated.
  - Each thread records the digest of the profile it ran under, so a run is reproducible and can be compared against another profile.
- **Self-modification** by the agent is a proposal. A person activates it, pinned by digest. This is the Pi Durable self-update pattern.

#### Offline harness optimization: binding requirements, integration deferred

Harness² or a similar optimizer does not replace Hearth's machines, identity,
permissions, execution, history or metering. The built-in system prompt
(`crates/hearth-control/src/threads/mod.rs`, `SYSTEM`) and tool descriptions
(`crates/hearth-control/src/tools.rs`) remain compiled Rust constants. No optimizer,
evaluation runner or promotion path is implemented. Integration requires a
separately approved plan; this decision adds no dependency or runtime configuration.

**Priority reaffirmed 2026-10-18.** Auto evals and a Braintrust-style CLI may
join the offline improvement loop later; their integration remains deferred under
this decision. Firecracker isolation, per-person certificates, the ledger and
real-stack smoke tests stay first. Evaluation tooling does not replace or relax
any of these foundations or their acceptance gates.

Any future integration must obey all of the following:

- **Isolation.** Run evaluation offline, outside production, in a separate
  environment with no production credentials or authority. Do not inherit
  production keys, tokens, authentication sockets, state mounts, database access
  or host-control channels. Use synthetic or explicitly sanitized fixtures. Any
  required model access uses a separate, explicitly authorized evaluation
  identity, never a production thread's credentials or privileges.
- **Proposal surface.** Proposals may change only prompt text and descriptive
  tool guidance. They may not change tool availability, schemas, execution
  handlers, approval classifications, executable hooks, scripts or plugins.
  The broader profile fields above are not an optimizer-editable surface.
- **Protected invariants.** Authorization, person/account attribution, credential
  handling, grant issuance, ledger and budget rules, auditing, isolation,
  recovery, and completion/artifact verification remain outside the optimizer's
  reach. An uncertain tool call is never automatically re-run. Prompt changes
  cannot confer authority or declare unverified work complete.
- **Independent evidence.** Freeze the baseline, candidate, evaluator and
  acceptance criteria before evaluation. Run held-out tasks not exposed to the
  optimizer, using graders and invariant checks it cannot modify. Promotion
  requires independently checked evidence of improvement against the baseline
  and no security regressions. The optimizer's own score, narrative or assessment
  is not acceptance evidence; worked examples used during tuning are not held-out.
- **Reviewed promotion.** A person reviews the allowed text changes and the
  independent evidence before activation. Bind evidence to the exact baseline
  and candidate digests, evaluator revision and held-out set; changing any of
  them invalidates the previous promotion decision. The optimizer cannot
  activate itself or write production configuration.
- **Honest status.** These are mandatory design constraints, not implemented
  runtime protections. Keep integration deferred until its separately approved
  implementation demonstrates both permitted and rejected isolation, proposal
  and promotion paths.

### D8. Keyless models and the token ledger

- The **model gateway** in the control plane is the only holder of provider keys.
- It speaks the Anthropic Messages API and the OpenAI Responses and Chat APIs.
- For sovereignty it also routes to **self-hosted models**: vLLM, llama.cpp or Ollama behind an OpenAI-compatible API.
- **Machine side.** The image's managed settings set:
  - `ANTHROPIC_BASE_URL`, plus an `apiKeyHelper` that fetches a 5-minute token from the host metadata service over vsock;
  - for Codex, `[model_providers.hearth]` with `auth.command` pointing at the same helper.
  - The token is an Ed25519-signed grant (lifted `company-os-run-capability`) scoped to (user, machine, thread) and an expiry. A leaked token dies in minutes and works only against the gateway.
- **Ledger.** One row per request: user, machine, thread, model, input/output/cache tokens, cost from a price table. Per-user and per-team budgets are enforced before forwarding. Counting uses the lifted `TokenCounter`. Provider-reported usage is the source of truth.
- **Policy line.** Use **API keys or self-hosted models only.** Pooling one Claude or ChatGPT *subscription* login across a team through a gateway is outside those products' terms (see memory: Anthropic intermediation policy). The gateway must refuse to be configured that way.

### D9. Git without credentials on the machine

- **Forges.** Forgejo/Gitea first-class (self-hosted), GitHub/GitLab through an App or OAuth.
- **Credential helper.** The machine's git credential helper asks the metadata service for a short-lived, repo-scoped token. Nothing long-lived lands on the disk, which persists.
- **Open repo/branch/PR:**
  - clone the (OS, repo) prebuild zvol;
  - check out the ref;
  - warm the Nix devshell;
  - name the machine after the ref.
- **Prebuilds** refresh on push to the default branch.

### D10. Declarative everything

| Thing | Declared as |
|---|---|
| Host | a NixOS module + flake. Port the structure of Company OS `templates/company-os-deployment/` (module, NixOS VM test, image outputs). |
| NixOS guest image | a flake output, built as a raw image. microvm.nix (MIT) supports Firecracker and Cloud Hypervisor, but its read-only-store + overlay model differs from a mutable pet disk, so use it for templates, not for the machine disk itself. |
| Ubuntu guest | upstream cloud image + cloud-init, optional Nix |
| Windows guest | a prepared image with VirtIO drivers, OpenSSH, cloudbase-init. Install once under QEMU/OVMF per the Cloud Hypervisor doc. |
| Repo environment | the repo's own `flake.nix` / `devenv.nix` if it has one (ghuntley/nix: one definition for laptop, CI and agent) |
| Machine | `hearth.toml` (OS, size, region, template, repo ref) |
| Agent profile | Lisp world expressions (D7) |

### D11. Access and sharing

- **Browser:**
  - openvscode-server (MIT) in Linux guests, proxied through the activator;
  - a web terminal on the exec daemon's PTY (lift `hsm-session-mux`);
  - Apache Guacamole (Apache-2.0) for Windows RDP.
- **SSH and VS Code Remote-SSH:**
  - the control plane's SSH gateway issues short-lived SSH certificates after OIDC login;
  - no static keys are copied into machines.
- **Identity:** any self-hosted OIDC provider (Kanidm, Authentik, Keycloak).
- **Sharing:** a per-machine ACL (owner, editor, viewer). A viewer can watch threads (AHP subscribe) but cannot run tools.
- **CLI first** (ghuntley/tier): `hearth --help` is written and measured so a model finishes tasks in the fewest calls.

### D12. Regions

- Every host carries a region label. Placement picks the region nearest the requester unless one is specified.
- **MVP:** one control plane; hosts in any region join the mesh.
- **Later:** a control plane per region with the machine registry replicated. Defer until a second region exists.

## 4. Architecture

```text
 Browser / CLI / VS Code / IDE (AHP over WebSocket)        SSH / HTTPS
            │                                                  │
            ▼                                                  ▼
 ┌──────────────────────── hearth-control (Rust, Postgres) ─────────────────────┐
 │ AHP host ── thread scheduler ── agent chain (built-in agent, OptChat memory)  │
 │    │              │                       │                                    │
 │    │        ensure_running()       model gateway ── token ledger ── budgets     │
 │    │              │                (API keys / self-hosted models only)        │
 │ machine registry ─ placement ─ activator (SSH/HTTPS/tool wake) ─ SSH cert CA  │
 │ profiles (Lisp kernel) ─ checkpoints (seq ↔ zvol snap) ─ forge broker ─ OIDC   │
 └───────────────┬───────────────────────────────────────────────────────────────┘
                 │ mTLS gRPC/HTTP over Headscale tailnet
     ┌───────────┴──────────────┐            ┌──────────────────────┐
     ▼                          ▼            ▼                      ▼
 hearth-hostd (region A)                 hearth-hostd (region B)   ...
  ZFS pool: zvol per machine, snapshots, send/recv
  Firecracker (NixOS, Ubuntu) │ Cloud Hypervisor (Windows)
  TAP + DHCP (fixed IP per machine), advertises /32 routes
  vsock: metadata service (tokens), exec daemon, ACP to Claude Code / Codex
```

## 5. What to lift from Company OS

All paths are on Company OS `origin/main`. "Lift" means copy into the new repo with its tests, and drop Company OS coupling where noted.

| Rank | Component | Path | Use in Hearth | Effort |
|---|---|---|---|---|
| 1 | Rust agent chain | `crates/hsm-agent-{core,runtime,tools,transport,provider-http,cli}`, `hsm-agent-context` | Built-in agent loop, session kernel `rewind`/`fork_at`, MCP host, ACP server (`hsm-agent-cli/src/acp.rs`), `TokenCounter` | Easy–medium. No Postgres, no tenancy. |
| 2 | OptChat | JS reference `services/companyos-durable/memory-core.mjs`; Rust core `src/company_os/chat_memory.rs`; contract `docs/company-os/optchat.v1.json` + conformance vectors | Thread context. Port the Rust core. Since Company OS `c91da3914` (2026-10-15) its ranking, batching and byte counting match the JS reference and replay the conformance fixture; the earlier divergence that defeated the prompt cache is fixed. Two gaps remain: it re-folds the view from message 0 on every load instead of persisting it, and it renders unbuilt summaries as cuts, which changes bytes later. Close both, write our own compressor prompts (the gist's have no recorded licence), and gate the port on the conformance vectors. See [plans/slice-threads.md](plans/slice-threads.md) T-D3. | Medium |
| 3 | Lisp world kernel | `crates/company-os-world` (kernel only; deps serde, serde_json, sha2) | Agent profiles and routing rules as checked, versioned data | Easy. Skip `world_http` and repairs. |
| 4 | Signed grants | `crates/company-os-run-capability` | Machine/thread-scoped gateway and git tokens; exec daemon request auth | Easy |
| 5 | Exec daemon + PTY | `crates/company-os-remote-exec` (provider trait, protocol, `company-os-remote-execd`; drop `executor.rs`), `hsm-session-mux`, `crates/companyos-device` `pty.rs`/`terminal.rs`/`harness_runtime.rs` | In-VM tool execution, web terminal, keyless env setup for Claude Code/Codex | Medium |
| 6 | Durable runtime ideas | `services/companyos-durable` (Node; subagents, per-subagent git worktrees, session export/import), `services/companyos-pi-durable` self-update + approval pause | Patterns for subagents, transfer, approval-gated self-update | Ideas only |
| 7 | Fork winner semantics | `src/company_os/run_fork.rs` | Fan-out winner: atomic, at most once, losers archived | Ideas only (Postgres-bound) |
| 8 | Gateway seed | `services/company-os-credential-gateway/server.mjs`; pricing/quota logic in `src/company_os/model_gateway.rs`, `spend.rs` | Request hygiene, streaming limits, price-table and quota design. Rewrite in Rust with Anthropic + OpenAI routes and metering. | Ideas + rewrite |
| 9 | NixOS deployment template | `templates/company-os-deployment/` | Structure for the host module and NixOS VM test | Ideas only |

**Not lifted:**
- The Company OS tenancy, approvals ledger and receipts on Postgres. Hearth needs plain per-team RBAC, not the governance kernel.
- The VCS broker. It is macOS-hardened and Postgres-bound. Hearth's VMs already isolate, so a token-minting credential helper is enough.

Gaps nothing in Company OS covers:
- a VM orchestrator;
- an inbound Anthropic-compatible metering proxy;
- a PR opener.

## 6. MVP slices

One slice at a time, each done when its tests pass and every new guard has a red proof (remove the guard and the test fails).

1. **One host, one Linux machine.** *Status 2026-10-16: done.* Tests: 19 unit tests, with red proofs for the resize, shrink, clone, promote, symlink-safety, mount-option and ext4-size guards. Smoke: `scripts/smoke-slice1.sh` passes on Firecracker v1.17.0 + ZFS 2.2.2 in a nested Lima VM (aarch64), covering:
   - Ubuntu: stop/start persistence, fixed address, stopped resize, clone identity and divergence, crash reconcile, delete with promotion;
   - NixOS 26.05 from `images/nixos` (no initrd, CI kernel): boot, store registration, filesystem growth, persistence, clone identity, no failed units.

   Not covered: x86_64. Its CI kernel hash was pinned from a download, but the x86_64 rootfs was never built or booted. A NixOS-built kernel is also not covered.
   Original scope: `hearth-hostd` drives Firecracker on a ZFS zvol: create, start, stop, resize (stopped), clone, delete; Ubuntu and NixOS images; fixed IP; SSH in. Proof: a file written before stop is there after start, resize and clone; the clone diverges independently.
2. **Control plane + CLI.** *Status 2026-10-16: done.* See [plans/slice-2-control-plane.md](plans/slice-2-control-plane.md). Delivered: OIDC sign-in, a Postgres registry with one `authorize()`, append-only audit, five-minute SSH certificates, and a WebSocket tunnel with wake-on-connect and idle stop. `scripts/smoke-slice2.sh` passes 30 end-to-end checks, and 77 tests pass.
   Original scope: Postgres registry, names, OIDC login, SSH certificate gateway, activator wake-on-SSH. Proof: `ssh <machine>` on a stopped machine boots it and connects.
3. **Keyless models + ledger.** Gateway (Anthropic + OpenAI Responses + a self-hosted OpenAI-compatible model), vsock token helper, Claude Code and Codex pre-installed with managed settings. Proof: both CLIs work on the machine; `grep -r` of the disk finds no provider key; every request has a ledger row; an exhausted budget refuses.
   *Plan proposed 2026-10-17: [plans/slice-3-keyless-models.md](plans/slice-3-keyless-models.md); K-D1 decided (B: a Unix account per person); K-D2 to K-D7 approved; not built.*
   Recording what people's own Claude Code and Codex sessions do (gateway ledger plus the CLIs' built-in OpenTelemetry; agent-trace compared and not adopted) is planned in [plans/agent-sessions.md](plans/agent-sessions.md) and is built as part of this slice (*decisions AS-D1 to AS-D4 and the order approved 2026-10-17; not built*).
4. **Threads.** *Plan approved 2026-10-17: [plans/slice-threads.md](plans/slice-threads.md); built before slice 3 (T-D1). Piece 0 done.* Built-in agent on the Rust chain + OptChat, AHP host, minimal web UI, wake for tool calls, idle stop. Proof: start a thread, close the client, the machine stops while the thread waits, the thread wakes it for its next tool call, and the client `reconnect`s to a complete history.
5. **Repos and sharing.** Forgejo + GitHub credential helper, open repo/branch/PR into a fresh machine from a prebuild, machine ACL, openvscode-server in the browser.
6. **Time travel + Orbs.** Checkpoints, fork-from-step, probe, fan-out with winner selection, profiles in the Lisp kernel.
7. **Windows, move, regions.** Cloud Hypervisor backend, `zfs send` move with route handover, a second region.

### Console (web frontend): after slice 2

Owner request, 2026-10-16: a web console with two areas. Reference screenshots were shared (a dashboard home, a codebase churn treemap, AI-usage charts, a bots/groups list with @-mentions). They are references for layout, not assets to copy.

The console needs an API, and `hearth-host` is a per-host CLI. So the console starts after **slice 2** (control plane). Each page goes live when the slice that produces its data lands. Until then the page is absent, not mocked.

**Workspace (control room)**

| Page | Shows | Data source | Live from |
|---|---|---|---|
| Overview | Prompt box ("what should your agents work on?" with repo, machine, worktree and agent pickers); working now; machines with CPU/mem/disk; running services and ports; pull requests waiting on you; CI failures; git activity; recent areas | control plane + host metrics + forge | slice 2 (machines), 4 (threads), 5 (PRs, CI) |
| Threads | Every thread, its machine, status, cost; open one to watch it live (AHP subscribe) and steer | AHP host | slice 4 |
| Machines | List, create, start/stop, resize, clone, delete; per-machine services, ports and serial log | control plane → hostd | slice 2 |
| Integrations | Forges (Forgejo, GitHub, GitLab), model providers and self-hosted models, OIDC | control plane | slices 3, 5 |
| Git worktrees | Repo → branch/PR → machine map; open a ref in a fresh machine; prebuild state | forge broker | slice 5 |
| Bots → Teammates | Long-lived named agents (profile + machine + schedule), groups of agents, `@handle` mentions in threads. Teammates (handle, home machine, brief, memory, inbox, routines) are built: [plans/teammates.md](plans/teammates.md); groups and mentions are later | threads | done for teammates; groups later |
| Teams | Members, roles, machine ACLs, shared machines | control plane RBAC | slice 2 |
| AI usage | Tokens and cost by person, machine, thread, model; model share over time; activity heatmap; harness scorecard (turns, median and p90 turn time, interrupts, subagent use, cached-input share) for the built-in agent, Claude Code and Codex | gateway ledger | slice 3 |

**Account**

| Page | Shows | Live from |
|---|---|---|
| Security | Sessions, devices, OIDC identity, audit of sign-ins | slice 2 |
| SSH keys | Your public keys, short-lived certificates issued, revoke | slice 2 |
| Browser extension | Pair and revoke the extension that opens repos/PRs in a machine from the forge page | after slice 5 |
| Field notes | Personal notes the agent can read as context, scoped to you | slice 4 |
| HLDD | High-level design documents attached to a repo or workspace, readable by agents. **My reading of "HLDD"; confirm before building.** | slice 4 |

Codebase map (churn treemap, hottest files): a thread can produce it as an artifact from git history. It is not a fixed page.

Stack and serving: decided when the console starts. The default proposal is a static SPA served by the control plane, talking to its HTTP API plus AHP over WebSocket, with no separate Node server, to stay self-hostable as one binary plus Postgres.

The first console slice (C1, over what slice 2 built) is planned in [plans/console-c1.md](plans/console-c1.md).

## 7. Risks

| Risk | Response |
|---|---|
| Scope: this is a product the size of Coder or Gitpod plus Amp. | Ship slices 1–4 before anything else. Slices 5–7 wait on real use of 1–4. |
| Persistent disks carry state between threads (and between people on a shared machine). | Threads on a shared machine are visible to every editor. No credentials on disk (D8, D9). Fork into a clone for isolation. |
| Snapshot portability. | Memory snapshots are a same-host cache only. Moves are cold. Never promise "move without reboot" on Firecracker. |
| Gateway drift: Claude Code and Codex add API features. | Pass through unknown fields and `anthropic-beta` headers. Pin client versions in the image and run a canary per image build. |
| Windows licensing and guest tooling. | Bring-your-own Windows license. Windows is slice 7, not MVP. |

## 8. Licenses of what this depends on

Firecracker Apache-2.0 · Cloud Hypervisor Apache-2.0/BSD-3 · AHP MIT · Headscale BSD-3 · Tailscale CLI BSD-3 (Windows/macOS GUIs proprietary; not required here) · microvm.nix MIT · openvscode-server MIT · Guacamole Apache-2.0 · ZFS CDDL · lifted Company OS code is yours. Pele (Mermaid to SVG in the console) MIT. omp-optchat has no license: ideas only.

## 9. Needs from you before slice 1

1. **A Linux host with KVM** for real use: bare metal or a VPS with nested virtualization; ZFS-capable. For development, this Mac works (below).

### Dev host on this Mac: verified 2026-10-16

Setup:
- Apple M4, macOS 26.5.1, Lima 2.2.0.
- Lima VM `fcnest`: `--vm-type=vz --nested-virt`, Ubuntu 24.04 arm64, 4 vCPU, 4 GiB RAM, 12 GiB sparse disk, `--plain` (no host mounts).
- Inside it, `/dev/kvm` exists and KVM reports a GICv3 CPU interface.
- Firecracker **v1.17.0** aarch64 (official release), guest kernel 6.1.188, and the Ubuntu 24.04 rootfs from Firecracker's CI bucket (`firecracker-ci/20261014-be8fe2826184-0/aarch64/`), converted to a 1 GiB ext4 disk.
- The guest gets a systemd probe that appends a line to `/var/lib/hearth-boots`, prints the count, and powers off.

| Test | Result |
|---|---|
| Boot, stop, boot again (disk A) | `HEARTH_BOOTS=1`, then `2`: the disk persisted across stop/start |
| Clone (sparse copy of A to B), boot B twice, then A again | B: `3`, `4`; A: `3`. The clone diverged independently. |
| Resize while stopped: disk 1→2 GiB (`truncate` + `resize2fs`), 2→4 vCPU, 512→1024 MiB | Guest saw 4 CPUs and ~1 GiB; ext4 block count 524288 × 4 KiB = 2 GiB; probe count `4` (data kept) |
| Timing (nested) | kernel to `/sbin/init` ≈ 1.9–2.1 s; full Ubuntu systemd boot to probe ≈ 9 s; whole run 10.6–12.4 s |

Not tested yet:
- TAP networking.
- Jailer.
- Memory snapshots.
- ZFS zvols. This test used a plain file copy, not `zfs clone`.
- Cloud Hypervisor.

Limits of this setup:
- Everything is **aarch64**. Kernels, images and snapshots built here will not run on x86_64 production hosts, so image builds must be per-architecture from day one.
- Nested-virt timings are not representative of bare metal.
- The Lima VM takes 4 GiB of this Mac's 16 GiB of RAM while running.
- Root disk free space went from 9.2 GiB to about 5.4 GiB. Stop the VM when it is not in use (`limactl stop fcnest`), and move `LIMA_HOME` to an APFS volume before growing it. LaCie is exFAT, which is a poor fit for VM disks.
2. **Where the repo lives** (new repo name, forge).
3. ~~D1~~ decided: Firecracker for Linux, Cloud Hypervisor for Windows.
