# Hearth-owned provider registry and ACP adapters

Status: phases1–6 are authorized. Registry/defaults/immutable selection and synthetic dispatch have functional verification. The latest continuation passed control98, guest43, ACP13, privileged root16, bundle/state10 and provisioned Hearth Firecracker guest16. The current measured native adapter candidate passed Linux74/types, baseline22, admission/policy3, Codex running-effect3 and managed Claude3 after retained failures and fixes. Exact scope/artifact/cleanup evidence is in the [October19 acceptance report](../experiments/provider-registry-verification-2026-10-18/production-acceptance/2026-10-19/README.md). Complete person-certificate guest dispatch with production gateway accounting, approval/effect recovery, client projections and rollout remains open; the human authorized the narrow guest-only forced-relay certificate fixture on October19, and its production composition smoke is in progress. The latest unconditioned guest run failed during root admission before model calls; the current acceptance investigation records cache conditioning separately from cold-start qualification. The latest retry stopped at the4GiB Mac storage floor before certificate issuance/vendor execution and cleaned up; sufficient storage headroom is required before another guest run. Native providers remain disabled. Commit/push/release remain blocked. Nix remains separately blocked on dedicated remote-builder access, with no fcnest builder fallback.
Date: 2026-10-18. Updated: 2026-10-19. Version: 1.2.

