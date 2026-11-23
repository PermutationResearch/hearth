# Hearth architecture contract

Status: canonical target architecture and acceptance requirements, agreed 2026-10-19. Component implementation and recorded verification are distinguished below. A box in a diagram establishes no security, durability, recovery or reliability guarantee.

This contract governs the ownership and trust boundaries in the [original design](DESIGN.md), [provider integration plan](plans/provider-registry-acp.md) and their acceptance work. Historical evidence retains its original platform and candidate scope. This document changes requirements, not runtime behavior or deployment authorization.

The [complete implementation and remaining-work checklist](plans/implementation-completion.md) consolidates existing capabilities, unfinished integrations, qualification gaps and delivery dependencies. It does not change this contract.

## Non-negotiable requirements

**Authority.** PostgreSQL owns thread state, permissions, approvals and the authoritative execution journal. Hearth authorizes execution, records outcomes and applies configured verification. Guest messages, native session files, tool exit reports and signed cleanup receipts are evidence for control-plane decisions; none independently commits a successful tool call or completes a task. Client projections derive authoritative state from the PostgreSQL journal. Uncommitted streaming output must be distinguishable from durable outcomes.

**Durability.** ZFS persists machine disks, workspaces and qualified pi-durable/provider state. The control plane records durable references, identity, integrity information, journal watermarks and execution outcomes. A filesystem snapshot is not an execution commit. PostgreSQL and ZFS do not share an atomic transaction: checkpoint publication and restoration must explicitly reconcile both stores. Unknown or interrupted operations remain uncertain until reconciled; recovery must not blindly replay them.

**Isolation.** Every managed agent thread, adapter, tool process and filesystem callback executes under its initiating person's Unix identity in the selected guest/workspace, including on shared team machines. Team membership grants authorization; it does not create a shared team UID. No ambient root, sudo grant, inherited credential or privileged control socket may confer authority on an agent. Trusted host/guest helpers may perform fixed privileged lifecycle/admission/cleanup operations, while agent/vendor code remains under the initiating person's UID. These requirements do not establish hostile same-guest tenant isolation merely from separate UIDs.

## Target components and boundaries

Every component in this diagram is a target role. Use the evidence labels below to determine its qualification.

```mermaid
flowchart TB
    clients["Browser / CLI / IDE / agents"]
    control["Hearth control plane: identity, authorization, threads, policy, verification"]
    registry["Typed provider registry: built-in / Codex / Claude; immutable bindings"]
    builtin["Built-in agent reasoning: control plane"]
    pg[("PostgreSQL: authoritative journal, permissions, approvals, OptChat, ledger, durable references")]
    leases["Activity leases: run, machine and cleanup ownership"]
    gateway["Keyless gateway: scoped grants, attribution, limits, reserve/settle"]
    external["Authorized upstream models / integrations"]
    subgraph host["Physical NixOS host with KVM"]
        supervisor["Hearth Host Supervisor: lifecycle, networking, quotas, reconciliation"]
        zfs[("ZFS: persistent guest disks, snapshots, qualified durable state")]
        subgraph vm["Firecracker guest: separate accounts for each person"]
            admission["Trusted guest admission / supervision boundary"]
            adapter["Hearth-owned ACP adapter: initiating person's UID"]
            native["Codex App Server / Claude Agent SDK: person UID"]
            tools["Scoped guest tools and callbacks: person UID"]
            workspace["Person's workspace and qualified pi-durable / provider state"]
        end
    end
    backup["Independent backups: PostgreSQL recovery plus off-host ZFS copies"]
    clients <-->|"HTTPS / AHP over WebSocket; SSH access uses person/machine certificates"| control
    registry --- control
    control --- builtin
    control <--> pg
    control --- leases
    control <--> gateway
    gateway <-->|"Credentials stay at the gateway; narrowly scoped upstream access"| external
    control <-->|"Authenticated host control protocol"| supervisor
    supervisor -->|"KVM / Firecracker lifecycle"| vm
    supervisor -->|"Volume lifecycle"| zfs
    control <-->|"Authenticated machine-bound vsock channel; bounded ACP/session framing"| admission
    admission <-->|"ACP; no additional execution authority"| adapter
    builtin <-->|"Authorized tool requests over the authenticated machine channel"| admission
    admission -->|"Person-bound execution"| tools
    adapter <-->|"Pinned official vendor interface"| native
    tools --> workspace
    native -->|"Initiating person's UID"| workspace
    zfs <-->|"Guest block device; filesystem data"| workspace
    admission <-->|"Per-run, expiring model grant; authenticated ingress"| gateway
    pg --> backup
    zfs --> backup
```

The provider registry belongs to Hearth. Provider selection and artifact/policy bindings cannot be changed by a repository, prompt or guest. External ACP adapters translate official vendor interfaces; they do not own machine identity, permission policy or canonical thread history. The built-in agent keeps its control-plane reasoning path; its guest tools obey the same person-bound execution rules. The diagram does not move that reasoning loop into a guest.

AHP is the client/control-plane protocol. ACP is the internal adapter protocol. Vsock is the host/guest transport boundary, not an identity or authorization decision by itself. Bind ingress and session authority to the actual machine, person, thread, run and epoch. SSH certificates remain a separate person/machine access mechanism. Existing fixed-SSH-relay experiments provide interim transport evidence, not vsock qualification.

Private networking connects clients, control plane and hosts; it does not replace application authorization. A shared machine has several person accounts rather than a team account. Browser/CLI views consume Hearth's authorized journal projections, never unauthenticated guest declarations of progress or success.

## Scaling and derived-data boundaries

These constraints govern permissible uses; they do not establish that the
components are implemented or qualified.

- **Cache:** Use for derived views such as the OptChat fixed-byte window, tool
  schemas loaded on demand and render snapshots. Never use a cache as the
  journal or as the source of truth for uncertain outcomes.
- **Queue:** Background work such as routines, compaction and other
  non-authoritative jobs may use a queue only if a crash leaves each job either
  unstarted or marked uncertain. An uncertain job must never be silently rerun.
- **Load balancing and additional servers:** Stateless console and API front
  ends may be load-balanced once there is more than one control-plane instance.
  The journal remains a single transactional source of authority.
- **CDN:** Static console assets and sanitized render snapshots may be served
  through a CDN. Do not use it for authoritative data or live thread state.

See [interrupted background work](operations/queue-recovery.md) for the
recovery behavior and its current operational limits.

## First-release developer workspace target

This section describes the agreed first-release target, not an implemented or qualified capability. It does not remove existing controls from the built-in agent or other control-plane-managed execution.

A developer supplies a supported Linux host and selects a persistent isolated machine per workspace. Existing agent commands run under the developer's guest identity; several sessions may share a workspace. The CLI is the first-release interface. The built-in agent and web console are not release dependencies.

For developer-launched commands, the developer signs in using each agent's own flow and manages credentials in the workspace. Workspace persistence includes credential files. Existing gateway credential rules continue to apply to control-plane-managed model calls. Processes running as the same guest user can access that user's files; backup and credential guidance must state the implications.

