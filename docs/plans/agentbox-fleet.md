# AgentBox fleet implementation plan

Status: source implemented; functional acceptance reopened on 2026-10-25. Combined committed-tree Rust validation, live-model reasoning, idle-timeout isolation and one combined physical/provider publication run remain required.

Goal: implement the complete coordinator pattern, including the first end-to-end deliverable: two independent tasks on disposable AgentBox workers, with Hearth verifying and merging their results sequentially.

Architecture: PostgreSQL remains authoritative for coordination, authorization, leases, journal outcomes and completion. Existing machine tasks and coordinator/worker threads remain attached to the canonical Hearth machine. Separate attempt-bound execution environments may be disposable. AgentBox supplies infrastructure lifecycle, not a replacement task ledger or credential authority. Existing local execution remains available. Hearth's built-in control-plane model loop is the first worker reasoning runtime; native providers remain subject to their existing qualification gates.

## Accepted boundaries

- Every execution is bound to team, initiating person, canonical machine, thread, attempt and epoch. Recheck authorization at dispatch and publication. No agent receives ambient root, sudo, privileged sockets, forge credentials or long-lived model credentials.
- Disposable provider storage is scratch space. Git objects, artifacts, logs and verified receipts must be durably retained in Hearth-controlled storage before successful-worker deletion. PostgreSQL stores references, ownership, hashes and publication watermarks.
- No provider's Docker/container isolation is represented as Hearth Firecracker qualification. Select and qualify one provider first; cloud capacity remains optional.
- No blind retry after uncertain remote mutation. Persist intent before provisioning/publication/deletion and reconcile observed state after interruption. Fence expired attempt generations before replacement.
- Dependencies are satisfied by successful integration or explicit authorized skip policy; dropping a prerequisite never silently admits dependent fleet work.
- Concurrent workers submit proposals. Only Hearth's serialized integration authority changes the target ref after combined-candidate verification. Failed/conflicting candidates leave the canonical checkout untouched.
- Keep unrelated dirty work intact. No deployment, cloud spending, provider enablement or release qualification is implied by fixture tests.

## Work packages and acceptance

1. Execution contract and AgentBox qualification. Document storage/identity boundaries and backend configuration. Pin AgentBox. Provision agentless workers from an immutable commit with no imported personal settings or credentials. Establish authenticated worker execution and artifact transport; REST lifecycle alone does not supply direct IO. Gate: intended unprivileged identity, known-hash artifact receipt and successful deletion on one real provider.
2. Durable fleet persistence. Add next available migration (inspect versions immediately before creating it). Fleet runs own canonical repository/target ref, coordinator, limits and cancellation. Attempts own task, epoch, base/head, lease and outcome. Environments own backend operation/resource identity and cleanup. Integrations own immutable candidate/test/publication evidence. Resource reservations serialize overlapping scopes. Existing machine_tasks remain the public graph. Workers cannot close coordinator-managed tasks before acceptance. Gate: concurrent scheduler race admits once; stale submissions rejected; awaiting-integration work retains ownership; fresh/upgrade migrations tested.
3. Execution backends. New fleet modules isolate persistence, scheduling, AgentBox client and reconciliation. Backend contract: provision, inspect, execute, cancel-and-join, collect, destroy. Keep persistent HostRpc unchanged. Route supported tool/verify/changes operations through the selected execution environment and refuse unsupported operations. Gate: deterministic local and AgentBox-backed task produce equivalent Hearth outcomes.
4. Scheduler. Supervised startup/shutdown in hearth-control serve. Agent proposes task decomposition, deterministic scheduler admits work transactionally. Group coupled changes; reserve overlapping scopes; start with four attempts per coordinator and no recursive fleet spawn. Bound retries, elapsed time, token and infrastructure spend. Validate actual changes against scopes. Gate: independent concurrency, overlap serialization, dependency failure blocking, cancellation and two-instance failover.
5. Proposal and integration. Manifest binds task, attempt, epoch, base, head, touched paths and evidence. Transfer immutable commits/bundles into quarantine, independently validate identity/base/object availability, retain artifacts. Compute merge in isolated candidate, run configured checks, compare-and-swap target publication; revalidate if target moves. Persist publication intent and reconcile Git/SQL split failures. Conflicts are resolved off the canonical checkout. Gate: two proposals publish sequentially, combined regression refused, conflict leaves canonical unchanged, duplicate integrates once, interrupted publication reconciles.
6. Recovery/cleanup/UI. Reconcile uncertain creation/deletion and orphan resources using recorded ownership; never broad-prune other resources. Expired attempts lose authority; uncertain effects/cleanup remain visible. Deletion requires durable receipt and joined execution; bounded diagnostic retention for failures. Extend existing task/thread API, CLI and real console views with attempts, workers, blockers, proposals, verification and cleanup. Gate: restart/worker-loss/late-reply scenarios plus artifact survival after deletion.

