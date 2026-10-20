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