The workspace needs normal outbound access for agent services, repositories and package registries. The host must enforce workspace separation and deny unintended host access while retaining only explicitly permitted management paths. The current no-default-route guest behavior does not satisfy this target. Document and qualify the actual rules on the supported host.

Client disconnect must not stop a running session. After an agent process crash, preserve the workspace and flag the session unless the developer opted that session into a qualified, version-pinned agent-native resume path. Establish the outcome of interrupted actions when a reliable check exists; otherwise keep the outcome uncertain and ask the developer. Following host or workspace-machine restart, flag prior sessions for developer attention; do not automatically resume them in the first release.

A diagram or contract change is not implementation or qualification. Real jailed Firecracker, ZFS, appliance, isolation and persistence checks on the named physical host remain required. Persistence does not itself protect against host or disk loss; built-in automatic backups and exact live-process restoration are not first-release promises.

## Agent configuration boundary

Agent configuration reload uses an explicit, versioned successor between turns;
see [the reload contract](plans/agent-configuration-reload.md). It refreshes accepted
notes/prompt fragments and published skill references, selects registered tools,
and journals the configuration version and digests. The predecessor and its active
execution keep their pinned configuration. OptChat memory follows the existing
checked journal handover. Tool selection retains authorization and approval rules;
this mechanism cannot replace the control-plane binary or change the host supervisor.
Additional clients attach through the existing authorized AHP path; ACP remains the
internal admitted-adapter protocol. These units do not replace PostgreSQL/ZFS as the
system's storage and authority boundaries.

## Storage and recovery contract

| PostgreSQL / OptChat | ZFS / pi-durable and guest state |
|---|---|
| Authoritative thread/run state, ordered execution journal, permissions and approvals | Persistent guest disks, person workspaces and files |
| OptChat log, summary tree and materialized context view | Qualified pi-durable/provider runtime state and checkpoint bytes |
| Durable artifact/snapshot references, integrity metadata and publication watermarks | Referenced snapshots, checkpoint files and restored disk contents |
| Recorded execution outcomes, uncertainty, verification and accounting | Observable execution effects and supporting recovery evidence |

The pi-durable label describes the required guest durability role. It does not establish that a particular service has been ported, that native checkpoint resume works, or that its files can replace the PostgreSQL journal.

For a cross-store checkpoint, retain a stable checkpoint/operation identity and its machine, person, thread/run, epoch, journal watermark and storage identity. Publish only after the referenced storage state is durably available and its integrity/ownership has been checked. Reconcile interrupted publication and orphaned references explicitly. Restore PostgreSQL and ZFS into an isolated environment, match their watermarks and identities, and fence stale runners before accepting work. A guest disk restored behind the journal must not cause an old permission or uncertain effect to execute again.

A native provider's completion signal is an observed event. Hearth persists an authorized execution outcome and applies its own completion/verification policy. Cleanup proof establishes its stated process/resource properties; it does not prove the requested application effect succeeded. Evidence gaps remain visible as unknown, interrupted or uncertain.

## Activity leases and credential boundaries

A guest-resident agent holds a machine activity lease while its process, tools, model waits or required cleanup remain active. Pending approval does not permit idle shutdown while that process is still admitted. Release the activity lease only after proven shutdown/join or a qualified checkpoint-and-stop. A control-plane-only built-in model wait may release guest activity after all guest work is joined. Expiry fences new effects and triggers supervised cleanup; uncertain cleanup cannot silently become a successful stop.

Provider credentials remain in the gateway's protected credential store. Guests receive expiring grants bound to the admitted person/machine/thread/run and permitted routes. BYOK changes who supplies upstream credentials, not where they may be exposed. Gateway authorization, attribution and reserve/settle limits remain control-plane decisions; adapter-reported usage does not independently charge the ledger or expand a budget.

## MCP boundary

MCP is one more way for a model to propose a tool call. It gets no authority of its own and no separate control plane; the non-negotiable requirements above apply unchanged.

- A proposed `tools/call` executes only after Hearth has journaled the authorization decision in PostgreSQL. An MCP host's or native vendor's own approval prompt is not that decision. Discovery (`initialize`, `tools/list`) may run freely; execution also needs the run's activity lease and, for a call that can spend, a ledger reservation. Missing any of these fails closed.
- A local (stdio) MCP server for a thread starts under the initiating person's UID through the person-bound machine path, with a constructed environment and no inherited credentials. It never runs as a control-plane process.
- A remote (Streamable HTTP) MCP server is an outside call through the keyless gateway. Hearth stores no long-lived bearer token or header secret for it; the guest receives only an expiring grant bound to the person/machine/thread/run. The bearer and header `SecretSource` options in `crates/agent/tools/src/mcp_config.rs` must not be wired as they are.
- A call whose reply is lost, truncated or late stays uncertain and is never issued again automatically.
- Only tool definitions reach the model. Server instructions, prompts and resources are not injected into model context.

Current state, 2026-10-27: Hearth has no general MCP client. The only one it starts is the integration factory's `call` command behind `integration_run`, which runs on the thread's machine through the person-bound command path, needs a person's approval and is never replayed ([integration factory](operations/integration-factory.md)). Native agents start with MCP disabled: Claude with `mcpServers: {}`, `strictMcpConfig` and managed `allowedMcpServers: []`, Codex with `config.mcp_servers = {}` on `thread/start`. The ACP adapter refuses `session/new` with MCP servers. `adapters/acp/adapter.test.ts` covers that refusal. `adapters/acp/codex.test.ts` checks that Hearth sends the Codex override to a scripted peer, not that Codex honors it. The native Claude qualification (`adapters/acp/qualification/claude-config-native.test.ts`) observes that a repository `.mcp.json` does not run; no native Codex equivalent exists. The lifted MCP host in `crates/agent/tools` compiles only with its `mcp` feature, which `hearth-control` does not enable. `hearth heartbox mcp` and the paid-tool endpoint `POST /mcp/{thread}` perform effects only through authenticated control-plane calls. The paid-tool endpoint never approves: the person approves a purchase in Hearth first, and an MCP payment proof is only evidence for the submission ([purchase broker](contracts/purchase-broker-v1.md#public-paid-mcp)). Wiring an MCP client for the built-in agent needs a red proof for each rule above: removing the authorization check, the person-UID launch or the uncertain-call guard must fail a test.

## Working-tree repair status

Repairs started at `3e1e62822b08df4b0faad7b9156e4c21f9cc77f9`. Concurrent console
commits through `3f04453f198ec7d1e61e1632a7993a7a3325a757` are preserved. Checks
cover distinct dirty-tree states, not one interchangeable current candidate.
The [2026-10-23 build-VM evidence](verification/repair-2026-10-23/README.md)
records the owner's supplied source hashes, OMP fix corrections and exact limits.
Other dated evidence remains historical unless explicitly scoped to a repair state.