**Prototype — later repair/readiness continuation:** native preparation now
reserves the full current request and JSON escaping within the existing prompt
bound, explicitly constrains/persists the OptChat view under its lock/lease, then
uses the existing summarizer and final refusal. Actual-source macOS component
checks and three isolated red proofs are recorded in the
[repair evidence](../verification/repair-2026-10-23/README.md#native-prompt-boundary-repair).
The [combined Linux candidate](../verification/combined-native-2026-10-24/README.md)
now exercises the locked preparation/view-persistence transaction and cancellation,
with passing workspace/synthetic tests and four caught defects. Complete native
execution, checkpoint/resume, serving composition, physical qualification and
provider enablement remain open. Its local commits were authorized on October 24;
push and deployment still require explicit approval.

## Required architecture validation order

The [canonical architecture contract](../ARCHITECTURE.md) defines PostgreSQL authority, ZFS durability, per-person isolation, protocol boundaries, activity leases and evidence labels. The next acceptance milestone is the physical NixOS + KVM + Firecracker + ZFS proof with stop/start persistence and declared crash tests. Hosted pricing and utilization hypotheses are outside that contract.

User-directed order, added October19. These are sequential architecture acceptance gates; the provider implementation phases below remain work packages. Lower-layer failures prevent claiming the higher-layer architecture is validated. Isolated tests and interim fixtures may continue, but do not satisfy an unmet prerequisite or authorize rollout.

| Order | Validate on the real stack | Required evidence | Purpose for Hearth |
|---|---|---|---|
| 1 | A real NixOS host running Firecracker with persistent ZFS-backed guest disks | Record host/kernel/Firecracker/ZFS versions and storage topology; boot an actual guest; write data; stop/start the guest and restart the host; prove the same durable disk/data returns. Retain exact image and binary identities. | Establish the machine and storage foundation on which every higher guarantee depends. |
| 2 | A host supervisor that reliably creates, stops, starts, resizes and clones machines | Exercise each operation and retry/failure path through the production supervisor. Verify persistent state, filesystem growth, independent clone writes, new machine identities and cleanup of owned processes/devices. Preserve the source machine and reject unsafe transitions. | Make machine lifecycle operations dependable and reviewable. |
| 3 | Identity enforcement: per-person accounts, short-lived machine-scoped SSH certificates and authorization | Prove the correct UID/workspace, exact machine/person certificate scope and expiry, wrong-person/wrong-machine rejection, revoked membership behavior and action authorization. Cloning must not copy identity or expand access. | Keep every action attributable to an authorized person on the intended machine. |
| 4 | Durable thread execution through AHP/vsock, with OptChat in PostgreSQL and pi-durable on ZFS | Exercise the actual AHP client/control path and authenticated machine-bound vsock guest path; persist OptChat state in PostgreSQL and pi-durable state on ZFS; kill/restart runners and reconnect clients; prove ordered replay, epoch fencing, persisted approvals and no automatic replay of uncertain effects. Define and test the PostgreSQL/ZFS checkpoint/restore boundary before migration. | Let work and context survive process, connection and machine interruptions while Hearth retains thread authority. |
| 5 | A keyless model gateway with per-person attribution and enforceable limits | Send real native-adapter requests through machine-bound ingress; prove person/machine/thread attribution, authorization, reserve/settle accounting, rejection at limits, concurrent requests, expiry/revocation and explicit unknown/error outcomes. Verify no provider key enters the guest. | Provide accountable model access and enforced spending limits under Hearth's control. |
| 6 | Crash recovery, audit integrity, backup restoration and real resource-consumption benchmarks | Inject process/guest/host failures; verify signed cleanup evidence, audit ordering/integrity and stale-epoch rejection. Restore PostgreSQL plus ZFS state from backups into an isolated environment and prove consistent recovery. Measure cold and warm startup/admission, CPU, RAM, disk growth/I/O, latency and model charges under stated workloads; record failures and capacity bounds. | Demonstrate that the system can recover, be audited and be operated within measured resource limits. |

Authority and storage are non-negotiable: PostgreSQL owns thread state, permissions, approvals and the authoritative execution journal. ZFS persists machine/workspace and qualified pi-durable data; the control plane records durable references and execution outcomes. Guest state cannot independently declare a tool call successful. Gate4 must reconcile both stores without blindly replaying uncertain operations. Native-provider checkpoint files alone do not satisfy pi-durable qualification. Every managed agent/tool executes under the initiating person's Unix identity, including shared machines, with no shared team UID or ambient root authority.

AHP and vsock protect different boundaries: AHP serves clients; the guest execution channel uses authenticated, machine-bound vsock. The current short-lived-certificate/fixed-SSH-relay ACP smoke is interim transport evidence and does not satisfy the vsock gate. The current nested Ubuntu fixture is useful development evidence and does not establish the required NixOS-host gate. Warm-conditioned functional results cannot satisfy cold-start/resource qualification.

Current execution continues to isolate native approval, gateway accounting and conservative recovery failures. Production architecture acceptance must then be recorded in the order above. Commit, push, release and native production enablement remain blocked. The separate Nix integration remains blocked on dedicated remote-builder access; this plan adds no fcnest builder fallback, host credentials or deployment authorization.

## 1. Goal and definition of done

Let a person choose Hearth's built-in agent, Codex, or Claude Agent for a Hearth thread through a small provider registry and Hearth-owned ACP adapters. Hearth retains authority over machines, identity, authorization, durable threads, approvals, verification, gateway credentials and spending.

"Our own adapters" means Hearth maintains the ACP translation and integration code. Use documented vendor interfaces and pinned official protocol/agent SDKs; do not import Intent's daemon, provider registry or third-party ACP adapter packages. Do not reimplement the providers' coding-agent loops or infer their terminal UI output.

Done means:

- Existing built-in threads retain their behavior and default selection.
- An authorized person creates an external-agent thread on an authorized machine, streams output, approves/denies supported actions, cancels and reconnects from another client.
- Provider processes and every file/terminal callback operate in the correct guest account and workspace, never on the control-plane filesystem.
- Hearth records provider bindings, turns, approvals, results and recovery state in its own journal. Provider session files cannot confer authority or replace that journal.
- Restarts and dropped connections cannot silently repeat an uncertain side effect. Recovery explicitly distinguishes exact native resume, checkpoint recovery and new context-based continuation.
- Image-installed adapters work without first-run package downloads. Provider requests use Hearth's gateway with person/machine/thread attribution; provider keys never enter guests.
- A provider is enabled only after its enforcement, recovery and compatibility checks pass. Unknown/unsupported capabilities are unavailable, not simulated.

Initial scope: one managed session per external thread, text prompts, streaming text, tool lifecycle, permission requests, cancellation and qualified same-provider resume on Linux NixOS/Ubuntu. Add attachments, modes/model switching and forks after capability-specific tests. Provider switching creates a new Hearth thread with explicit context transfer; it is not transparent session resume.

## 2. Grounding and dependencies

Inspected HEAD: `6c2267a72a9c554050fe8e9f23e1cc4f350d79c1`. The working tree contains concurrent changes; recheck each seam before implementation.

| Existing seam | Evidence | Consequence |
|---|---|---|
| Configured HTTP model routes for the built-in agent | `crates/hearth-control/src/models.rs` | Keep model routes distinct from agent runtime/provider selection. |
| Durable thread journal, row leases, uncertain-call recovery | `crates/hearth-control/src/threads/{mod.rs,journal.rs,calls.rs,run.rs}` | Extend these mechanisms; do not add a separate authoritative session store. |
| Hearth verification runs before successful completion | `threads/run.rs` | A provider stop/end-turn is not proof that the task passed verification. |
| AHP clients consume journal projections and recheck access | `crates/hearth-control/src/ahp_host/{mod.rs,project.rs}` | Preserve AHP outward-facing behavior; ACP is an internal agent interface. |
| SSH exec currently captures capped command output and terminates process groups | `crates/hearth-control/src/sshexec.rs` | Reuse identity/host-key handling, but build a separate duplex supervised process seam for ACP. |
| Accounts/gateway/session telemetry are active slice-3 work | `docs/plans/slice-3-keyless-models.md` | Reconcile account cutover and gateway/budget gates; their design is not evidence that all protections are built. |
| Current slice-3 plan defers managed ACP threads to third-party adapters | same plan, deferred section | This proposal supersedes that future choice only; update the cross-reference when implementation begins. |

Production enablement depends on working guest accounts, authenticated guest transport, short-lived gateway grants and enforced reserve/settle budgets. Registry, codecs and synthetic adapter tests can proceed first. No provider-account sign-in or paid API test is needed to produce this plan; live tests follow the existing slice-3 authorization rules.

## 3. Architecture and ownership

```text
Browser / CLI / IDE
        | existing Hearth HTTP/AHP
        v
hearth-control
  identity + authorization + machine wake/placement
  thread journal + approvals + leases/fencing + verification
  provider registry + runtime dispatch + gateway/ledger
        | authenticated, framed, supervised duplex channel
        v
guest process supervisor, running as the thread's person
        | fixed installed executable, scoped workspace, minimal environment
        v
Hearth-owned ACP server
  shared ACP lifecycle / correlation / compatibility layer
        +-- Codex backend -> pinned codex app-server over stdio
        +-- Claude backend -> pinned official Claude Agent SDK

ACP updates/callbacks -> Hearth validation/policy -> durable events -> client projection
```

Ownership contract:

| Hearth owns | Provider/adapter supplies |
|---|---|
| Machines, accounts, workspace selection, admission and revocation | Coding-agent reasoning within that admitted guest session |
| Canonical thread/run IDs, history, ordering and completion status | Opaque native session IDs and observed tool/response events |
| Approval policy and exact granted scope | Requests for permission and execution outcomes |
| Model route allowlists, grants, budgets and billing ledger | Supported model/config descriptions and usage hints |
| Session retention, checkpoint records and recovery decisions | Documented session export/load implementation |
| Verification and task completion | Candidate final answer and turn stop reason |

The adapter does not receive host RPC authority, control-plane DB access, signing keys or provider API keys. Provider-native subagents, background automation, plugins, external MCP servers and automatic config discovery remain disabled unless their execution and authority can be separately mediated. A provider's mode flag cannot grant more permission than Hearth.

## 4. Proposed decisions

### PR-D1 — separate runtime providers from model routes

Add an operator-managed, versioned Rust registry with stable runtime IDs: `builtin`, `codex`, `claude_agent`. Preserve `ModelConfig` for model endpoints/prices. A model route must be compatible with the chosen runtime and allowed for the team; availability does not grant access.

Each provider descriptor includes its ID/display name, execution kind, installed artifact reference, supported OS/architecture, adapter/vendor/protocol versions, configuration schema and policy profile digest. Capabilities describe concrete operations: prompt content, load/resume, model/config options, fs/terminal callbacks, permission mediation, cancellation and native session export. Avoid opaque arbitrary flags and provider-specific fields spread through thread code.

Keep deployment facts separate: installed/compatible, disabled, unavailable with a reason, and last successful probe. Effective capabilities are the intersection of the qualified descriptor, negotiated ACP capabilities and Hearth policy. A missing capability is unsupported. Repositories and prompts cannot register executables, alter launch environments or expand policy. Do not discover adapters by executing arbitrary PATH entries or download an external agent registry automatically.

### PR-D2 — one Hearth-owned adapter package, two backends

Proposed shape: Rust registry/client in the control plane; a small TypeScript package in `adapters/acp/` for the shared ACP server and vendor backends. This gives Claude its official TypeScript Agent SDK without a custom reverse-engineered subprocess protocol. Codex uses its documented App Server, not another ACP package. TypeScript is confined to the guest adapter package; core Hearth ownership remains Rust.

Use a pinned official ACP SDK where practical, with protocol fixtures shared across Rust and TypeScript. Start with ACP v1, currently documented as latest; v2 is draft. Enable only methods the selected versions actually support. Final package versions and platform artifacts are established by phase 0.

### PR-D3 — add a runtime seam without replacing the built-in loop

Introduce a narrow driver contract for start/attach, prompt, cancel, approval response, bounded event stream, checkpoint and shutdown/join. Define typed launch context and events; do not turn every provider into the built-in HTTP `Model` abstraction.

Dispatch built-in threads to the existing loop unchanged. External drivers normalize events into the existing lifecycle/journal and call shared policy/verification services. Do not run Hearth's model-tool loop around a vendor loop. OptChat remains the built-in agent's context mechanism; native runtimes manage their own qualified context. Hearth's transcript/context transfer does not pretend to reconstruct hidden provider state.

### PR-D4 — supervise a live guest session

The current SSH command collector is not a full-duplex ACP transport. Add an authenticated, size-bounded framing/supervision layer using Hearth's per-person SSH certificates and pinned host keys initially, or the established slice-3 guest channel once available. Keep protocol stdout separate from diagnostic stderr. Support concurrent server requests while a prompt is pending, strict IDs, timeouts, backpressure and bounded queues.

Bind every process and callback to team, person, machine, thread, run, workspace and lease epoch. Run a protected supervisor with a minimal environment, fixed executable and provider process group/cgroup. File/terminal requests resolve on the guest under that account; no control-plane path is implicitly accessible. Protect against workspace escape and symlink races at the actual guest execution boundary. Adapter claims are untrusted input, not identity evidence.

Keep the VM awake while a native provider process is active, including model waits. Only release the machine's activity lease after a proven checkpoint-and-stop or completed shutdown. Native session pause is not the same as Hearth's current ability to idle between individual tool calls.

### PR-D5 — approvals cover execution, not just ACP prompts

ACP permission requests are one signal, not proof that every native tool is mediated. Qualify each backend against a coverage matrix: reads, writes, shell commands, network, native MCP, hooks/plugins, background tasks and subagents.

For each effect requiring Hearth approval, persist the request before granting it. Bind approval to exact normalized parameters/scope, person, thread/run, policy version, expiry and lease epoch. Recheck access immediately before execution; changed parameters require a new decision. Cancellation, revocation or lost connectivity denies new execution. Never interpret an unknown native permission request as allow. Do not silently convert a one-call approval into a vendor session-wide grant.

For Claude, use supported SDK pre-tool interception plus permission controls; `canUseTool` alone is not sufficient because vendor permission evaluation includes other rules/modes. For Codex, prove App Server command/file/network permission behavior under the pinned sandbox configuration. An approval event is not itself an OS sandbox. If a native path cannot satisfy Hearth's policy, disable that capability or block that provider/mode; never use broad bypass options to make the smoke pass.

State the guest tamper boundary honestly: a person with root in a guest can tamper with its runtime and telemetry. Do not claim every independently launched in-guest command is mediated by ACP. Hearth's control-plane permissions, gateway accounting and absence of host credentials must remain protected even if the guest runtime is compromised; missing or inconsistent managed-session evidence marks the run interrupted/unmanaged rather than verified.

### PR-D6 — durable Hearth history and explicit recovery limits

Persist the provider selection, descriptor/artifact digest, versions, policy snapshot and model route on the thread/session binding. Do not repurpose `threads.model` to mean an executable. Store opaque native session IDs separately from Hearth IDs, scoped to the person/machine/thread. New clients continue to reconnect through Hearth journal sequence numbers.

Persist canonical messages, tool/permission state, terminal reasons and checkpoint acknowledgments before projecting them. Streaming text may use coalesced durable chunks or the current ephemeral-delta policy, but the UI must distinguish uncommitted text; completed messages and actions cannot rely on an in-memory stream. Replay/load notifications must be identified as history and cannot create duplicate tools, approvals or turns.

Archive documented native session state to Hearth-controlled, access-scoped storage with checksums/version markers. Guest copies are working state. Exclude provider credentials/auth caches; do not archive an entire home directory. Atomic checkpoint publication records only successfully stored state. Exact resume is available only where export/restore is proven; otherwise preserve the transcript and block or offer an explicit new continuation.

On control-plane/adapter failure, fence old epochs and reconcile provider processes, active turns, pending permissions and checkpoint watermarks before resuming. An uncertain effect is never automatically retried. Do not claim exactly-once external execution; provide stable event identity and conservative recovery. Connection loss prevents new side effects and expires/kills the old process lease; already-started work can remain uncertain.

### PR-D7 — completion, identity and money remain Hearth's decisions

A native end-turn ends the reasoning attempt, not the Hearth task. Run Hearth's configured verification through its existing authorized execution path and record its actual result. Failed verification can start another bounded provider turn with the failure; stop on budget or configured attempt limits. Cancelled/interrupted/failed attempts never become success through a late final notification.

Use only Hearth-managed model routes and short-lived guest grants. Do not inherit subscription auth, arbitrary endpoints or provider secrets from homes/environment. Gateway reserve/settle accounting remains authoritative; ACP/SDK usage is telemetry, never a second billing source. Provider model lists are descriptions intersected with route allowlists; context occupancy and subscription quotas are not inferred from thread token totals.

## 5. Sequential implementation roadmap

### Phase 0 — backend feasibility and policy proof

Freeze source/version candidates and coordinate the Linux test environment. Read the matching vendor schemas/SDK types. Record exactly which config files and managed requirements each backend loads.

Build disposable adapter skeletons with a scripted ACP client and synthetic vendor processes. Then qualify one real pinned Codex App Server and one Claude SDK runtime against a scripted local gateway, without provider accounts. Add the missing Responses test server behavior if required. Do not confuse fake transport coverage with vendor enforcement proof.

Proof matrix: initialize/version negotiation, new session, text stream, denied write/shell/network, approved write, cancellation, unknown request, reconnect/load, native state export, policy override attempts, and gateway configuration. Prove native subagents/background work are disabled or mediated. Confirm code/config cannot execute host commands via callbacks.

Gate: compatibility report with allowed/unsupported capability matrix and transcript fixtures. Any provider failing approval or gateway policy remains disabled; the other may progress independently. Choose exact versions and official SDK dependencies here, not from an assumed version in this plan.

### Phase 1 — registry and runtime dispatch

Add `crates/hearth-provider-registry/` as a small Rust leaf module/crate with typed descriptors, IDs, configuration validation and capability resolution. Add provider selection with built-in default to thread creation, routines and teammates as applicable. Resolve model/runtime compatibility before allocating a session.

Add the runtime seam and a deterministic synthetic external driver without changing built-in execution. Publish disabled/unavailable reasons through authenticated discovery. Pin descriptor/policy digests per thread. Allocate additive migration versions only after inspecting current tree; versions through `0017` were present during inspection.

Gate: existing built-in lifecycle tests pass; old thread records/clients still select built-in; unknown provider, incompatible route and unauthorized provider selection are rejected. Fresh/upgrade database tests pass. Guard regressions are demonstrated red without the guards.

### Phase 2 — ACP client and supervised guest process

Add `crates/hearth-acp-client/` and a focused duplex guest-session module in `hearth-control`. Implement bounded ACP v1 initialization, session/new, prompt/update, permission requests and cancellation, plus negotiated optional load/config methods. Track directional request IDs and route errors explicitly. No raw ACP stream goes directly to the browser.

Implement guest account/workspace binding, process lease, cancellation escalation and shutdown/join. Reuse existing certificate issuance and host-key validation without repurposing the capped command collector. Keep heartbeat and policy control outside any blocked prompt handler. Fail closed when journal/authorization services are unavailable.

Gate: real guest synthetic adapter streams concurrently with permission callbacks; malformed/oversized frames, stalled peer, flooding, duplicate replies, lost lease and wrong-thread callbacks cannot escape scope or deadlock. Cancellation kills/joins owned processes, including background descendants, or reports unresolved cleanup. Machine stays awake until those processes are accounted for.

### Phase 3 — Hearth-owned Codex backend

Implement ACP-to-App-Server initialization, session/turn mapping, model selection, text/tool updates, command/file/network permission requests, errors and cancellation. Generate protocol schemas from the pinned Codex executable. Map native resume only after export/restore proof; do not forward experimental methods by default.

Enforce gateway/provider requirements, bounded sandbox/approval settings and disabled unmediated subagents/plugins/MCP. Keep native item/request IDs for correlation without treating them as Hearth identities.

Gate: supported allow/deny paths have observable filesystem/network effects; denied actions have none. One real guest turn reaches the scripted Responses gateway, produces durable Hearth events, passes independent verification and cancels cleanly. Replay/load does not duplicate actions or accounting. Backend is opt-in until phase 5 recovery passes.

### Phase 4 — Hearth-owned Claude backend

Implement the shared ACP server backend using the pinned official TypeScript Agent SDK. Map SDK sessions, streamed messages, tool lifecycle, pre-tool hooks, permission callbacks, interruption and terminal results. Do not scrape terminal text or wrap a third-party ACP adapter. Use user-facing naming consistent with the official SDK guidance.

Prove Hearth's managed custom gateway/auth helper behavior under the SDK, not just under the interactive CLI. Disable unreviewed repo/user hooks, plugins, MCP and auto-permission modes; allow supported repo instructions as data without giving them policy authority. Do not modify protected provider message bodies for convenience.

Gate: same contract suite as Codex, including attacks against inherited allow rules, mode changes, edited tool parameters and hidden background work. Show each permission-required effect goes through a persisted Hearth decision. Missing checkpoint support means resume stays disabled, not advertised.

### Phase 5 — recovery, approvals and client projection

Integrate session bindings, deduplication, run fencing, checkpoint storage and pending-approval recovery with the existing thread lease/journal. Connect normalized provider events to AHP projections and current browser/CLI views; unknown protocol extensions do not acquire authority.

Test failure before/after approval persistence, after grant delivery, during a native tool, after tool completion before acknowledgment, during checkpoint upload and after Hearth restart. Test machine stop/crash, policy change, revoked person/team access, missing native state and out-of-order terminal events. Treat provider forks/clones as new authorized bindings; never copy active session grants or assume a ZFS clone forks native session state correctly.

Gate: reconnect from another device shows the same committed history, no duplicated tool execution, no repeated billing and explicit interruption/uncertainty. Native export/restore supports only qualified same-provider/version recovery. The configured verification gate remains authoritative for completion.

### Phase 6 — images, rollout and operations

Package both adapters, Node runtime, SDKs and vendor binaries with exact versions and integrity hashes in image builds/prebuilds. No runtime npx installation or auto-update. Add a provider/image compatibility manifest and build-time conformance canary. Keep provider artifacts independent from private repo prebuild contents.

Roll out synthetic provider -> opt-in Codex -> opt-in Claude -> selected teams after recovery passes. Show runtime provider separately from model; show unavailable/unsupported features honestly. Expose explicit context transfer rather than an in-place provider switch. Track launch/cancel latency, active sessions, approval waits, failures, checkpoint age and compatibility errors; do not log credentials or unbounded private content.

Rollback disables new launches by registry version and drains/cancels affected runs. Preserve history/native recovery artifacts and the last compatible image. Do not silently switch providers or delete active sessions. Live paid/vendor tests occur only under existing user authorization and are distinct from synthetic acceptance.

Gate: offline image launch, gateway attribution/budget exhaustion, per-person access/revocation, lifecycle/recovery smokes and registry rollback pass on each claimed OS/architecture. Keep unsupported platform/provider combinations disabled with a reason.

## 6. Proposed change map and acceptance ownership

| Responsibility | Paths | Main proof |
|---|---|---|
| Registry and capabilities | new `crates/hearth-provider-registry/` | Unknown/default/disabled/route/capability behavior |
| ACP wire client | new `crates/hearth-acp-client/` | Protocol conformance, bounded duplex traffic, cancellation |
| Owned adapter server/backends | new `adapters/acp/` | Shared fixtures plus real pinned vendor contract tests |
| Runtime integration | focused `hearth-control` modules; `threads/`, authz, model routes | Built-in parity, identity, permissions, completion, budgets |
| Durable bindings/checkpoints | additive DB migrations and scoped artifact storage | Fresh/upgrade DB, crash matrix, no replay of uncertain effects |
| Guest supervision | new duplex process seam; existing SSH/account infrastructure | Guest-only paths, fenced process lease, descendant cleanup |
| Client surfaces | AHP projector, CLI, console | Same journal on reconnect; honest provider/model/status choices |
| Packaging/runbook | images/build tooling and new provider smoke scripts | Pinned offline dependencies, compatibility/rollback evidence |

Implement sequentially in an isolated candidate where practical; preserve all unrelated dirty work. Owners above are responsibilities, not parallel-agent assignments. Create modules before declarations and keep protocol, policy and provider mappings separate. Do not build a dynamic plugin platform for the first three providers.

Use public-seam behavior tests with synthetic external processes; every async test owns/joins work. New authorization/recovery guards require a demonstrated red proof. Run nonzero selected tests, relevant Rust/TypeScript checks, fresh/upgrade migrations and real guest smokes proportional to each slice. Recheck hooks before committing; report passed/failed/skipped exactly. Coordinate VM sync, which currently replaces its checkout, before running existing Lima scripts.

## 7. Risks and fallback

| Risk | Response |
|---|---|
| Native runtime executes outside its approval callback | Qualification blocks that mode/provider; enforce guest OS boundary and supported pre-tool controls. |
| Native session state is incomplete/unavailable | Preserve Hearth transcript, mark interruption, offer explicit new continuation; never pretend exact resume. |
| Callback executes on control-plane filesystem | Guest-scoped executor only; cross-boundary path/identity tests block release. |
| Provider config overrides gateway or permissions | Managed settings plus effective-config tests; no enablement on an unproven precedence chain. |
| Late events from a superseded process | Epoch fencing and scoped IDs; reconcile before any new prompt/action. |
| Long-lived provider prevents idle stop | Explicit machine activity lease and checkpoint/stop contract; measure idle cost. |
| Registry grows into arbitrary execution configuration | Compiled/vetted descriptors, immutable artifacts and a small backend set. |
| Native usage causes double billing | Gateway ledger alone settles spend; ACP/SDK events remain correlated telemetry. |

## 8. Immediate queue and plan control

1. Reconcile the current account/gateway cutover status and choose a clean source snapshot for adapter qualification.
2. Pin ACP v1, official SDKs and vendor binaries; record exact supported schemas/config semantics.
3. Build synthetic vendor/ACP fixtures and run phase-0 native permission/gateway probes.
4. Ship registry plus synthetic external driver with built-in parity.
5. Deliver Codex, then Claude, each blocked on its own enforcement/recovery gates.

Phase 0 now has pinned candidates, an executable synthetic peer, native scripted-gateway probes and a captured synthetic transcript; its remaining qualification is listed below. Phases 1–6 are now authorized for implementation; the verified and outstanding scope is recorded below. Record evidence, status and changed assumptions after each phase. Revise affected slices when protocol/config semantics or recovery capabilities contradict this plan. Do not convert a failed compatibility experiment into relaxed security defaults.

## Implementation evidence, 2026-10-18

The user’s later “well fix this” request authorizes the six implementation phases. Earlier account-cutover handoff text limiting that coordination slice remains historical; it does not describe the scope of this later request. Commit, push, release and Nix restrictions remain in effect.

| Slice | Current evidence | Remaining gate |
|---|---|---|
| Registry and defaults | Typed closed IDs, capability intersection, immutable bindings, authenticated discovery and thread/routine/teammate selection; six initial leaf cases and 43 Linux/PostgreSQL lifecycle/selection/migration cases passed. | Alternate-API fixture constructor regression GREEN is queued. Native descriptors remain disabled. |
| Synthetic runtime | Nine Linux/PostgreSQL cases passed; removing program-drift, failed-cursor, uncertain-callback and publication-order guards produced focused failures, followed by restored GREEN. | This feature-only fixture grants no native execution or guest containment. |
| ACP client and SSH | Thirteen bounded ACP leaf cases, seven synthetic stdio cases and five real SSH duplex cases passed. | Full ACP client/root guest/native integration and trustworthy remote cleanup receipt. SSH exit is not an attestation. |
| Signed guest lease and root supervision | Twelve lease and six layout cases passed; actual root supervision passed six cases. Expired renewal, restart cleanup and disconnect cleanup regressions failed when their protections were removed, then passed when restored. | Explicit native RootService bundle/state/cleanup qualification now passes root10 and selected Claude3; production guest/runtime integration remains open. |
| Actual guest | Six supervision cases passed in a Hearth Ubuntu Firecracker guest with an explicit checksum-verified offline Ubuntu system-bus prerequisite. | Stock image lacks this prerequisite; declare the image/runtime contract. Guest image lock unchanged; native execution and other OS/architecture combinations remain unqualified. |
| Native adapters | Complete artifact independently verified; package57 and installed baseline22 passed. Historical running-effect suite6/9 exposed three Claude failures. The repaired signed RootService path now passes those three selected cases3/3 with running UID25000 effects and authenticated complete-cleanup receipts; root10 and bridge16 checks also pass. Original failures/assertions remain retained. | Full production guest/gateway/approval/recovery qualification. ACP cancel alone and exact native resume remain unsupported/unqualified; providers remain disabled. |
| Gateway accounting/grants | Final integrated98 passed: usage7, accounting33, grants9, meter9, proxy15, migrations7, runtime9 and sessions9. Financial/usage audit regressions and startup/periodic manager guard counterfactuals failed before fixes/restoration and passed afterward. Registry leaf7 also passed. | Production machine-bound transport remains unimplemented. The storage incident is recovered; complete rebuilt artifact independently verified and Linux57 passed. Installed baseline22 passed; the three historical Claude command-survival failures now pass through explicit managed RootService cleanup, which does not qualify production gateway ingress or native resume. |
| Durable external sessions | Nine session/publication cases passed, including idempotent replay, expiry/access fencing and conservative refusal of uncertain replacement. | Persisted native decisions, root cleanup receipts and full native crash/restart/recovery journal projections. |
| Client surfaces | CLI provider checks8 and existing regressions6 passed; console tests50, TypeScript and production bundle passed (chunk-size warning retained). | Actual provider browser/AHP acceptance and rollback qualification. |

Detailed evolving evidence and exact limitations are recorded in [the verification report](../experiments/provider-registry-verification-2026-10-18/README.md). Rust control integration uses release opt-level0 for functional checks, not optimized performance qualification. Root and OMP serialize fcnest builds/probes. No paid calls, commit, push, release, Nix build or native provider enablement has occurred. The remaining checks represent executable implementation/verification work, not a missing authorization for broader feature work.

## 9. Primary sources and evidence limits

Consulted 2026-10-18; version-specific claims must be verified against pinned artifacts.

- [ACP initialization](https://agentclientprotocol.com/protocol/v1/initialization), [session setup](https://agentclientprotocol.com/protocol/v1/session-setup), [transports](https://agentclientprotocol.com/protocol/v1/transports): negotiation and supported surface; informs PR-D1/2/4.
- [ACP tool calls](https://agentclientprotocol.com/protocol/v1/tool-calls), [cancellation](https://agentclientprotocol.com/protocol/v1/cancellation): permission/lifecycle mapping; informs PR-D5 and client tests.
- [Codex App Server](https://learn.chatgpt.com/docs/app-server): native schema generation, thread/turn lifecycle, permissions and interruption; informs phase 3. Documentation alone does not establish enforcement under Hearth settings.
- [Claude Agent SDK overview](https://code.claude.com/docs/en/agent-sdk/overview), [permissions](https://code.claude.com/docs/en/agent-sdk/permissions), [hooks](https://code.claude.com/docs/en/agent-sdk/hooks), [sessions](https://code.claude.com/docs/en/agent-sdk/sessions): official integration seam, permission ordering and session support; informs phase 4. SDK deployment/branding terms apply to that implementation choice.

The original plan was research only. The following implementation evidence supersedes that original evidence limit, not the production gates. This document does not claim exactly-once external execution, complete native resume, or existing slice-3 production readiness.

## 10. Phase-0 qualification evidence

### Pinned candidates and execution boundary

`adapters/acp/package-lock.json` pins registry artifacts and integrity hashes, including platform-specific vendor binaries. No third-party ACP adapter is installed. This is a private qualification package, not a production executable or an image-installation contract.

| Component | Candidate |
|---|---|
| ACP | v1, official `@agentclientprotocol/sdk` 1.9.0 |
| Codex | official `@openai/codex` 0.163.0, App Server stdio |
| Claude Agent | official `@anthropic-ai/claude-agent-sdk` 0.3.302, observed Claude Code runtime 2.1.302 |
| Validation/runtime | Zod 4.6.7; Node 24.21.0 on Linux aarch64 |

Source was copied to an isolated temporary directory in `fcnest`, and pinned dependencies were installed there with lifecycle scripts disabled, without replacing its Hearth checkout or using the destructive Lima sync. Native tests ran with loopback as their only network interface, a disposable HOME and an explicitly constructed environment. Privilege was dropped to the regular Linux user before any vendor code ran. A non-secret fixture token was used for the local Anthropic-shaped endpoint; no provider account, subscription login, provider credential or paid API was used.

This was Linux-host qualification, **not execution as a Hearth guest person**. The namespace prevents external network access; it is not filesystem or tenant isolation. Another session's verification used the same VM; final runs were limited to 768 MiB, 50% of one CPU and low I/O weight. No other session's process or checkout was stopped or modified.

The actual pinned Codex executable generated its JSON Schema with `app-server generate-json-schema`. SHA-256 of `codex_app_server_protocol.schemas.json`: `408e09849d5d4931992a4227a7f3eb80b15d24901f84aca0562e816634651a82`. Generated schema trees were inspection artifacts, not a second checked-in protocol implementation. Native App Server schema versioning is separate from ACP v1.

### Observed behavior and limits

| Surface | Observed proof | Not established |
|---|---|---|
| Synthetic ACP | v1 initialize/new session, streamed text, permission callback while prompt is outstanding; allow writes exact fixture bytes; deny/unknown option writes nothing | Vendor adapter behavior; durable approval authorization |
| Synthetic cancellation | Cancel while permission is pending; a later allow produces `cancelled` and no artifact | Native Claude cancellation; guest lease expiry and descendant reconciliation |
| ACP refusals | Unknown method and unsupported load return method-not-found; wrong session is rejected; incoming oversized frame rejected | Complete outgoing/inflight/queue limits, hard RPC deadlines and hostile-peer coverage |
| Codex native | Non-experimental initialize; real Responses requests to scripted route; streamed text; single-command accept writes exact artifact, decline writes nothing, cancel interrupts without an artifact; denied curl creates no request to the local probe | Every file/read/network/native-tool path; per-effect parameter binding; plugins/MCP/background/subagent coverage; config precedence against all sources |
| Claude native | Real SDK and Messages requests; pre-tool allow writes exact artifact; denied Write/Bash creates no artifact; denied WebFetch never reaches local probe; denied Read never returns the known fixture marker to the gateway | Every tool/path or hidden activity; native cancellation; full effective managed-policy precedence |
| Claude settings/tool availability | Explicit `default` mode observed; `settingSources: []` excludes repository allow rules and fixture env; paired project-enabled resolver sees them; Agent and unselected Bash/WebFetch are absent from the advertised tool set | Managed disk/IT policy isolation; runtime hooks/plugins/MCP discovery coverage beyond these sampled settings |
| Recovery and money | Synthetic load is explicitly unavailable; no runtime/provider was enabled in Hearth | Native export/restore, reconnect/replay deduplication, checkpoint durability, uncertain effects, gateway grants, reserve/settle accounting, independent Hearth verification |

The local gateway in `qualification/gateway.ts` is a bounded scripted **wire fixture**, based on the existing slice-3 Responses/Messages fixtures. It is not the authenticated Hearth gateway or a billing service. A native success/end-turn is not used as task-completion evidence; fixture effects are checked independently. These probes do not claim that vendor usage fields settle Hearth spend.

The official ACP SDK supplies incoming frame limits, but its eager NDJSON reader does not establish bounded dispatch queues; its outgoing serializer does not enforce that incoming limit. Request cancellation is cooperative, not a hard timeout. PR-D4 therefore still needs Hearth-owned supervision, inflight/queue/output bounds and deadlines; SDK installation alone does not satisfy it.

Claude's permission order can skip `canUseTool` for already-allowed tools, and omitting the SDK permission mode can select automatic behavior. The candidate explicitly sets `default`, removes unneeded tools, and uses a synchronous-result `PreToolUse` hook without a matcher. The sampled hook proof is not complete tool-coverage certification. `settingSources: []` also does **not** disable the managed-policy tier; `resolveSettings` is a settings report, not an authorization engine.

### Reproduction and gate

From `adapters/acp/`, install build-time dependencies with `npm ci --ignore-scripts`, then run `npm run typecheck` and `npm test`. On an authorized Linux host, `npm run qualify:native` creates a network namespace and drops back to the calling regular user before running the native probes. It needs `sudo`, `unshare`, `ip` and `runuser`; it never evaluates repository code as root. Every test owns and joins its child processes; native process groups are killed during cleanup. Native probes deliberately refuse a non-Linux host or an interface other than loopback. Do not run the command as root.

The fixture `qualification/fixtures/acp-v1-write.json` is a captured, successfully exercised synthetic exchange. Only session/tool IDs and the temporary working directory were normalized; directions, JSON-RPC IDs and ordering were retained. It is not a captured vendor session.

The cancellation regression was demonstrated red by temporarily removing the synthetic peer's pre-effect cancellation check: a late approval returned `end_turn` instead of `cancelled`. The guard was restored before final verification. An incidental string comparison against Codex's shell-rendered command was removed rather than pinned to quoting; artifact contents/absence and callback working directory remain the behavioral checks.

**Final exercised checks:** TypeScript passed; **5/5 synthetic protocol checks** and **10/10 native checks** passed through the package commands above. Direct root invocation and execution outside the network namespace were separately refused before running vendors. A separate synthetic subprocess smoke captured the transcript only after confirming the actual written bytes. Final process inspection found no remaining Codex, Claude or synthetic-peer processes. These counts exclude the deliberate red mutation, the interrupted VM check and the subsequently removed shell-rendering assertion. Generated schema dumps, temporary HOME directories and the isolated dependency installation were removed after proof; checked-in source, lockfile and transcript remain. No other session's artifacts were cleaned.

**Gate: not passed.** Both external providers remain unavailable to production Hearth threads. Complete the unqualified native cancellation/recovery, policy/configuration and background-tool coverage above, then implement the registry and synthetic runtime seam without enabling a real provider. Account cutover and authenticated guest transport/grants/reserve-settle remain separate prerequisites; these probes do not satisfy the Linux/PostgreSQL/Firecracker account-cutover gate. No migration, production runtime dispatch, commit or release was performed for this spike.


### Historical verification blocker, 21:28 UTC

Functional Linux/PostgreSQL98, registry leaf7, bundle metadata/root inventory20 and Mac UI55 checks passed within their documented scopes. Fresh native packaging then failed with read/write I/O errors; the new archive is incomplete. OMP released the window and stopped further allocation. Mac package-cache cleanup removed353.9MiB with in-use protections, but guest shell EIO persists. Recover at least3GiB backing space and guest readability, assess artifact integrity and scoped cleanup, then obtain a complete independently reviewed fresh artifact before the Linux57 and installed9+22 reruns. Native guest/gateway/recovery integration remains a separate unpassed production gate. No restart, provider enablement, commit or release occurred. Nix remains blocked on dedicated remote-builder access.


### Recovery and native requalification, 22:10 UTC

The coordinated normal restart succeeded; guest EIO is no longer the current blocker. A complete recovered bundle passed Linux57/57 package, type and shell checks, followed by independent full source/vendor/inventory/archive verification. Accepted manifest: `5c573aa83422ac5fa3843cc3249a625616323fb54c362930e52a1139cb8a2a50`; archive: `c63dbce4087adec4c241f605551d27baf994aad78af95beb1b45ae904ce811fb`. Only our archive-verified redundant expanded bundle was reclaimed. The separately authorized Secure Enclave chat reclaimed its own disposable target and released the VM. OMP has the serialized installed9+22 window with capacity, credential, network and resource bounds. Those native results remain pending; production guest/gateway/recovery integration, native enablement and release remain unqualified. Nix remains blocked on dedicated-builder access.


### Historical native qualification result, 22:30 UTC

Both suites ran exactly once against the independently reviewed recovered artifact: baseline 22/22 GREEN; remaining 6/9 with three Claude owned-command survival failures after cancel, disconnect and adapter crash. No skipped/cancelled tests or policy/test/pin changes. Source/package57 and full inventory/archive review passed; native production admission remains disabled. Final resource/harness cleanup reached zero, and the exact disposable root fixture account/stage was removed after ownership and retained executable-hash checks. fcnest remains running and the serialized VM window was returned to the P0 chat.

Next: integrate managed native descendant supervision and require root-observed cleanup before replacement/recovery; prove the three failed cases through the real managed path without relaxing their assertions. Machine-bound gateway ingress, persisted permissions, actual guest turns and durable native recovery/client projections remain open. These are implementation/proof gaps, not an authorization blocker. Commit/release remain blocked; Nix remains blocked on dedicated-builder access. See the linked verification report and sanitized native receipt for exact pins, counts, logs and limits.


### Managed cleanup qualification complete, 00:08 UTC on October 19

The requested Claude cancel/disconnect/actual adapter-crash cases now pass3/3 through the signed RootService, each with one selected passing test, zero failed/skipped/cancelled, real running UID25000 effect, absent completion and authenticated complete-cleanup receipt. Cancel includes root StopAndWait and checks the effect before disconnect. The unchanged production root pins passed10/10; the qualification bridge's shutdown regressions passed16/16 after14/16 RED and TypeScript passed. All eight executed qualification inputs match the freeze; the twelve bundled runtime inputs and archive/vendor pins remain unchanged. This is explicit outer-Linux RootService qualification, not native guest boot or full production gateway/recovery.

The explicitly authorized locked account/GID, home, entire stage and all case roots were removed; independent checks found zero UID processes/owned units and unchanged archive/binary hashes. fcnest was released to P0. Source, private audit notes, complete artifacts and the shared guest target remain preserved. See [the final audit](../experiments/provider-registry-verification-2026-10-18/managed-native-cleanup-final-20261018.json). No commit, push, release, provider enablement or Nix build occurred. Production acceptance gates remain open; Nix remains blocked on dedicated-builder access.
