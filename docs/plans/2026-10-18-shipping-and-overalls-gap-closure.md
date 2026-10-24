# Hearth shipping and Overalls gap-closure plan

**Superseding authority decision:** guest sudo is retired, including owner grants. The historical K-D1 sudo choice below is not current policy. Root work is limited to fixed audited lifecycle/filesystem helpers; all managed human and agent sessions must enter `no_new_privs` before user startup. Previously sudo-enabled accounts require explicit owner re-provisioning on a stopped machine; ordinary start or wake must not clear quarantine. Source and verification status: [architecture repair candidate](../ARCHITECTURE.md#working-tree-repair-status).

Date: 2026-10-18. Status: P0 implementation in progress; release blocked. Current finding dispositions and verification limits are recorded in [release readiness](../releases/readiness.md).

Goal: ship a reliable, installable self-hosted developer workspace, then close the Overalls gaps that improve adoption and fleet operation.

This plan orders work; it does not authorize deployment, provider enablement, paid calls, destructive cleanup, commits, or release. Existing task-specific authorizations remain separate. Work belongs in `/Users/cno/hearth`, not Company OS. Existing approved component plans remain authoritative for their technical contracts; this roadmap changes priority, not those contracts.

## 1. Recommended release boundary

Target a small team operating its own single Linux/KVM host. A developer can sign in, create a persistent machine from a verified image, open an authorized repository, connect by SSH or browser terminal, run the built-in agent, review changes, reconnect after closing their laptop, and see truthful usage. An operator can update, recover, back up and restore the installation.

Recommended initial supported matrix: one production host architecture, x86_64, and NixOS guests. Existing aarch64 Ubuntu/NixOS evidence remains useful development coverage; it does not qualify an x86_64 release. Add Ubuntu to the release matrix only after the same end-to-end gates pass. Broader reported guest boot support is not evidence for accounts, certificates, revocation, tools, gateway or recovery on those guests.

Release milestones:

| Milestone | Audience and promise | Required gates |
|---|---|---|
| A: internal alpha | Operator-supervised use on controlled infrastructure; built-in agent and existing access surfaces | P0; backup/restore and monitoring minimums from P1.4; explicit support limits |
| B: self-hosted preview | A new operator installs it; a developer completes the repository-to-reviewed-change journey | All P0 and P1, plus frozen-candidate qualification |
| C: native-agent parity | Claude Code and Codex work inside released guest images, with keyless access and accounting | P2.1 separately for each provider, then installed guest/client acceptance for both |
| D: fleet release | Multiple hosts, maintenance, relocation and documented regional behavior | P3.1–P3.3 |

The default preview promise is the built-in agent. Native-agent integration stays high priority, but incomplete adapters must not hold the whole preview hostage or be advertised as supported. If launch positioning requires both Claude and Codex, milestone C becomes a prerequisite for B; estimate that larger release only after its remaining gates are measured. No browser-editor, Windows, HA or multi-region promise is needed for B.

## 2. Grounding and assumptions

| Evidence inspected | What it establishes | Planning consequence |
|---|---|---|
| `docs/BRIEFING.md`, current control/host/console source | Persistent machines, OIDC/certificates, threads, OptChat, teammates, routines and a working console exist; README is stale | Preserve these capabilities; avoid rebuilding them |
| `docs/experiments/live-data-verification-2026-10-18/README.md` | Recorded functional telemetry/browser acceptance and selected Linux tests; precise profile and platform limits | Reuse evidence only where source and dependencies still match |
| `docs/experiments/account-cutover-verification-2026-10-18/README.md` and slice-3 updates | Recorded Ubuntu/NixOS account-cutover proof and corrections to earlier review findings | Reconcile findings individually; do not label every historical defect still open |
| `docs/plans/provider-registry-acp.md`, implementation-evidence and latest-blocker sections | Registry, adapters, supervision and gateway components exist; native providers disabled; machine-bound production transport incomplete; fresh bundle qualification blocked by storage/I/O trouble | Finish integration and qualification, not a second provider architecture |
| `docs/plans/nix-grpc-builds.md` | Dedicated remote builder chosen; destination/identity unavailable; no co-located fallback | Request that exact missing infrastructure during execution; preserve last-good images |
| `docs/reviews/market-readiness-2026-10-18.md` | A historical snapshot had release blockers and incomplete production isolation/recovery evidence | Create a current disposition for every finding before release |

Assumptions requiring confirmation through use, not blocking this plan: initial customers are small self-hosting teams; one host and one supported guest are sufficient; SSH plus browser terminal is sufficient without a browser editor. Validate these with the first pilot before adding fleet breadth.

Overalls is a scope reference. Its published stable labels are not independent Hearth acceptance evidence. Its documentation describes persistent VMs, native coding agents, keyless access, repository launch and broad fleet operations. Hearth should close the user-journey and operational gaps first. Sources: [product](https://overalls.dev/), [architecture](https://overalls.dev/architecture.html), [self-hosting](https://overalls.dev/self-host/index.html), [repository](https://github.com/ghuntley/overalls). Website details were inspected in the preceding comparison; this plan does not claim to have tested Overalls.

## 3. Ordered work and acceptance gates

Owner labels describe responsibilities, not additional people or permission to launch agents. Execute sequentially in the shared environment unless independent work is explicitly coordinated.

### P0 — Make the existing product safe and recoverable

**P0.1 Recover verification capacity and establish a candidate. Owner: release/operations.**

- Coordinate with active users of `fcnest`; inspect host free space, guest readability and the incomplete native artifact. Inventory ownership before any cleanup; do not restart the VM or remove shared artifacts blindly.
- Restore the documented 4 GiB host free-space floor; target at least 8 GiB before substantial image verification, then budget peak temporary/build/backup space explicitly. Stop allocation again on I/O errors.
- Capture an immutable candidate containing intended tracked and untracked changes, source hashes, lockfiles, image/bundle digests and tool versions. Do not reset, broadly stage or silently omit concurrent work. Record current migrations rather than reserving numbers from stale plans.
- Reuse matching prior results; rerun affected suites and the final release matrix. Historical opt-level-0 control checks are functional evidence, not optimized release qualification.

Acceptance: readable build/guest storage, an intact reproducible candidate, ownership of verification resources, and an evidence manifest tied to that candidate. Execution has recovered bounded aarch64 functional verification in isolated source copies, with serialized VM ownership and floor checks. Substantial image capacity and a final release candidate remain open; do not reuse these partial results as full release qualification.

**P0.2 Close current security and authorization findings. Owner: host/control security.**

Create `docs/releases/readiness.md` during implementation with one disposition per R1–R17 and every additional actionable finding in the readiness review: open, fixed/unverified, verified fixed, or excluded with the feature demonstrably disabled. Link exact source, regression, mutation proof and candidate identity. Later reports already describe R1–R4 corrections; verify their current integration rather than assuming they remain unfixed.

Work through these boundaries in order:

1. Privileged guest-account reconciliation, path containment, person-bound execution and shared executable configuration.
2. Exact write/edit approval contents, authoritative per-call mode/cancellation, cross-thread UI state, live session/access revocation and render authorization/cache policy.
3. Bounded SSH output, bounded chart/render work and truthful cleanup after certificate expiry. Resolve render network policy through real browser evidence; do not describe it as network-free based on CSP alone.
4. Dependency advisory disposition, secret-safe logging and any remaining actionable review items.

Primary seams: `crates/hearth-host/src/host/accounts.rs`, `crates/hearth-control/src/{authz.rs,sshexec.rs,http.rs,renders.rs}`, `src/threads/{mod.rs,calls.rs,teammates.rs}`, `src/ahp_host/`, and `web/console/src/{pages/ThreadView.tsx,useThreadEvents.ts,tableChart.ts}`.

Acceptance: no unresolved high-severity finding affecting the released surface; observed cross-person and revoked-access denials; exact approved mutations; bounded output/render behavior. New regression guards require a demonstrated red-without-fix result. This is defensive validation of owned fixtures, not a new offensive test program.

**P0.3 Make side effects and lifecycle recovery durable. Owner: host/control runtime.**

- Atomically persist accepted work and runnable state; recover asks and schedule firings without losing them.
- Fence stale runners and tool admission by run ownership/generation. A recovered run must prevent an old runner from executing or publishing terminal state.
- Reconcile starting/stopping/growing state against actual VMM, mounts and volume sizes; enforce one writer and never reduce actual disk size from stale metadata.
- Apply an overall stop deadline; retain authority for remote cleanup and report uncertainty if cleanup cannot be proved.
- Preserve ambiguous create/clone reservations and reconcile their stable identity before retrying.

Primary seams: `crates/hearth-host/src/{host.rs,store.rs,sys/}`, `crates/hearth-control/src/{service.rs,hostrpc.rs,sshexec.rs}`, `src/threads/{mod.rs,run.rs,calls.rs,routines.rs,teammates.rs}`.

Acceptance: bounded fault-injection drills for process death, lost host replies, stale runners, interrupted growth and failed unmounts leave either a correct result or explicit recoverable uncertainty. No duplicate writer, silent disk truncation, lost accepted ask or automatic replay of uncertain effects.

**P0.4 Establish host isolation and the supported platform. Owner: host/platform.**

- Define the released trust boundary: a shared machine is a collaboration domain; guest sudo is a privileged role, not person-level isolation from other guest users.
- Integrate Firecracker jailer/privilege separation and host-enforced TAP filtering. Separate management and data paths; deny guest-to-guest and unauthorized host/private-service access. Exercise IPv4/IPv6 policy where enabled.
- Review the host-kernel exposure from mounting guest-owned filesystems. Record a concrete mitigation and launch disposition; if it cannot be accepted, move reconciliation to an isolated helper environment before admitting untrusted material.
- Qualify x86_64 host boot/lifecycle/accounts and the chosen NixOS image. Keep unsupported platform choices unavailable in UI/CLI.

Acceptance: actual Linux/KVM/ZFS checks on the shipped architecture, demonstrated network denials and privileged-process configuration, and a reviewed threat model. No hostile-multitenant marketing claim follows merely from using microVMs.

P0 unlocks internal use only after minimum recovery operations are also available. It does not unlock a public release by itself.

### P1 — Complete the smallest installable developer product

**P1.1 Publish reproducible, usable base images. Owner: images/build. Depends on P0.1 and P0.4.**

Follow `docs/plans/nix-grpc-builds.md` milestone A. Obtain the authorized dedicated builder SSH destination and scoped identity; preserve the explicit no-co-located-fallback decision. Pin and verify kernel/rootfs, provenance, architecture and delivery receipts. Bundle the supported Git, shell, certificates and development tools; declare native supervisor prerequisites in images when those providers are added. Leave private repository prebuild jobs for P2.

Acceptance: build → signed/verified transfer → import → actual boot/SSH → usable Nix environment → stop/start persistence → clone independence on the release architecture. Builder outage leaves last-good images usable. A manual hash-verified import of an existing artifact is an internal-alpha path, not completion of this reproducible-image gate.

**P1.2 Make repository checkout and dependency installation work. Owner: repository/network. Depends on P0.2–P0.4.**

- Add one repository broker contract with permission checks, exact-ref resolution and credential injection outside guest disks. Support GitHub and Forgejo through adapters; qualify each forge before listing it as supported. Start with the first pilot's forge.
- Implement URL/CLI launch for a repo, immutable commit, branch and pull request. Resolve once and retain the resulting commit; define fork/private-submodule/LFS behavior explicitly.
- Add controlled outbound package access and DNS while preserving P0 isolation. Separate package traffic from model/integration authority; authenticated/private responses must not enter a shared public cache. A cache is deferred until P2.
- Initialize workspaces for the signed-in person without replacing homes or persisting forge/provider credentials. Retry launch by request ID without making another machine.

Likely seams: `crates/hearth-control/src/{service.rs,authz.rs,http.rs}`, `crates/hearth-cli/src/`, `crates/hearth-host/src/net.rs`, `images/nixos/`, and `web/console/src/pages/CreateMachineDialog.tsx`. Create focused repository/network modules rather than expanding thread code with forge-specific branches.

Acceptance: a fresh user opens an authorized private repo at an exact ref, installs declared dependencies and runs its checks; an unauthorized repo/ref is refused; retry/restart does not duplicate resources; credential scan and logs contain no reusable forge/provider secret. Secrets needed by external build services require an explicit brokered integration, not accidental ambient access.

**P1.3 Complete access and the end-to-end workspace. Owner: client/access. Depends on P1.2.**

- Add a persistent browser PTY with the same person identity, authorization, wake/idle accounting and revocation as SSH; support reconnect and explicit watch/control roles without cross-person impersonation.
- Verify the actual SSH and VS Code Remote-SSH path. A browser editor is not required for preview.
- Support a local authenticated application-preview tunnel bound to machine permission. Defer public DNS/wildcard ingress until P2 unless pilot use proves it necessary.
- Connect existing chat, changes/diffs, approvals, usage, teammates and routine surfaces into one repository-to-reviewed-change journey. Fix stale README/briefing claims and show unsupported providers honestly.

Acceptance: actual OIDC login → repository launch → terminal/SSH → agent edit → approval/diff → repo verification → disconnect/reconnect → stop/start → share/revoke. Run desktop/phone keyboard and accessibility acceptance; preserve history and drafts correctly across navigation. Make failures and uncertain outcomes visible.

**P1.4 Ship deployment, restore and support procedures. Owner: release/operations. Depends on P0; image publication joins at P1.1.**

- Package control plane, host service, migrations, TLS/OIDC configuration, encrypted secrets and service supervision for one host. Use declarative NixOS deployment consistent with existing direction; retain Rust boundaries.
- Publish immutable artifacts with checksums/signatures, dependency/provenance inventory and a supported version matrix. Select a top-level product license through an explicit owner decision; preserve imported notices.
- Back up guest ZFS snapshots, PostgreSQL, CA/signing identities and required configuration to encrypted off-host storage. Define consistency across DB and disk checkpoints; a successful upload is insufficient.
- Restore onto a clean host and prove names, identities, access, threads, ledger and machine files. Define proposed preview objectives of RPO ≤24 hours and RTO ≤4 hours, then measure the drill and publish achieved limits.
- Add disk/capacity, host-health, failed/stale operation, backup-age, queue, gateway accounting and cleanup-uncertainty monitoring. Redact content/secrets from normal telemetry.
- Document install, upgrade, rollback, revocation, incident recovery, storage capacity, uninstall/data retention and support boundaries. Prevent incompatible old binaries from starting against a migrated DB; rollback may require a coherent pre-upgrade restore rather than an unsafe binary downgrade.

Acceptance: an operator who did not author the deployment installs from the runbook, upgrades a populated prior database and completes a timed restore. Failed rollout leaves a documented last-good recovery path. License and support policy are settled before distribution.

**P1.5 Qualify and ship the frozen preview. Owner: release coordinator. Depends on all preceding P0/P1 gates.**

- Freeze source, images, binaries, frontend bundle, migrations and configuration; match every result to their digests.
- Run the complete locked Rust workspace checks and strict lint, console and adapter checks relevant to the enabled product, fresh/upgrade database checks, real guest lifecycle/access/agent journey, failure drills and restore test. Use the intended optimized release build.
- Reconcile fresh dependency advisories and the current review register. Run repo hooks if committing/pushing under separate authorization; record every hook passed/failed/skipped. Never use Company OS hook commands as a substitute for Hearth's own checks.
- Run a proposed seven-day pilot with at least three developers and 20 representative tasks. Record durable acceptance/loss, uncertain effects, correct approval/revocation behavior, usage settlement, task completion, cold/warm launch latency and operator interventions. Zero silent work/data loss, unauthorized effects, secret leakage or unexplained accounting loss is the release bar; investigate every violation before expanding access.

Acceptance: signed-off evidence packet, no applicable open release blocker, successful operator restore and pilot, truthful feature matrix and explicit release authorization. Performance targets are set from the first measured baseline; do not invent benchmarks from Overalls claims.

### P2 — Native-agent parity and adoption improvements

| Order | Deliverable and owner | Dependencies | Acceptance gate |
|---|---|---|---|
| P2.1 | Finish keyless native providers; provider/gateway owner | P0, P1.1; use existing slice-3 and provider-registry plans | Production machine-bound transport, person grants, reserve/settle budgets, revocation, bounded cancellation with cleanup receipts, durable decisions and honest recovery. Fresh installed bundle and full guest/gateway/browser/CLI/AHP acceptance per provider. Qualify Codex first per the existing plan, then Claude; enable independently only after their gates pass. |
| P2.2 | Private repo prebuilds; image/repository owner | P1.1–P1.2 | Existing Nix plan milestones B/jobs: immutable team-scoped artifacts, isolated evaluation, complete devShell closure, account-aware clean clones, last-good fallback, cross-team denials and GC/interruption recovery. Manual requests first; automatic refresh second. |
| P2.3 | Public app ingress and browser editor; access owner | P0 isolation, P1.3 | First authenticated/revocable app URLs with explicit public publication; then pinned Code OSS with extension/licensing review, person identity, websocket/access checks and tested supported guests. These are separate deliverables. |
| P2.4 | Package cache, forge mirror and launch extension; developer-experience owner | P1.2 and measured pilot need | Public anonymous cache isolation, invalidation and upstream verification; mirror access checks; browser extension sends only required URL data and resumes after sign-in. Measure cold/warm improvement against Hearth baseline. |
| P2.5 | Brokered integration secrets and broader client packaging; platform owner | P0 authority, P1 deployment | Named constrained integrations inject credentials outside guests with audit/revocation; supported macOS/Linux/Windows client artifacts receive clean-install and update checks. Keep client OS support separate from guest OS support. |

P2.1 can continue as already authorized implementation alongside planning and P0 remediation when shared resources permit. Its release priority does not remove any approved containment, attribution, transport or accounting requirement. Current ENOSPC/EIO and native bundle gates remain real blockers until new evidence clears them.

### P3 — Fleet parity, expansion and differentiation

1. **P3.1 Multi-host control.** Add authenticated outbound host enrollment, inventory/capacity reservations, durable idempotent operations and generation fencing. Prove no overbooking or duplicate action during control/host disconnects before exposing a second host.
2. **P3.2 Relocation and maintenance.** Implement stopped-disk transfer with resumable verification, identity/address routing handoff, and one writable owner; then drain/evacuate. Prove source/target interruption, rollback and preserved permissions. Publish downtime; do not promise RAM portability or live migration.
3. **P3.3 HA and regions.** Multiple control replicas, database failover, single-owner jobs, session/stream reconnect and backup recovery. Establish host-local SSH/app ingress and measure browser relay latency. Ship second-region support only after host failure and DB failover drills on that topology.
4. **P3.4 More guests.** Qualify Ubuntu if not released earlier, then demand-led Windows/other systems. Revisit patched Firecracker versus Cloud Hypervisor with maintained source, reproducible boot, licensing and security evidence. Never treat a boot as complete guest support.
5. **P3.5 Checkpoint branches and agent experiments.** After lifecycle durability, bind journal points to consistent disk checkpoints; fork/probe on independent machines, bound fan-out and account usage. Preserve originals and expose uncertain external side effects. Improve existing teammates/routines from pilot failures before adding self-modifying profiles.
6. **P3.6 Inception and other breadth.** Nested whole-stack guests, alternate kernels and speculative orchestration stay deferred until a concrete customer or operational need justifies their maintenance cost.

## 4. Critical path, decisions and immediate queue

Critical path: healthy verification environment → immutable candidate/current finding register → identity/isolation/durability → reproducible image + repository/network path → usable access + deployment/restore → frozen preview/pilot.

The image builder is an external dependency on P1.1, not a reason to block current-source review and recovery corrections. Provider work is a separate qualification track; native launch claims depend on it. Multi-host work must wait for one-host lifecycle and recovery proof.

| Decision/input | Recommended default | Needed before |
|---|---|---|
| Release audience and supported matrix | Small self-hosting teams; single x86_64 host; NixOS first | Release candidate scope freeze |
| Are both native providers part of preview promise? | Built-in preview; advertise each native provider only after qualification | Public positioning and milestone B scope freeze |
| Dedicated builder destination/identity/capacity | Previously chosen dedicated remote Linux builder; no local fallback | P1.1 execution |
| First forge | First pilot's actual forge, using a shared broker interface | P1.2 implementation |
| Product license, backup destination and recovery objectives | Owner chooses license/location; proposed RPO/RTO above | P1.4 distribution/restore drill |
| Untrusted-guest filesystem handling | Explicit reviewed mitigation/disposition | P0.4 gate |

Immediate next actions, in order:

1. Coordinate storage/VM ownership and recover the verification environment; inventory incomplete bundles without modifying others' work.
2. Capture candidate identity and prepare the finding-by-finding current disposition, starting with privileged host, identity and lifecycle paths.
3. Close/reverify P0.2–P0.4 in small slices using public behavior tests and red proofs for new guards.
4. Obtain the dedicated-builder access details and prove one releasable image on the selected production architecture.
5. Run the complete repository-to-reviewed-change journey and use its measured friction to refine P1.2–P1.4 implementation slices.

Do not attach calendar commitments before environment recovery, P0 disposition and the image spike establish remaining effort. Track elapsed work and blocked time separately; size each new feature slice after the smallest proving integration. This avoids assigning dates to unmeasured migration, isolation or provider work.

## 5. Plan control and completion evidence

Version 1.0. Active next step: P0.1. Task statuses are pending unless a linked current report establishes a narrower completed subtask. This roadmap itself completes no product gate.

For each implementation slice record: task ID, owner, candidate/source digest, changed paths, behavior delivered, exact nonzero checks and counts, skips/failures, red-proof artifact where applicable, remaining limits and next dependency. Preserve previous evidence rather than rewriting failed attempts as successes. Keep existing component plans linked and reconcile their status lines when implementation actually changes.

Create the next detailed implementation plan only for the active milestone; include exact current files, migration allocation, commands and rollback. Revise priority when pilot needs, current evidence or an unavailable dependency changes the smallest viable release. Record the reason and affected gates; never quietly relax authorization, containment, accounting or recovery acceptance to obtain a green result.

Planning verification: existing sources and recorded evidence reviewed; no new build, test, security certification, deployment or restore is claimed. This document is the planning deliverable only.