| Label | Current change | Evidence and remaining gate |
|---|---|---|
| Prototype | Explicit editor/owner machine grants gate account rosters, provider sessions, gateway scope, fresh/replayed local tools and foreground/background model spending, for every team role. | Reported full control and selected synthetic-provider suites pass on the fixed fcnest tree. Selected authorization mutations caught; the initially stale `my-roles-report-only-grants` was remade and caught at the 19:03 tree. See the dated evidence for source and feature scope. |
| Prototype | Migration 51 quarantines every previously written legacy roster and every historically changed sudo grant, including grants revoked only in PostgreSQL. New admissions fail closed machine-wide. Only an explicit machine owner may re-provision a stopped guest; the fixed helper must return `unprivileged-v1` and the exact roster before the audited transaction releases quarantine. | Reported Linux migration mutation caught on the initial tree. Receipt mutation survived initially, then caught after receipt-fixture/missing-policy corrections. Full fixed-tree control suite passed. Ordinary start/wake never clears quarantine. Existing live SSH sessions require an owner stop; the migration does not revoke them retroactively. |
| Prototype | Guest sudo grants are retired from API/CLI/console/host. Every managed human and agent login enters `no_new_privs` before user startup; agents also receive a clean environment. Managed supplementary membership and group administration are removed. The only operator root key is forced to the image's pinned poweroff helper; arbitrary host `machine ssh` and root certificate principals are removed. | Initial-tree fcnest host suite and human/agent privilege mutations reportedly passed/caught. The initially stale certificate mutation was remade and caught at the 19:03 tree; post-fix host/current Linux CLI coverage remains absent. Two changed file-policy wrappers have separate macOS green/red evidence. Console checks and browser fixtures do not prove real-guest isolation. |
| Prototype | In `ask`, a `bash` command waits unless `read_only::command` proves it only reads (owner decision, 2026-10-24: the classifier is kept), and every language-server or debugger startup waits; none of these program calls is replayed after an interruption. Native read tools and existing task-graph exceptions remain. | Reported full fixed-tree control suite passed after the `lsp_find` fixture correction. Later retained `lsp-start-waits-for-approval` and `interrupted-call-replays-only-when-safe` replays now exist; current-wrapper results remain assigned to OMP fix. The earlier ad hoc LSP-specific replay mutation survived because another guard already forces `Never`. |
| Prototype | Native `active`/`cleanup_uncertain` sessions prevent idle stop independently of ticket expiry. Built-in SSH work leaves a durable machine hold even after normal exit or process-group cleanup. | Both activity-lease mutations reportedly caught on the fixed fcnest tree. No trusted whole-descendant join exists for built-in execution: only an explicit, authenticated host-confirmed machine stop clears those holds. Automatic idle stop after such work remains deliberately unavailable. |
| Prototype | Gateway recovery requires the absent owner's PostgreSQL advisory lock; constructing another accounting object does not prove an owner dead. | Reported fixed-tree gateway feature targets pass after correcting live-owner/idle-deadline expectations. Later retained `gateway-recovery-spares-a-live-owner` replay now exists; its current-wrapper result is pending from OMP fix. This does not establish serving composition or live guest traffic. |
| Prototype | Ledger settlement, ancestor budgets and publication commit atomically. Late measured usage is numeric-only, append-only journal evidence overlaid by `model_calls_accounted` (migration 50), never a terminal-row rewrite or permission to replay. Compressor errors retain dispatch boundaries and received usage. | Reported full control and selected gateway suites pass after reconciliation-before-turn and permanent-rejection cut fallback corrections; ambiguous compression still fails. Budget mutation caught at `-j 1`; its older `-j 2` invocation OOM-killed rustc and the current check already uses `-j 1`. No fully optimized release or real-provider proof follows. |
| Prototype | Database-only mutations and host cache observations commit with their audits. Wake/stop/idle and uncertain create/clone paths reuse their caller connection. A resize with no qualified report retains its reserved capacity. | Reported fixed-tree full control suite and scoped audit repetitions passed. The initial uncertain-wake catch was timing-sensitive. Later retained `uncertain-wake-start-not-resent` now uses a held advisory lock and an observed waiting wake before quarantine; current-wrapper catch/stability results remain pending from OMP fix. An RPC effect cannot be rolled back by a failed database commit. |
| Prototype | Automatic changes snapshots use a config-free private Git metadata view, not project fsmonitor/filter/textconv/signing programs. Submodule commit pointers are read, but nested worktrees are explicitly not inspected. | The extracted production script executed a benign configured marker before the fix and refused it afterward, retaining real diff output. A snapshot of this actual working tree passed without changing its index. Rust/SSH integration regression pending. |
| Prototype | NixOS config requires an architecture-matched fixed appliance and static worker, supplies pinned native runtime paths, and refuses unsupported isolation. Interrupted launch intent has an explicit quiescence reconciliation path. | NixOS evaluation passed 16 checks per architecture on `aarch64-linux` and `x86_64-linux`; no NixOS image build, appliance launch, jailed boot or physical-host proof. Native host builds/tests do not qualify that composition. |
| Implemented | Shared smoke resources have fresh identities, collision refusal and failure-preserving cleanup. Observed SSH key-file changes refuse restoration; writers must cooperate on `.hearth-e2e.lock`. | Refreshed combined run: all 61 checks passed (28 shared smoke, 22 public smoke, 11 filesystem-controller fixtures). Four isolated green/red runs caught ownership, post-stop helper uncertainty, key-snapshot and appliance required-field guard removals. Noncooperating root editors are outside the lock guarantee. No privileged resources were used. |

