# Heartbox: native disposable Hearth workers

Status: native backend qualified, owned source integrated, prior lab AgentBox tooling retired. Owner request: “own this part and remove agentbox make it our own called heartbox”. This supersedes AgentBox as the fleet's execution dependency. Historical AgentBox evidence and diagnostic storage remain evidence, not active backend support.

## Outcome

Heartbox uses Hearth's existing Firecracker/ZFS machine lifecycle, person-bound authenticated execution and host network policy. No AgentBox CLI, Hub, API, npm package or service is needed to provision, execute, recover or delete a new fleet worker. Hearth's existing PostgreSQL coordination, budgets, authorization, leases, artifact receipts, quarantine, verification and serial Git publication remain authoritative.

## Implementation

1. Add native Heartbox lifecycle and execution seams over Hearth Control and its host RPC. Persist a deterministic machine identity before remote create effects; keep uncertain creation and cleanup visible. Native worker IDs are bound to the fleet attempt and epoch, team and initiating person.
2. Create from an operator-prepared clean guest image. Transfer a complete committed repository bundle into a fresh per-person workspace; never clone a person's running canonical disk or import ambient host configuration/credentials.
3. Replace the fleet runtime/transport's AgentBox HTTP/CLI composition with Heartbox. Keep the existing scheduler, leases, task scopes, artifact-before-delete rules, recovery and publication pipeline. Preserve authenticated cancellation and explicit whole-machine shutdown evidence.
4. Register a forward-only migration for the Heartbox backend. Preserve historical rows without relabeling them as native resources; refuse new AgentBox environment creation and refuse interpreting old resources as Heartboxes.
5. Update active configuration, tests, operator documentation and UI-facing terminology. Remove obsolete AgentBox runtime adapters and qualification dependencies; retain historical verification archives.
6. Verify focused lifecycle/ownership/transport/workspace/recovery and database upgrade behavior, with meaningful removed-guard regression proofs. Run a real native worker journey and prove artifact survival, exact shutdown/deletion, and restricted egress.
7. Retire the installed AgentBox services/CLI from the qualified installation after native qualification, preserving retained stopped-worker diagnostics and operational history. Integrate only Heartbox-owned changes into the shared source checkout.

## Completion evidence

- Current source and serving configuration contain no active AgentBox dependency.
- Fresh and upgrade databases accept native Heartbox records while preserving legacy history; old resources cannot be mistaken for native resources.
- Workers execute as the admitted Unix identity and can neither fall back to the canonical machine nor bypass fleet lease/epoch checks.
- Clean bundle initialization, overlapping work, durable proposal collection, serial verification/publication, cancellation, uncertain-create recovery, retention and exact resource deletion pass appropriate tests.
- A real Firecracker/ZFS worker completes execution and lifecycle checks with explicit platform/transport evidence. Fixture success alone does not establish live qualification.
- Installed CLI/Hub services are stopped/retired only after evidence and diagnostics are preserved; rollback and source/runtime hashes are recorded.

The implementation uses an isolated snapshot of the shared checkout. Pre-existing Pact/native/OptChat changes are input provenance, not Heartbox edits. No unrelated shared source, running service, VM or retained diagnostic may be reset or broadly staged.

## Migration and operator contract

Migration 0060 (`heartbox`) extends the environment backend constraint without
changing migrations 0052/0053 or any existing row. A new INSERT guard refuses
`agentbox`, while the existing immutable backend/resource identity and
receipt/retention guards remain in place. Historical AgentBox environments stay
visible as AgentBox history and cannot be reinterpreted as Heartbox machines.
Fresh-schema and upgrade coverage lives in
`crates/hearth-control/tests/heartbox_migration.rs`; both tests passed on Linux.
The corrected retention upgrade fixtures also passed 11/11. Native guest qualification passed: one actual canonical/two-worker journey in 245.03 s, with identity, artifact/publication, deletion and calibrated egress evidence. Guard-removal proofs and initial failures are retained in the verification record.

The [active runbook](../operations/heartbox.md) uses `[fleet.heartbox]` with
`image`, `vcpus`, `mem_mib` and optional `disk_gib`/`region`. Project mappings keep
only `machine`, `repository`, `seed_head` and `artifact_root`. The native workspace
is derived from the initiating person's admitted home at `.heartbox/workspace`,
so project configuration cannot bind another person's workspace.
The previous AgentBox runbook is a retirement pointer; historical verification
archives remain unchanged. Runtime and live qualification status must be
recorded separately from these migration/document changes.