## Verification and delivery order

Write observable regression tests first, observe intended failures, implement, then prove guards by mutation removal. Use existing Hearth Linux/PostgreSQL build VM workflow, serial bounded builds, scoped hooks and mutation replay. Qualify mock backend protocol separately from actual AgentBox/provider execution. Report every absent check explicitly.

Order: backend and Git proposal contracts in parallel; persistence and authorization; scheduler and tool routing; API/CLI/UI; recovery and adversarial tests; actual two-worker smoke; review and requirement-by-requirement completion audit. All packages above remain in scope, even when a provider prerequisite delays the real smoke.

## Evidence and progress

- 2026-10-24 baseline: inspected fa365ce on fix/repair-2026-10-23 plus pre-existing dirty native prompt/OptChat/docs work. No AgentBox command found on PATH. Initial sandboxed Lima inspection could not access ha.sock and is not evidence that the VM is stopped or broken. No tests/builds/live workers have run for this feature yet.

### Implementation checkpoint — 2026-10-24

Source pipeline implemented: migration 0052/FleetStore; optional pinned AgentBox runtime; binary CLI IO; immutable installation/attempt binding; supervised fan-out with durable leases; built-in coordinator tools; person-bound worker tools and canonical HomeIntegrationExecutor; durable artifact collection; bounded private object inspection; sequential combined-candidate verification/publication; publication recovery; cancellation/cleanup; authenticated API, CLI and real console/task projections. Explicit fleet completion seals only a nonempty fully integrated run against late enqueues. Ordinary persistent machine execution remains available.

The owner approved both the Home executor/cancellation patch and the remaining worker-driver implementation. Both are applied. The earlier automatic approval-review source-write rejections are resolved; no approval is inferred for deployment or cloud spending.

Executed verification: one combined corrected run passed 170 Rust tests; final affected run passed 63 after cancellation/quarantine/expiry fixes. Together these cover 175 distinct focused tests across the recorded source states. Final affected counts: driver 5, failures 7, Git 26, store 21, Home 4. The driver journeys use real SSH/Git/PostgreSQL/model loops with external AgentBox fakes. Fleet panel 7, related task/team-task 16, console typecheck and production build passed. Scoped hooks passed after corrections. Feature-owned Linux source hashes matched all 55 Mac files. Details and precise limits: [verification record](../verification/agentbox-fleet-2026-10-24/README.md).

Reviews found and resolved failed-verification reservation leaks, preflight capacity leaks, missing terminal completion, lost publication recovery after worker deletion, in-flight canonical cancellation, deletion-intent erasure on expiry, and imports before scope validation. Retained regressions reproduced these defects. Final source re-review found no new blocking issue. No full current workspace run, live AgentBox/provider smoke, deployment, production migration, commit or push is claimed.

Recommended product boundary: keep Hearth's coordinator, PostgreSQL authority and canonical Firecracker/ZFS machines self-hosted; run the optional AgentBox hub/CLI/staging on a dedicated qualified Linux management/execution installation. Cloud VM capacity is an optional provider path. Do not make an external cloud account or AgentBox service a dependency of ordinary Hearth machine work. The runbook's Hetzner example is a configuration example, not an installed provider or selected live destination.

Remaining acceptance: recovery/failure-injection review and physical canonical NixOS/Firecracker/ZFS smoke. Actual AgentBox 0.33.0/Docker 29.9.2 provisioning, UID 2000 execution, overlapping workers, sequential verified publication, task completion, actual deletion and durable receipt survival passed in the external-host lab. Canonical execution used the explicit SSH World harness; this does not establish physical Firecracker or cloud-provider qualification. Earlier failed attempts remain uncertain with stopped diagnostic disks retained. See the verification record and installation/recovery runbook. Keep the full goal active until the remaining gates and completion audit are proved.

### Diagnostic retention and qualification tooling

The initiating person can authorize 1–168 hours for an exact stopped/joined diagnostic worker, acknowledging loss of uncollected files. Immutable consent, current editor/quarantine checks, due-time reconciliation, private canonical metadata receipts and deletion guards are implemented through store/API/CLI/console. This is a disposal decision, never a successful proposal. A regression covers legacy deletion-intent observation across the 0052→0053 upgrade.