**Prototype — native prompt boundary repair:** the native runner now reserves the
entire current human request plus JSON escaping before explicitly constraining
the OptChat view. Changed view parts/targets are persisted under the thread lock
and current run lease; ordinary `Tree::restore` remains byte-preserving. Existing
summary budget/uncertainty handling and the final 60 KiB body/transport refusals
remain. The [source-bound evidence](verification/repair-2026-10-23/README.md#native-prompt-boundary-repair)
records the pre-fix reproduction, actual prompt/core checks and three isolated
guard-removal proofs. The [combined Linux candidate](verification/combined-native-2026-10-24/README.md)
now covers the locked preparation/persistence transaction and cancellation. Full
native execution remains unqualified; providers stay disabled and exact native
resume unsupported.

**Production-verified:** none of these repairs. No physical NixOS/KVM/ZFS host,
current jailed/vsock boot, fixed-appliance execution or known-hash file survival
across stop/start/reboot/crash has been exercised here. Native providers remain
disabled; gateway/native construction by `hearth-control serve` is not implemented.

Verification limits: local macOS results and owner-reported fcnest Linux/PostgreSQL results cover different source states. The latter close the focused Rust-check task, not physical qualification. The two initially stale mutations were remade and reportedly caught at the 19:03 tree. Post-fix host/current Linux CLI coverage, other fixed-tree mutation replays and real-guest qualification remain open. The native control extraction denial below is historical, not a blocker to recording supplied build-VM results.
Shell syntax passed for 23 scripts and the warning/error ShellCheck gate passed
for 15 complete scripts. Standalone analysis of the sourced library still reports
its two login-result globals; `smoke-login.sh` consumes both. Current-tree secret
scan still reports the same three malformed fuzz-corpus `generic-api-key` matches,
not confirmed credentials. A fresh history scan covered 159 commits with no leaks
reported. An earlier 90-patch applicability check was not execution or qualification of the later fixed tree; two subsequently stale proofs were remade and caught in the 19:03 addendum. Scoped Linux privilege/quarantine catches and the initial receipt-mutation survivor are retained in the dated evidence. The appliance request required-field guard failed its benign parser mutation and passed intact (11 controller fixtures); fake guestfs does not qualify the appliance. The two updated SSH/lifecycle smokes and six new mutation checks passed the ShellCheck warning/error gate. Migration registration and ledger-column guards passed after adding migration 51.
This session performed no remote or physical-host verification; the separate fcnest results are owner-reported below. After removing owned verification scratch, its last capacity inventory was 11,148,552 KiB free internally and 72,371,992 KiB on `/Volumes/HearthVM`. That internal measurement misses the 16 GiB host-smoke allocation gate. Earlier staging/socket/SSH permission probes were refused; the owner subsequently clarified that `hearth` is the live instance, not a verification target. No VM was started or restarted and no existing VM checkout was overwritten by this session. Those historical observations are not an access request or authorization to use the live instance.

**Implemented — local verification repair:** `service-worker.test.ts` now reads `public/sw.js` relative to its module and runs its filesystem/fake-worker checks under Node, not jsdom. The full suite first failed from `docs/` because the fixture depended on the shell's working directory; after the fix, the same full command passed all 279 tests in 34 files. Existing React null-select/duplicate-key and jsdom canvas warnings remain visible; this is not a warning-free browser or production qualification.

**Implemented — console dependency repair:** the two missing xterm packages were downloaded through the supported browser-download capability and their exact bytes matched the SHA-512 values in `package-lock.json`. They were installed offline with lifecycle scripts disabled. Every other installed non-optional package already matched its locked version; no version was changed. The stale `node_modules` link was replaced with a real canonical directory, preserving the old review cache. `npm run typecheck` passed for both app and browser scenarios. A production build passed in an isolated, source-matched workspace; source inputs were checked unchanged before its generated assets replaced canonical `dist`. The repaired installation's full suite passed 279/279 in 34 files. Existing React/jsdom warnings and Vite's chunk-size warning remain visible.

**Implemented — scoped native verification:** public crate archives were downloaded through the same supported data-download capability, checked against `Cargo.lock` SHA-256 values, then used by offline Cargo in a private cache. No denied shell command was rerouted through an unsandboxed executor, and no dependency contents or lock checksums were altered.

| Native macOS surface | Passed | Failed | Qualification limit |
|---|---:|---:|---|
| `cargo test -p hearth-host --all-targets` | 151 | 5 | Three vsock cases fail at socket creation, which this process sandbox refuses; two long-path fixtures require Linux `/proc`. Linux-only admission tests are compiled out, not passes. |
| Agent core/context and OptChat, default features | 132 | 0 | Pure/native contract checks, not PostgreSQL recovery, guest execution or real-provider proof. |
| CLI unit tests and removed-sudo/invalid-reprovision parser regression | 10 | 0 | Actual CLI processes; network fixture suites were not run. The parser regression was consolidated into the existing public CLI contract target rather than suppressing unused-fixture warnings. |

The compiled host CLI also ran `--help`. Two isolated native green/red runs caught removal of the legacy sudo-file scrub and fixed operator-key restriction; these prove file-policy reconciliation on macOS, not Linux kernel privilege denial. Native builds used `-j 1` and disabled debug data/cache eviction. The installed queue wrapper could not access its global queue directory and warned that it fell back unqueued; global serialization is not claimed. A private wrapper reused the existing linker helper's LLVM-library lookup pattern for CLI compilation.

**Prototype — focused Linux verification received:** the owner supplied completed results from the "OMP fix" Claude session on `fcnest`: full control and selected synthetic-provider suites, audit repeat runs, selected mutation catches and coverage exclusions. An addendum reports both initially stale proofs remade and caught. The [dated evidence](verification/repair-2026-10-23/README.md) retains commands, the full-suite/audit/remade-proof tree hashes, initial failures and provenance. This closes the blocked focused Rust-check task. This session did not rerun those checks. Its earlier native control extraction refusal at `opentelemetry-proto/.vscode/settings.json` remains a local limitation, not a reason to discard the supplied Linux evidence.

**Implemented — scoped readiness continuation:** dirty build labels now yield `unknown` rather than claiming matching contents. The actual comparison function and permanent regression tests passed a dependency-free macOS Rust smoke, failed before the fix and failed again with the dirty-label guards removed. The retained full-crate replay and final Linux host/CLI/recovery checks remain assigned to OMP fix. Later source inspection also found retained approval/replay/live-owner/lock-synchronized-wake checks and an already-serial budget check; no execution evidence is inferred from their presence. See the [readiness continuation](verification/repair-2026-10-23/README.md#readiness-continuation--selected-repairreadiness-scope). The owner's selected scope is repair/readiness first, not immediate product/Cloud expansion or production enablement.

**Verification boundary — owner correction:** `hearth` at localhost port 55278 is the live Hearth instance, not a build VM. Do not use it for repair verification or request sandbox access to it, its host-agent socket or `/Volumes/HearthVM/staging`. This supersedes the earlier proposed access request. Supplied results from `fcnest` remain build/test evidence, not physical-host production qualification; the physical-host milestone stays open.

## Where each guarantee is enforced

A diagram shows where data flows; it proves nothing. This map names, for each
guarantee the control plane and host keep, the code that enforces it and the
**red proof** that shows a test fails without it: a deliberate defect that a
named test must catch. Mapped on 2026-10-21 at `ef67c5e`.

There are two kinds of red proof:

- **Replays** under [`tests/mutations/`](../tests/mutations/README.md) are committed patches.
  `scripts/regression-mutation-check.sh` applies each one, runs its test and
  restores the file. The tests that need a VM run in fcnest.
- **Recorded** proofs are a dated `mutants.py` with its results in an evidence
  directory. They show the test caught the defect on that date, against that
  code. A later change can remove the text a mutant edits, so rerunning one is
  a check of its own.
- **README only** marks proofs described in an evidence README without a
  runnable list.

| Guarantee | Enforced in | Red proof | Not covered |
|---|---|---|---|
| Every action is decided by one policy, and a thread acts as the person who started it. | [`authz::authorize`](../crates/hearth-control/src/authz.rs); `Threads::authorized` and `MachineAccess` in [`threads/mod.rs`](../crates/hearth-control/src/threads/mod.rs) | Replay [authz-owner-actions-need-owner](../tests/mutations/authz-owner-actions-need-owner/) (`authz_table::every_subject_against_every_action`). Recorded: [image-templates](verification/image-templates-2026-10-21/README.md), [redaction-rules](verification/redaction-rules-2026-10-21/README.md) `any-user-manages-profiles`, [thread-successors](verification/thread-successors-2026-10-20/README.md) `switch-authorized-as-view`. | The table test covers the decision. A route's call into it is covered only where a test drives that route. |
| A thread's search finds only what its starter may view, in its own team. | `viewable_machines` and the query in [`threads/search.rs`](../crates/hearth-control/src/threads/search.rs) (each machine decided by `authz::authorize` with `ViewThread`); the index in [migration 38](../crates/hearth-control/migrations/0038_thread_search.sql) | Recorded: [thread-search](verification/thread-search-2026-10-21/README.md). | Excerpts quote other threads into the searching thread's own journal and memory. |
| A call cut short by a restart never runs again unless it only reads; such a call runs again at most twice. | [`tools::interrupted`, `Spec::replay_on_restart`](../crates/hearth-control/src/tools.rs); recovery in [`threads/calls.rs`](../crates/hearth-control/src/threads/calls.rs) | Recorded: [tool-replay](verification/tool-replay-2026-10-21/README.md), 10 red. Replays [uncertain-call-never-rerun](../tests/mutations/uncertain-call-never-rerun/) and [interrupted-call-replays-only-when-safe](../tests/mutations/interrupted-call-replays-only-when-safe/). | Historical intermittent failure: recovery fixtures join aborted local tasks and fence the old lease owner before explicit database expiry. The retained effective-policy replay avoids relying on a redundant LSP-specific guard. Current-wrapper Linux repeats remain pending from OMP fix; source changes alone do not prove stability. |
| A command a person runs from a thread runs as its starter, is journaled as theirs apart from the agent's calls, and is never run twice or late: cut short after it started it is `uncertain`, before it is `not_run`. | [`threads/person_commands.rs`](../crates/hearth-control/src/threads/person_commands.rs) (`run_command`, `drive_command`, `ask`); plan [person-commands](plans/person-commands.md) | Replays [person-command-never-rerun](../tests/mutations/person-command-never-rerun/), [person-command-not-started-late](../tests/mutations/person-command-not-started-late/), [person-command-only-starter](../tests/mutations/person-command-only-starter/), [person-command-waits-for-idle](../tests/mutations/person-command-waits-for-idle/), [person-command-in-next-ask](../tests/mutations/person-command-in-next-ask/), [person-command-memory-from-journal](../tests/mutations/person-command-memory-from-journal/), [console-person-command-timeline](../tests/mutations/console-person-command-timeline/); all caught 2026-10-29. Test: `person_commands.rs`. | Not deployed; no live-machine run. |
| A model-call ledger row is finished once and never changed after. | Trigger `model_calls_finish_once` ([migration 6](../crates/hearth-control/migrations/0006_threads.sql)); [`ledger.rs`](../crates/hearth-control/src/ledger.rs) | Replay [model-calls-finish-once](../tests/mutations/model-calls-finish-once/) (`threads::the_journal_and_the_ledger_cannot_be_rewritten`). Recorded: [background-compaction](verification/background-compaction-2026-10-20/README.md). | |
| The journal is append-only, and each event links to the one before. A changed payload, link or audit row is found. | `threads_append_only` (migrations [6](../crates/hearth-control/migrations/0006_threads.sql), [34](../crates/hearth-control/migrations/0034_redactable_journal.sql)); the chain trigger ([migration 27](../crates/hearth-control/migrations/0027_integrity_chain.sql)); [`integrity::verify`](../crates/hearth-control/src/integrity.rs) | Recorded: [journal-redaction](verification/journal-redaction-2026-10-21/README.md), the verifier's 4 mutants. README only: [integrity-and-roles](verification/integrity-and-roles-2026-10-20/README.md) (hash check, anchor, checkpoint, head lock). | No replay. The table owner can switch a trigger off: the verifier and the off-host anchors detect that, but nothing prevents it. |
| The serving role cannot change or delete history, nor write a record only the owner's functions write. | [`db::apply_runtime_grants`](../crates/hearth-control/src/db.rs) | Recorded: journal-redaction `runtime-may-write-records`; redaction-rules `serving-writes-rule-sets`. README only: integrity-and-roles (revoke dropped). Test: [`runtime_role.rs`](../crates/hearth-control/tests/runtime_role.rs). | Holds only with a separate serving role ([database roles](operations/database-roles.md)); a deployment that serves as the owner has no such split. |
| Only a recorded redaction changes stored text, and only a published, unchanged profile chooses what is redacted. Memory stays what the journal implies. | `redact_thread_event` ([migration 34](../crates/hearth-control/migrations/0034_redactable_journal.sql)); `redact_stored` and the guards' `redaction_permits` ([migration 37](../crates/hearth-control/migrations/0037_redaction_stores.sql)); [`redaction::profiles`](../crates/hearth-control/src/redaction/profiles.rs) and [migration 36](../crates/hearth-control/migrations/0036_redaction_rules.sql); [`threads/redaction.rs`](../crates/hearth-control/src/threads/redaction.rs) | Recorded: journal-redaction (11 red), redaction-rules (13 red), [redaction-scan](verification/redaction-scan-2026-10-21/README.md) (17 red). | Runs, shards and workers are [plan](plans/historical-redaction.md) slice 4. `audit_events` is not redacted. |
| A thread keeps the curated notes it started with, and a note added later reaches only the next thread. One person's notes reach only threads they start. The caps are the database's. An agent only proposes a note: it reaches no prompt until the people who may write those notes accept it. | [`notes.rs`](../crates/hearth-control/src/notes.rs); `insert_thread` and `Thread::system` in [`threads/mod.rs`](../crates/hearth-control/src/threads/mod.rs); [`threads/note_tool.rs`](../crates/hearth-control/src/threads/note_tool.rs); migrations [41](../crates/hearth-control/migrations/0041_notes.sql) and [44](../crates/hearth-control/migrations/0044_note_proposals.sql) | Recorded: [notes](verification/notes-2026-10-21/README.md) (13 red), [note-proposals](verification/note-proposals-2026-10-21/README.md) (14 red). | No eval gate checks a team note yet (phase 3). |
| A team's `deny` rule refuses a matching call in every mode, an `ask` rule holds one even in `auto`, and an `allow` rule lets a matching call run in `ask`; in a `bash` chain each command must match an allow rule or be read-only. An outside call always waits. Rules are read at every call, so a removed rule stops applying at the next one, and a call approved after a deny rule was added is refused before it runs. Only a team's admins change them, and each change is audited. | `tools::decide` in [`tools.rs`](../crates/hearth-control/src/tools.rs); [`approval_rules.rs`](../crates/hearth-control/src/approval_rules.rs) (both matchers, storage); `Threads::execute` and `refuse_by_rule` in [`threads/calls.rs`](../crates/hearth-control/src/threads/calls.rs); [migration 48](../crates/hearth-control/migrations/0048_approval_rules.sql) | Replays `rules-*` and `console-rules-*` (see [tests/mutations](../tests/mutations/README.md)); tests `approval_rules.rs`, the console's `rules.test.tsx`. | A rule matches a command's text, so a script, a variable or another interpreter can run what a deny names ([plan](plans/approval-rules.md)). A read-only call run again after a restart is not decided again. Provider-native sessions (Claude Code, Codex) are not decided by team rules. |
| A skill reaches a thread only once a team admin publishes it on a passing `improve` eval run for that very version. A thread keeps the index it started with, and its `skill` tool returns the version that index named. An eval arm that loads a skill gets the shipped tool's output and is graded on its next reply. | Migration [46](../crates/hearth-control/migrations/0046_skills.sql) (`skills_rules`, the redaction retirement, one published version per name); [`skills.rs`](../crates/hearth-control/src/skills.rs); `Threads::skill_check`, `loaded_skill` and `after_load` in [`threads/evals.rs`](../crates/hearth-control/src/threads/evals.rs); `Threads::specs_for` | Replays `skills-*`, `eval-loads-*`, `eval-estimate-counts-*` and `eval-follow-up-uses-the-skill-tool` (see [tests/mutations](../tests/mutations/README.md)); tests `skills.rs`. | The review that drafts skills (phase 3) and import and export (phase 4) are not built. A suite's noise floor comes from one-call arms, so a skill's verdict near the floor leans optimistic. |
| A loop ends only when its exit check passes, a cap or the budget is reached, it stalls, or a person stops it. Never because the model says it is done. Each iteration starts with no memory, and none starts twice. | [`threads/loops.rs`](../crates/hearth-control/src/threads/loops.rs); [migration 42](../crates/hearth-control/migrations/0042_loops.sql) (the moves, the unique iteration index, the fixed loop columns) | Recorded: [loops](verification/loops-2026-10-21/README.md) (15 red). | No console section yet, and no loop has run on a real model. |
| Memory is made from the journal, and compaction keeps the original events: a summary records what it was made from. | [`threads/memory_check.rs`](../crates/hearth-control/src/threads/memory_check.rs) (`rebuild_entries`, the check, restore); [`memory::node_digest`](../crates/hearth-control/src/memory.rs) | Recorded: [optchat-journal](verification/optchat-journal-2026-10-20/README.md), thread-successors, [thread-properties](verification/thread-properties-2026-10-21/README.md). | optchat-journal `restore-without-prefix-check` is stale: the text it edits has changed. |
| A thread that spent its budget makes no model call until the budget is raised; a successor shares its predecessor's budget. | `budget_refuses` in [`threads/run.rs`](../crates/hearth-control/src/threads/run.rs) | Recorded: thread-properties (`budget-*`), [model-call-rules](verification/model-call-rules-2026-10-20/README.md). Replay [thread-budget-stops](../tests/mutations/thread-budget-stops/) (`threads::a_thread_stops_at_its_token_budget_until_it_is_raised`). | |
| Provider credentials stay at the gateway. A guest gets an expiring grant bound to its person, machine, thread and run. | [`gateway_grants.rs`](../crates/hearth-control/src/gateway_grants.rs) (`mint`, `verify`, `revoke`); the gateway proxy and accounting | Replays [gateway-grant-revocation-holds](../tests/mutations/gateway-grant-revocation-holds/) and [gateway-grant-expiry-after-lock](../tests/mutations/gateway-grant-expiry-after-lock/) (`gateway_grants`). The gateway's tests build only with `--features synthetic-provider`: a plain `cargo test` compiles them out and runs none. | Removing the grant's own machine-claim check alone fails no test: the session binding and the scope match refuse the wrong ingress too, so that check is a third layer with no test of its own (found 2026-10-22). The proxy and accounting have tests and no red proof. |
| SSH access is a certificate for one person on one machine, and each one is audited. | [`sshca.rs`](../crates/hearth-control/src/sshca.rs); host accounts in [`host/accounts.rs`](../crates/hearth-host/src/host/accounts.rs) | README only: [ssh-keys](verification/ssh-keys-2026-10-20/README.md) (key logins limited to root's own file), [terminal-and-app](verification/terminal-and-app-2026-10-20/README.md) (certificate marker), [audit-atomicity](verification/audit-atomicity-2026-10-20/README.md) (certificate before its audit). Test: `ssh_certs.rs`. | No replay and no runnable list. |
| Being a team admin or owner is no role on a machine. An admin sees the team's machines and may grant roles on them, themselves included, and each grant is audited; anything inside a machine needs a grant. | `machine_at_least`, `ViewMachine` and `Share` in [`authz::authorize`](../crates/hearth-control/src/authz.rs); `Control::my_roles` and `Control::admin_teams` in [`service.rs`](../crates/hearth-control/src/service.rs); `can_share` in the console's [`MachineDetail.tsx`](../web/console/src/pages/MachineDetail.tsx) | Replays [admins-hold-no-machine-role](../tests/mutations/admins-hold-no-machine-role/) (`authz_table::every_subject_against_every_action`), [my-roles-report-only-grants](../tests/mutations/my-roles-report-only-grants/) and [team-admins-may-share](../tests/mutations/team-admins-may-share/) (`service::team_admins_see_every_machine_but_act_only_on_a_grant_they_are_given`), [console-share-follows-can-share](../tests/mutations/console-share-follows-can-share/) (Vitest). | A thread an admin started on a machine they hold no grant on stops as `paused_access` when it next acts on the machine. |
| Every managed human and agent login must enter `no_new_privs` before person-controlled startup; no guest sudo grant exists. | Managed dispatcher, legacy sudo/group scrub and forced operator poweroff key in [`host/accounts.rs`](../crates/hearth-host/src/host/accounts.rs); cleared agent certificate extensions in [`sshca.rs`](../crates/hearth-control/src/sshca.rs); migration 51 and `Control::reprovision_accounts`. | The [dated repair evidence](verification/repair-2026-10-23/README.md) records initial-tree Linux human/agent privilege catches and the later remade certificate catch. Changed sudo-scrub/operator-key wrappers have separate macOS file-policy green/red evidence; their earlier Linux results cover older scripts. | Prototype, not physical-host proof. Database quarantine does not end existing sessions; stop/re-provision is mandatory. Human and agent files still share the person's UID: removal of root authority does not isolate that person's own filesystem credentials. |
| Work runs under its person's own account, and writes made for an identity never follow a symlink. | Host accounts; `real_dir` in [`host.rs`](../crates/hearth-host/src/host.rs) | Replay [identity-writes-never-follow-symlinks](../tests/mutations/identity-writes-never-follow-symlinks/) (`identity_replaces_guest_symlink_directories_without_following_them`). README only: [guest-filesystem](verification/guest-filesystem-2026-10-18/README.md), [file-edits](verification/file-edits-2026-10-20/README.md). | Separate accounts per person on a real guest are not production-verified (the physical-host gate below). |
| A machine is not stopped while admitted work holds it. | Activity leases in [`service.rs`](../crates/hearth-control/src/service.rs) (`machine_activity_leases`) | Replays [activity-lease-holds-the-machine](../tests/mutations/activity-lease-holds-the-machine/) and [activity-lease-lapses](../tests/mutations/activity-lease-lapses/) (`multi_instance::a_tunnel_open_on_one_instance_keeps_every_sweep_away`). README only: run-lease mutants in [placement-and-multi-instance](verification/placement-and-multi-instance-2026-10-20/README.md). | |
| The host reads no partition table a guest writes; a guest's deleted blocks can return to the pool; every guest boots with its own random seed; a host keeps guest memory off disk. | `VOLUME_OPTIONS`, `VOLBLOCKSIZE`, `clone_volume` and `create_volume` in [`host.rs`](../crates/hearth-host/src/host.rs); `BlockDiscard` and `vm_config` in [`firecracker.rs`](../crates/hearth-host/src/firecracker.rs); `remove_random_seed` in [`filesystem/worker.rs`](../crates/hearth-host/src/filesystem/worker.rs); `catch_up_volume` at start in `host.rs`; the guest's daily `fstrim` in [`images/nixos/guest.nix`](../images/nixos/guest.nix); the swap and `arcMaxMiB` assertions and `HEARTH_BLOCK_DISCARD` in [`host.nix`](../deploy/nixos/host.nix) | Replays [volumes-hide-partitions-from-the-host](../tests/mutations/volumes-hide-partitions-from-the-host/), [clones-carry-volume-options](../tests/mutations/clones-carry-volume-options/), [images-pin-their-block-size](../tests/mutations/images-pin-their-block-size/), [guest-gets-an-entropy-device](../tests/mutations/guest-gets-an-entropy-device/), [discard-only-when-turned-on](../tests/mutations/discard-only-when-turned-on/), [host-discard-reaches-the-vm-config](../tests/mutations/host-discard-reaches-the-vm-config/), [personalization-drops-the-random-seed](../tests/mutations/personalization-drops-the-random-seed/), [random-seed-removal-follows-no-symlink](../tests/mutations/random-seed-removal-follows-no-symlink/), [nixos-host-refuses-swap](../tests/mutations/nixos-host-refuses-swap/), [nixos-host-bounds-the-arc](../tests/mutations/nixos-host-bounds-the-arc/), [nixos-discard-follows-firecracker](../tests/mutations/nixos-discard-follows-firecracker/), [old-volumes-catch-up-before-boot](../tests/mutations/old-volumes-catch-up-before-boot/), [nixos-unbounded-arc-only-warns](../tests/mutations/nixos-unbounded-arc-only-warns/), [guest-trims-daily](../tests/mutations/guest-trims-daily/); all caught 2026-10-30 on macOS. | The [nested Linux trial](verification/host-storage-2026-10-30/README.md) shows real ZFS accepting the options, the catch-up booting, and a guest delete returning space only with discard on; not a physical host. An older image volume is not caught up. udev's `blkid` and host LVM still scan zvols. |
| The host relays a guest connection only to the guest's SSH port, over the vsock path it names. | [`vsock.rs`](../crates/hearth-host/src/vsock.rs) | Recorded: [vsock-long-names](verification/vsock-long-names-2026-10-21/README.md). README only: [nixos-durable-vsock](verification/nixos-durable-vsock-2026-10-20/README.md) (port, handshake). | Booting with the vsock device under the jailer is not yet proven. |
| A commit cannot add a column to a guarded table, register a migration wrongly, or widen the secret-scan allowlist unnoticed. | [`ledger_column_guard.py`](../scripts/ledger_column_guard.py), [`migration_number_guard.py`](../scripts/migration_number_guard.py), [`.gitleaks.toml`](../.gitleaks.toml) | Replays [ledger-guard-refuses-new-columns](../tests/mutations/ledger-guard-refuses-new-columns/), [migration-guard-refuses-unlisted-files](../tests/mutations/migration-guard-refuses-unlisted-files/), [gitleaks-test-key-allowlist-stays-narrow](../tests/mutations/gitleaks-test-key-allowlist-stays-narrow/). | They run only where the hooks are installed: Hearth installs none automatically. |

**Replay status at `66e8730` (2026-11-01):** there are 310 immediate replay directories in `tests/mutations`; `console-question-replaces-approval` fails `git apply --check` because its `ThreadView.tsx` context no longer applies. This count is inventory, not evidence that replays ran. The following paragraph retains the historical `fc2631f` snapshot.

**Known stale proofs** (as of `fc2631f`):

- **Replays.** One hundred and twenty-nine are committed. Two had stopped applying after
  `b04988b` and `7044d9e` and were remade on 2026-10-21
  ([evidence](verification/regression-replays-2026-10-21/README.md)).
  On 2026-10-22, ten were added (explicit machine grants, agent
  `no_new_privs`, the gateway grants and the activity lease), and
  `authz-owner-actions-need-owner` was remade after Share stopped being
  owner-only. Those eleven were run that day, and all were caught. Ten
  more for skills were added the same day and all were caught. One,
  `skills-publishing-retires-the-one-before`, first reported BROKEN
  because its expected text was wrong; it was corrected and rerun.
  After the Codex session's review of load-then-grade, two were added
  for the run estimate and `eval-estimate-counts-the-follow-up` was
  remade on the new code.
  Later that day the tracing and machine-reach commits added fifteen
  (see their commit messages), and three were added for the ask-mode
  default; those three were run and caught.
  Eight more came with tasks phase 1 (people's tasks, start on a task, the
  team list, and the sidebar following machine roles); all were run and
  caught.
  Five came with tasks phase 2 (the console's board, graph and close, and
  the history naming people); all were run and caught.
  Three came with phase 3 (the team Tasks page); all were run and caught,
  after two checks were fixed: one title held an apostrophe that broke its
  quoting, and one assertion had no message to match.
  Three came with phase 4 (the `hearth task` CLI); all were run and caught.
  The synthetic-provider and query-cache commits added thirteen more (see
  their commit messages). Phase 5 added one, run and caught; and
  `console-board-column-from-state` and `console-close-needs-note`, which
  had stopped applying once phase 3 moved their code to `TaskViews.tsx`,
  were remade there, run and caught. The sidebar icon fix added
  `console-sidebar-icons-distinct`, run and caught. The fix that keeps a
  NUL in a command's output out of the journal added
  `tool-result-nul-kept-out`, run and caught.
  The 2026-10-23 repair retired `machine-start-sends-each-sudo` with guest
  sudo, added fourteen and remade seven; all ninety-six were run on the
  repair candidate and caught ([evidence](verification/repair-2026-10-23/README.md)).
  Team approval rules (phase 1) added twelve, `rules-*`; all were run
  on 2026-10-23 and caught. Phase 2 (the console's rules page and the
  held-by-rule cards) added six, `console-rules-*`; all were run through
  `regression-mutation-check.sh` in fcnest on 2026-10-23 and caught.
  After the branch was rebased onto the repair (`4a4a029`), all eighteen
  still applied and were run again on 2026-10-24; all were caught.
  When allow began counting read-only commands (after the read-only
  restore, `fa365ce`), `rules-allow-needs-a-parse` and
  `rules-allow-needs-every-command` were remade on the new code and
  `rules-allow-counts-read-only-commands` was added. All nineteen were run
  on `fa365ce` on 2026-10-24 and caught.
  The `ask` tool added five (`ask-*` and `console-question-*`); all were
  run and caught.
  The todo tool's dropped state, one-line text and added count added five
  (`todo-*` and `console-progress-*`); all were run and caught.
  The integration candidate (`integrate/2026-10-24`) remade three that
  approval rules had moved (`console-sidebar-icons-distinct`,
  `skills-manage-needs-a-team-admin`, `tasks-updates-run-unasked-in-ask`).
  The sixty that patch a file it changes were run on it on 2026-10-24 and
  caught ([evidence](verification/integrate-2026-10-24/README.md)).
- **Recorded mutants whose text is gone.** Four of the 168 recorded mutants
  edit text that no longer exists, so they would stop at their own check if
  rerun: drift-check `check-skipped`, edit-hashes `change-not-journaled`,
  image-templates `template-of-any-team` and optchat-journal
  `restore-without-prefix-check`. What they recorded holds only for the code
  of their date.

**Gaps:** the gateway proxy and accounting have no red proof. Apart from
the replay `agent-certs-force-no-new-privs`, SSH certificate scoping has only
README-described proofs, which cannot be rerun.

## Evidence labels

Track implementation and verification separately for each capability:

| Label | Meaning |
|---|---|
| Planned | Required behavior without sufficient implementation evidence. |
| Prototype | An isolated or partial integration/fixture demonstrates a bounded path. |
| Implemented | Production-path source exists with linked component evidence; complete deployment acceptance may remain open. |
| Production-verified | The exact candidate passed the required real-stack security, persistence, recovery and reliability gates on the named physical host/OS/architecture, with retained artifacts, failures and cleanup evidence. This label alone does not authorize release. |

A capability may be implemented while its integration remains prototype or unverified. Every verification claim names its candidate/artifact, platform, test, result, limits and evidence location. An ignored, skipped, zero-test, aborted or unexecuted check is not a pass. A source change or different platform requires an explicit evidence-applicability review. Production diagrams must label unresolved paths accordingly; target diagrams must be labeled as target designs.

Current recorded position, not a new runtime verification:

| Capability | Implementation / integration position | Production qualification |
|---|---|---|
| Host machine lifecycle and ZFS disks | Implemented host code; development/fixture evidence | Physical NixOS/KVM/Firecracker/ZFS foundation below remains open. |
| PostgreSQL thread journal, permissions, approvals and OptChat | Implemented components and recorded functional evidence | Cross-store crash/restore and complete released-stack qualification remain open. |
| Provider registry, native adapters and guest supervision | Implemented source; prototype full-stack integration | Native providers disabled; latest unconditioned composition failed root admission. |
| Gateway attribution, grants and accounting | Implemented components with recorded tests | Actual native guest composition, limits and recovery still require complete proof. |
| Machine-bound vsock production path and pi-durable cross-store integration | Target integration remains unqualified | Ubuntu/SSH or provider checkpoint fixtures cannot satisfy these gates. |
| Activity leases, crash recovery, audit and backup restoration | Required guarantees with partial component evidence | Whole-stack failure, restore and resource tests remain open. |

Evidence: [provider plan](plans/provider-registry-acp.md), [recorded component checks](experiments/provider-registry-verification-2026-10-18/production-acceptance/2026-10-19/README.md), and [latest guest failures, aborted attempt and cleanup](experiments/provider-registry-verification-2026-10-18/production-acceptance/2026-10-19/guest-composition/README.md). Those records do not establish production verification on a physical NixOS host.

The [OptChat journal spike](verification/optchat-durability-2026-10-19/README.md)
adds bounded Linux/PostgreSQL proof for consistent snapshot reads, concurrent
client admission, raw-history zoom/reload, interrupted summary recovery and
per-summary budget checks. It uses the existing journal and grants no guest,
optimizer or summary independent authority. Actual machine stop/start and whole
process/storage recovery remain unqualified; no new continuous-workspace UI or
production qualification follows from these tests.

## Next milestone: physical infrastructure proof

The next architecture acceptance milestone is one explicitly authorized physical NixOS host with working KVM, Firecracker and persistent ZFS-backed guest disks. No host destination or credentials are inferred from this requirement.

1. Freeze host configuration, hardware/architecture, NixOS/kernel/KVM/Firecracker/ZFS versions, Hearth binaries, image identities and storage topology. Record capacity, device ownership and rollback/recovery procedures before fault injection.
2. Through the real supervisor, create and boot one disposable guest. Write numbered, hashed fixtures; explicitly flush committed fixtures to durable storage and record their expected values. Record the guest UID and disk/machine identity.
3. Stop/start the guest and perform an authorized controlled host reboot. Prove the same disk, committed bytes and correct identity return; retain lifecycle and storage evidence.
4. On that dedicated test infrastructure, inject guest/VMM and host crashes at declared write/lifecycle boundaries. Verify committed data according to the documented flush contract; distinguish uncommitted writes, storage recovery and uncertain operations. Reconcile actual VMM/disk state without duplicate writers, automatic formatting, silent rollback or blind effect replay.
5. Record actual cold/warm boot and stop times, CPU, memory, disk growth and I/O, plus logs, failures and cleanup. These are measured inputs, not hosted-pricing assumptions. Leave production qualification open when any required result is missing.

After that proof, validate the supervisor's full create/stop/start/resize/clone contract, person-bound identity and authorization, AHP/vsock durable execution, the attributed keyless gateway, then complete crash/audit/backup-restoration and resource benchmarks. The detailed [ordered gates](plans/provider-registry-acp.md#required-architecture-validation-order) remain the acceptance sequence. Early physical crash tests establish the storage foundation; they do not close later whole-stack recovery gates.

## Scope and release boundaries

One codebase supports customer-operated OSS and Hearth-operated infrastructure. Hosted pricing, utilization forecasts, subscription allowances, overage rates and margin estimates remain outside this canonical specification until measured Firecracker/ZFS/CPU/memory/I/O results support a separate economic model. No price or utilization assumption is an architecture guarantee.

Commit, push, release and native production enablement remain blocked. Separate Nix build integration remains blocked pending explicitly authorized dedicated-builder access, with no fcnest builder fallback. Existing guest image locks and scoped fixture authorizations are unchanged. This architecture contract authorizes no new host crash, deployment, credential use or infrastructure purchase.
