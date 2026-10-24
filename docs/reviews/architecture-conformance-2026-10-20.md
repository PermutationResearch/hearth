# Hearth.sh architecture conformance review (2026-10-20)

## Superseding working-tree repair note

This dated review describes its original candidate, not the later working tree.
For repairs based on `3e1e62822b08df4b0faad7b9156e4c21f9cc77f9`, use the
[current architecture status](../ARCHITECTURE.md#working-tree-repair-status).
**Prototype:** explicit-grant, pre-startup agent admission, conservative tool replay,
durable work-hold, accounting/audit and host prerequisite repairs are present.
The owner's [2026-10-23 fcnest evidence](../verification/repair-2026-10-23/README.md)
records scoped Linux suites and mutation catches, including the remade role and
certificate proofs. Defect 3 has an explicit-grant source fix.
Defect 2 has a **Prototype** source cutover under the owner's explicit decision to remove guest sudo: no grant API, no human exception to `no_new_privs`, and only fixed operator poweroff authority. Migration 51 quarantines all previously written legacy rosters, not just current sudo grants; only explicit owner re-provisioning with a qualified receipt releases them. Linux human/agent and migration catches have scoped reported evidence; final current-tree coverage and physical-host execution remain open. Human and agent files still share the person's UID; this is not filesystem isolation from that person's own credentials. Existing sessions require an explicit stop, not a claim of instant migration-time revocation.

**Prototype — native prompt finding 6:** later source now constrains and persists
the OptChat view for the existing 60 KiB prompt-body bound, reserves the complete
human request and JSON escaping, and retains final transport refusal. The
[native prompt repair evidence](../verification/repair-2026-10-23/README.md#native-prompt-boundary-repair)
records the pre-fix reproduction and focused checks. The
[combined Linux candidate](../verification/combined-native-2026-10-24/README.md)
now passes workspace/synthetic tests and four guard-removal proofs, including the
actual preparation/persistence transaction and cancellation. Full native execution
and physical composition remain unqualified.

**Production-verified:** none. Historical failed root admission, unqualified
jailer/appliance/vsock composition and missing physical x86_64 evidence are not
cleared by source changes, Nix evaluation or nested Lima tests. Gateway/native
construction by `hearth-control serve` remains **Planned, not implemented**.

Checks the owner's architecture specification ("Hearth.sh — Complete Architecture &
Technical Specification", sections 1–6 and the start of 7, plus the system diagram)
against the working tree on `slice-2/control-plane` at `6c2267a` plus all
uncommitted work. Five read-only reviewers each took one area; the claims that
decide the verdict were then rechecked by hand (gateway wiring, admin
authorization, audit timing, guest sshd configuration, the jailer default).

Runtime evidence from the same day, on aarch64 `fcnest` (a Lima dev VM, not a
physical host): full Rust workspace 878 passed / 0 failed / 29 ignored; strict
workspace Clippy clean; console 190/190 and typecheck clean; backup round trip
16/16; 5/5 replayed regression mutations caught.

Status words: **Built+tested** (code and a test exist), **Built** (code, no
test), **Partial**, **Not built**, **Contradicts** (the code does otherwise).

## Verdict

The core of the spec is built and covered by component tests: the PostgreSQL
control plane, OIDC identity, per-person accounts and 5-minute machine-bound
certificates, durable threads with an append-only journal and OptChat memory,
the model ledger, approvals, uncertain-call recovery, and backups.

It is not complete, and parts of it do not match the spec:

1. **Not booted with current code.** No machine has been started with the
   current host binary. The real Firecracker/ZFS boots on record (10-16, 10-18)
   predate the jailer and the filesystem appliance, which are now mandatory.
   The smoke scripts pass neither, and `fcnest` has no jailer or libguestfs installed.
2. **Built but not wired.** The keyless gateway, gateway accounting and the
   native Codex/Claude runtime are libraries with tests, but `hearth-control
   serve` never constructs them, and native providers are disabled.
3. **Not built:** background compaction, summary provenance, desired-state
   reconciliation, a native mobile app (no Xcode or Android SDK here), push
   notifications, invoices and payments. (Built later the same day: see
   below.)
4. **Security defects** (below), two of them high.

## Built after this review (same day)

Each item has an evidence record with its tests and red mutants. Each is
tested in components and on disposable pools and clusters in `fcnest`, not
on a physical host.

| Was | Now | Evidence |
|---|---|---|
| One DB role, no tamper evidence (defect 5) | Runtime role `hearth_app` or a serving login that owns nothing; audit and journal hash chains with anchors outside the database | [integrity-and-roles](../verification/integrity-and-roles-2026-10-20/README.md) |
| No snapshot policy, replication, PITR or artifact storage | Scheduled snapshots; incremental, resumable, clone-aware off-host replication; WAL archive, base backups, point-in-time restore; append-only off-host copies | [recovery-infrastructure](../verification/recovery-infrastructure-2026-10-20/README.md) |
| No placement, quotas or HA | Capacity-aware placement (spread/pack, cordon, regions, images) and team quotas under locks. Several control-plane instances: `NOTIFY` event relay, cross-instance activity leases and wake/stop locks, shared CA check, graceful lease hand-off | [placement-and-multi-instance](../verification/placement-and-multi-instance-2026-10-20/README.md) |
| No browser terminal or mobile app | Browser terminal (SSH as the person, PTY, resize, cut off on access loss, CSP-safe), installable web app (manifest, narrow service worker) | [terminal-and-app](../verification/terminal-and-app-2026-10-20/README.md) |
| No NixOS host configuration or private network | `deploy/nixos` host, control and network modules (WireGuard or Tailscale), checked by evaluation | [nixos-durable-vsock](../verification/nixos-durable-vsock-2026-10-20/README.md) |
| No pi-durable or vsock | pi-durable references checked as their owner; a vsock device in every boot, a guest SSH listener, and the host route through it | [nixos-durable-vsock](../verification/nixos-durable-vsock-2026-10-20/README.md) |
| No billing | Minute usage samples and monthly statements | [billing](../verification/billing-2026-10-20/README.md) |
| Compaction only at turn start | Opt-in background compaction between turns, lease-free, superseded by any turn, settled on restart | [background-compaction](../verification/background-compaction-2026-10-20/README.md) |
| No summary provenance; memory log not provably derived from the journal | The log is a function of the journal (rebuild, check, audited restore). Each summary stores a digest of its sources and line, its model call and prompt digest. Restart (SIGKILL), interrupted-call and machine stop/start cases pass. The view is sent in 4-line cache blocks | [optchat-journal](../verification/optchat-journal-2026-10-20/README.md) |

## Section by section

| Spec | Status | Notes |
|---|---|---|
| §3 single binary + PostgreSQL | Built+tested | One `hearth-control` binary; several instances may share the database. On SIGTERM it stops its loops, hands its thread leases to other instances and drains. |
| §3.1 PostgreSQL holds people, teams, machines, grants, certificates, threads, OptChat, ledger, approvals, audit | Built+tested | Instance admins live in the config file. |
| §3.1 lifecycle intentions / desired state | **Contradicts** | `machines.state` is a cache of what the host last reported; lifecycle calls are imperative RPCs. |
| §3.1 provider registry entries, credential references | Partial | Immutable per-thread binding snapshots; no registry table; model keys are config file paths. |
| §3.1 billing metadata | Built+tested | Minute usage samples and monthly statements; no invoices or payments. |
| §3.1 append-only enforced in DB and app; restricted permissions; stable ids; integrity verification | Built+tested | Append-only triggers and insert-only code. Runtime role `hearth_app` without UPDATE/DELETE on guarded tables, TRUNCATE or DDL. Hash chains over the audit log and each thread journal, verified in Rust, anchored in backup manifests ([evidence](../verification/integrity-and-roles-2026-10-20/README.md)). The owner can still rewrite; that is detected up to the newest anchor. |
| §3.2 OIDC (Dex) | Built+tested | PKCE, nonce, exact issuer, `email_verified`. Dex itself only in a VM smoke. |
| §3.2 team roles separate from machine roles; a team admin may be a machine viewer | **Contradicts** | Team admins and owners act as machine owners everywhere (`authz.rs`); a grant cannot lower that. |
| §3.2 authorization evaluates person, team, machine, action, scope | Partial | Pure `authorize(subject, action)` with an exhaustive table test; no resource scope; SSH eligibility duplicated in SQL. |
| §3.2 short-lived grants | Partial | Gateway grants ≤300 s, bound to person/thread/run (not wired, see verdict); `machine_grants` are persistent roles. |
| §3.3 certificates ~5 min, bound to person + machine | Built+tested | Principal `<machine>.<login>`. |
| §3.3 validation, revocation, skew, renewal, continued authorization | Partial | sshd enforces validity; Hearth tests issuance, not expired/wrong-CA refusal. No KRL or CA rotation. The tunnel rechecks every second; agent commands are rechecked only at the next call. **See defect 1.** |
| §3.4 per-person accounts, stable UID, no shared account | Built+tested | UIDs from a sequence, never reused; removal locks the account at the next start only; no just-in-time creation. |
| §3.4 agent runs as the person, never root | Built+tested for the built-in agent; **contradicts** with sudo | See defect 2. Native adapters disabled. |
| §4.1 NixOS hosts | Built (evaluated) | `deploy/nixos` host and control modules; 14 evaluation checks. Not built or booted; the dev host is Ubuntu. |
| §4.2 Firecracker isolation + host limits + network policy + restricted devices | Built, unproven on a real host | Jailer, cgroups (memory, pids; no CPU or IO), per-TAP nftables, filesystem appliance: fake-system tests only. |
| §4.3 lifecycle create/start/stop/resize/clone/delete | Built+tested (fake); real boots predate the jailer | One writer per disk on a host; create reconciles a lost reply; no operation ids on host RPCs (a delete retry after a lost reply errors). |
| §4.4 supervisor: authenticated channel, rejects stale/duplicate/mis-scoped, reconciles on restart | Partial | SSH forced command with a pinned host key (built+tested). A per-call CLI, not a daemon; no nonce or epoch; nothing reconciles at host boot. |
| §5.1 ZFS disks survive stop/start; resize; isolated clone | Built+tested (real only before the jailer) | Clones get new identity and principals but copy home directories verbatim. |
| §5.2 pi-durable | Built+tested | References (machine, owner, path, thread), checked as the owner; contents stay on the machine. |
| §5.3 durability guarantees | Partial | Control-plane restart: built+tested in process. Host restart: lazy. Physical host loss: off-host replication, WAL/base backups and append-only off-host copies built and smoke-tested on one host ([guide](../operations/recovery.md)); not run against a second host. |
| §6.1 journal + summary tree + fixed-byte view in PostgreSQL; guest sees only the view | Built+tested | The tree summarizes a capped projection (`thread_memory_log`), not the journal itself. |
| §6.2 summaries record source range, summarizer version, model config, input digest | Built+tested (after this review) | Range from the node's place, `prompt_sha256`, `model_call` (model and cost in the ledger), and a `digest` of sources and line, checked by `hearth-control thread memory check` ([evidence](../verification/optchat-journal-2026-10-20/README.md)). Older nodes have none. |
| §6.2 summaries never delete history; zoom | Built+tested | Zoom returns the capped projection (2,000 chars per tool output). |
| §6.2 background compaction | Built+tested (after this review, opt-in) | `background_compaction = true` builds an idle thread's summaries between turns, storing them only while it stays idle and unchanged. A turn always wins. It is measured with scripted models (no waits, one extra call in the best case) and is off by default ([evidence](../verification/background-compaction-2026-10-20/README.md)). |
| §6.3 measure cache hits, tokens, compaction and total cost | Built+tested | Per call in `model_calls`; compression shown separately. |
| §6.4 return to a thread wakes the machine | Partial | Wake happens at the first machine tool call, not when a person returns. |
| §6.4 no global merged transcript | Partial | Per-thread memory; but any machine viewer reads every person's threads, and there is no project scope. |
| §7 execution and recovery (spec truncated here) | Mostly built+tested | No blind replay of uncertain calls, lease fencing, cancellation, starter-only approvals, budget stops. Activity lease is an in-memory counter. |
| Diagram: keyless gateway to Claude/OpenAI | Built, **not wired** | Model APIs only; no GitHub, Google or other API proxying. Budgets have no setting route and fail closed. |
| Diagram: ACP adapters, AHP | Built, native disabled | ACP is the Agent Client Protocol, not an "adapter control protocol". AHP streams threads; it is not the umbrella for auth and machine control. |
| Diagram: vsock | Built+tested (no boot) | A vsock device in every boot, guest sshd on vsock 22, `hearth-host machine connect`, control-plane `guest_route = "host"`. |
| Diagram: private networking | Built (evaluated) | NixOS network module: WireGuard mesh or Tailscale, host RPC on the private interface only. |
| Diagram: clients | Partial | CLI, web console (phone layout), SSH, VS Code via SSH config, browser terminal, installable web app: built. No native mobile app. |
| Diagram: inside each guest | Partial | Nix and sshd; no coding agents, MCP clients or pi-durable in the image. |
| Diagram: storage and backups | Built+tested (one host) | Encrypted full backups + empty-target restore; scheduled snapshots; incremental, resumable, clone-aware off-host ZFS replication; WAL archive + base backups + point-in-time restore; append-only off-host copies verified at the destination. Smokes 19/16/13/7 on disposable pools and clusters ([evidence](../verification/recovery-infrastructure-2026-10-20/README.md)). No second host yet; `--ssh` paths not run. |
| Diagram: Hearth Cloud | Not built | Host choice is the first enrolled host. |

## Defects found

| # | Severity | Defect | Evidence | Disposition |
|---|---|---|---|---|
| 1 | High | Guest sshd accepts `~/.ssh/authorized_keys` for every account. A person, or an agent running as them, can add a permanent key and bypass 5-minute certificates and revocation. | `hearth-host/src/host.rs` `SSHD_DROPIN`, `images/nixos/guest.nix` set no `AuthorizedKeysFile` | **Fixed**: key logins read root's file only; real sshd accepted the planted key before, refuses it after ([evidence](../verification/ssh-keys-2026-10-20/README.md)) |
| 2 | High | A person with the machine sudo grant gets `NOPASSWD: ALL`; their agent runs as them, so it gets root. ARCHITECTURE.md says no sudo grant may confer authority on an agent. | `hearth-host/src/host/accounts.rs` sudoers line | Owner decision: keep the K-D1 model, or separate agent sessions from sudo |
| 3 | Medium | Team admins/owners are owners of every machine; the spec wants machine roles independent of team roles. | `hearth-control/src/authz.rs` `machine_at_least` | Owner decision (slice 2 design) |
| 4 | Medium | Audit rows for grant, revoke, membership, configure and certificate issue are written after the change commits, on a separate connection, so they can be lost. | `service.rs` `audit()` | **Fixed** for database-only changes (team, membership, configure, grant, revoke, certificates); RED on the original, GREEN after ([evidence](../verification/audit-atomicity-2026-10-20/README.md)) |
| 5 | Medium | One database role; append-only rests on triggers its owner can bypass; no tamper-evidence chain. | migrations, `config.rs` | **Fixed**: runtime role `hearth_app` (or a separate serving login) and audit and journal hash chains with external anchors; 5 mutants red, role suite green ([evidence](../verification/integrity-and-roles-2026-10-20/README.md)) |
| 6 | Medium | The native runner refuses prompts over 60 KiB, but the default view budget is 128,000 bytes, so a long native thread would fail before compacting. Read from code, not executed at this original review. | `threads/native_runtime/runner.rs`, `Limits::default` | Prototype source fix with later reproduction, scoped tests and three red proofs; see the superseding note. Full native integration still open; providers remain disabled. |
| 7 | Medium | No machine started with the current host binary; smokes set neither jailer nor appliance. | `scripts/smoke-*.sh`, `hearth-host` defaults | Open: provision jailer + libguestfs in a test host, or on C02 hardware |
| 8 | Low | Host RPCs carry no operation id; a delete retried after a lost reply errors. | `hearth-host/src/rpc.rs`, `host.rs` | Open |
| 9 | Low | Revocation is pull-based: in-flight agent commands continue; account locks wait for the next start. | `calls.rs`, `accounts.rs` | Open; documented |
| 10 | Low | Stale documents: BRIEFING/README say "no jailer"; `sshca.rs` header describes root principals; slice-3 plan still says `u-<id>`; DESIGN shows an mTLS `hearth-hostd`; restore runbook claimed a reconciler that does not exist. | as named | **Fixed**: restore/backup wording, BRIEFING, README, `sshca.rs` header. Still stale: slice-3 plan principal format, DESIGN `hearth-hostd` |

## What stays outside this session

- **Hardware or access:** a physical NixOS/KVM/ZFS host (C02) and everything
  gated on it; the dedicated Nix builder (C11).
- **Owner decisions:** defects 2 and 3; license (C16); bundle verification
  strategy for native admission (C08).
- **New slices without a plan yet:** background compaction with summary
  provenance, desired-state reconciler, a native mobile app, invoices and
  payments, repository launch and prebuilds (C12).