An opt-in real Docker two-worker qualification harness is prepared. Its ordinary ignored result is not acceptance evidence. Current storage prevents safely starting its daemon/image/worker lab; the Mac must retain the briefing's 4 GiB free reserve, and unrelated shared VM output must be preserved. The full goal remains active pending actual provider qualification, physical-machine smoke and final completion audit.

Earlier retention checkpoint: 74 focused Rust tests across separate commands, Fleet panel 16, console TypeScript/build, final scoped hooks and the cleanup wiring mutation proof pass. Current 65 feature file hashes match the task-owned Linux copy. The real harness compiles but remains explicitly ignored; no real provider or physical Firecracker acceptance is claimed. See the verification record for initial failures and exact limits.

### Actual Docker publication gate

The third real run passed in 69.64 seconds: two actual containers overlapped, both tools committed as alice/UID 2000, durable proposals preceded deletion, two combined candidates were checked/published in sequence, both tasks became done, and full-ID Docker probes proved actual worker deletion while bundle receipts survived. The second publication's expected head equals the first published head. Evidence is retained in [live-docker](../verification/agentbox-fleet-2026-10-24/live-docker/passed-manifest.json).

Real execution exposed and corrected the explicit credential-borrow list, synthetic job rows shadowing real resources, unqualified absence observations, and locking watchdog reads. The watchdog keeps its one-second timeout and 200 ms cadence; only in-flight observation became read-only, while dispatch/mutation admission still locks. All 73 affected Rust checks passed before the successful real run. Historical timeout causation remains ambiguous because resource caps also changed. No production deployment, cloud provisioning, commit or push occurred.

Default NixOS image dependency: added Python3 required by canonical artifact scripts. Syntax/hooks pass; image build and physical-machine smoke remain pending capacity. The [completion audit](../verification/agentbox-fleet-2026-10-24/completion-audit.md) keeps the full objective open and identifies the exact remaining checks.

### Latest real-machine checkpoint

Real failed-worker recovery passed for both preserved runs. Current host package tests passed after two real umask077 traversal defects were reproduced and fixed in the filesystem sandbox and jailed API path. The real NixOS smoke then passed identity, certificate refusal, unprivileged Python/Git, stop/start persistence and clone identity/data. One check failed: the generated vsock socket and Nix override append the same listener twice. Its minimal listener-reset source fix parses and passes hooks but awaits image rebuild; the smoke adds actual vsock certificate probes. Full acceptance remains open.

Mac capacity is below the required reserve while another chat uses the shared builder. A separate verified cold-storage cutover proposal is saved in the verification directory and awaits authorization; no shared disk was copied or moved. No further runtime features are required.


### Completion — 2026-10-25

All six source packages are implemented. The selected first deliverable passed with two real AgentBox Docker workers, durable artifacts and sequential combined verification/publication. Worker reasoning used a deterministic model fixture; canonical SSH used the World harness. Separate actual NixOS/Firecracker checks passed 14/14, including certificate vsock access/refusal, admitted-person Python/Git, restart/clone persistence and cleanup. No combined physical fleet-publication or cloud qualification is implied.

Final affected Rust checks passed 19 distinct tests on the recorded source snapshot; the new completion dispatch has a removed-route red proof. A first parallel approval test timeout is retained; unchanged serial reruns passed. The current shared console built successfully and passed 32 fleet/task tests after the other chat's wallet/profile commits. Full current-branch Rust integration was not rerun after those unrelated commits; exact sources and limits are recorded.

The approved external build-VM migration completed with three matching stopped-disk hashes, unchanged Lima identity/configuration and verified guest data/toolchains. The immutable cold backup remains. fcnest was trimmed/stopped when idle and released to the coordinating chat. Existing Hearth services stayed active. Earlier failed-worker/helper diagnostics remain retained.

The last guest failure was a second generated-unit composition error: a service drop-in appended ExecStart. Actual base/drop-in verification proved red/green/restored-red; the source reset produced a valid composed service and the full corrected image passed the real smoke. The listener reset is also retained. No authentication rule or timeout was weakened.

Review/validation records: [completion audit](../verification/agentbox-fleet-2026-10-24/completion-audit.md), [source manifest](../verification/agentbox-fleet-2026-10-24/source-manifest.json), and [migration plan](agentbox-build-vm-storage.md). Working-tree feature changes remain uncommitted for review.
