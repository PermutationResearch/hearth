# Hearth complete implementation and remaining work

## Working-tree repair candidate

**Prototype:** source repairs based on `3e1e62822b08df4b0faad7b9156e4c21f9cc77f9`
and their executed checks are tracked in the
[architecture repair status](../ARCHITECTURE.md#working-tree-repair-status).

**Current execution scope:** the owner selected repair and readiness gates first. Final current-tree Linux checks remain owned by the separate OMP fix session. Broader product/Cloud implementation and physical-host acceptance are not implicitly authorized by local repair work. The [readiness continuation](../verification/repair-2026-10-23/README.md#readiness-continuation--selected-repairreadiness-scope) records later source updates without inheriting older tree hashes.

**Implemented — scoped local verification:** the console's missing locked dependencies are installed from integrity-verified artifacts; app/scenario type checks, a source-matched production build and all 279 console tests pass. The complete local smoke/controller fixture suite passes 61/61. Native macOS results are recorded separately in the architecture table: host, agent core/context, OptChat and CLI targets compile and have executed checks; five host vsock cases remain failed under socket denial/Linux-only fixture assumptions. Six scoped guard-removal proofs have passed intact and failed mutated, including two real file-policy tests; none is substituted for Linux `no_new_privs` or physical-host evidence.

**Prototype — focused Linux verification received:** the owner supplied completed `fcnest` results from the "OMP fix" Claude session: full control and selected synthetic-provider suites passed after corrections; audit repeat runs and selected mutation catches are recorded with source hashes in the [2026-10-23 evidence](../verification/repair-2026-10-23/README.md). The 19:03 addendum closes both initially stale proofs with remade green/red catches. This closes the blocked focused Rust-check task, not current whole-workspace or production qualification. Post-fix host/current Linux CLI coverage and other fixed-tree mutation replays remain open. The local extraction denial is historical; do not request access to the live `hearth` VM, its socket or `/Volumes/HearthVM/staging`.

**Prototype — owner-approved sudo retirement:** API/CLI/console grants and host sudo provisioning are removed. Migration 51 quarantines all previously written legacy account rosters and historical sudo changes; only an explicit machine owner may re-provision the stopped disk and start it after the fixed helper returns the exact roster and `unprivileged-v1`. Ordinary start/wake cannot clear quarantine. Existing sessions require a stop. Initial-tree Linux migration and human/agent privilege mutations reportedly caught; the receipt proof survived initially and caught on the fixed tree. The certificate proof was remade and caught at the 19:03 tree; the Linux file-policy results still cover older scripts. Current native file-policy and console evidence remain separately scoped. None qualifies a physical host.

**Prototype — native prompt readiness repair:** the former default-view/native
frame mismatch now has a source fix: reserve the entire current request and JSON
escaping, explicitly constrain the persisted view under its thread lock/run lease,
and retain the existing summarizer and final size refusal. Focused actual-source
macOS tests and three isolated red proofs passed. The
[combined Linux candidate](../verification/combined-native-2026-10-24/README.md)
now passes workspace, synthetic-native and four guard-removal checks, including
actual preparation/persistence/cancellation. Full vendor execution and physical
qualification remain open.

**Not production-verified:** physical C02/C03 remains open. Built-in SSH work now
requires explicit host-confirmed stop before its durable cleanup hold clears;
normal parent exit cannot prove detached children ended. Gateway/native serving
composition is not implemented, and failed root-admission records remain open.

As of 2026-10-19. This is the consolidated completion checklist for the [canonical architecture](../ARCHITECTURE.md), not a claim that the product is production-verified. The [shipping roadmap](2026-10-18-shipping-and-overalls-gap-closure.md), [release finding register](../releases/readiness.md), [provider plan](provider-registry-acp.md) and [Nix build plan](nix-grpc-builds.md) retain their detailed contracts and evidence.

## What complete means

The finished architecture gives an authorized person a persistent development workspace whose machines survive stop/start and recoverable failures; whose threads, approvals and execution outcomes remain authoritative in PostgreSQL; whose tools and adapters execute as that person; whose model access is attributable and budgeted; and whose operator can install, update, back up, restore and diagnose the system. PostgreSQL/OptChat and ZFS/pi-durable must reconcile without automatic replay of uncertain effects.

There are distinct delivery boundaries:

- **Verified architecture:** all six canonical gates on real physical infrastructure, including qualified native integration, durability, isolation and recovery. A component test is narrower evidence.
- **Installable self-hosted product:** verified supported capabilities plus images, repository/workspace journey, client access, packaging, documentation, monitoring and tested restoration. The existing shipping plan allows an earlier built-in-only preview with native providers disabled; that does not complete the full native-provider target.
- **Managed Cloud/fleet product:** the same core plus multi-host operations, enrollment, capacity placement, maintenance, failure recovery, resource metering and operational/commercial systems. A single-host preview does not complete this boundary.
- **Optional expansion:** additional guest platforms, browser editor, public ingress, cache/mirror/extension features and memory optimizations. These have their own gates and do not precede the infrastructure proof.

No honest overall completion percentage follows from the current test counts. Existing evidence covers different snapshots, feature sets, profiles and platforms. Remaining implementation, integration, qualification and infrastructure dependencies are listed separately below.

## What already exists

These capabilities should be preserved and completed rather than rebuilt:

- Rust host lifecycle code for create/start/stop/resize/clone/delete, ZFS disks, identity/account reconciliation and operation recovery.
- PostgreSQL-backed identity/authorization, short-lived machine/person certificates, audit, thread journal, approvals, leases/fencing, routines, tasks, teammates and AHP clients.
- OptChat's binary summary tree, persisted view, zoom and bounded context; memory is implemented, not merely an idea to import from UniiChat.
- CLI and web console with machine/thread flows, approvals, changes, reconnect and live telemetry.
- Typed provider registry, immutable bindings, ACP client, Hearth-owned Codex/Claude adapters, signed guest supervision and cleanup/approval persistence components. Native providers remain disabled.
- Gateway grants, attribution, reserve/settle accounting, usage metering and proxy components.
- P0 fixes and a separate-kernel filesystem-helper boundary in source, with scoped fixture checks and mutation evidence.
- Pinned Nix/operator flake tooling and build fixtures; this is evaluation evidence, not a successful remote image build.
- Optional Warfare device-key code and packaging; hardware qualification is separate from software-signer checks.

Recorded evidence worth retaining:

| Recorded result | What it establishes | What it does not establish |
|---|---|---|
| [Live-data functional acceptance](../experiments/live-data-verification-2026-10-18/README.md) | Actual service/PostgreSQL/login/browser usage, context/compaction and streamed-progress flows on desktop/phone; selected functional suites | Fully optimized release, native integration, physical host or complete current-source qualification |
| [Account cutover](../experiments/account-cutover-verification-2026-10-18/README.md) | Tested Ubuntu/NixOS guest personal accounts, certificates, starter-only approvals and thread/teammate/console flows | Arbitrary legacy data migration, all guest platforms, native/gateway recovery or new filesystem-appliance acceptance |
| [P0 findings and checks](../verification/p0-2026-10-18/README.md) | Scoped authorization, lifecycle, admission, cancellation, uncertainty, browser-state and dependency corrections | A combined optimized final candidate or all remaining security/operational gates |
| [Filesystem boundary](../verification/guest-filesystem-2026-10-18/README.md) | Frozen host-only candidate:110 Rust tests, strict host Clippy,10 controller fixtures and isolated guard mutation proofs | Actual libguestfs/KVM appliance, jailed guest boot, or physical x86_64 qualification |
| [Native components](../experiments/provider-registry-verification-2026-10-18/production-acceptance/2026-10-19/README.md) | Recorded ACP, supervision, accounting, native adapter and managed cleanup checks within their scopes | A passing complete native person/guest/gateway/recovery composition |
| [Latest native composition](../experiments/provider-registry-verification-2026-10-18/production-acceptance/2026-10-19/guest-composition/README.md) | Retained failed root admission, artifact/certificate boundary checks, diagnostic measurements and complete owned-fixture cleanup | Successful model requests/accounting/recovery; the last warm attempt aborted before certificate/vendor execution |

These recorded passes are not reruns in this consolidation. Later source changes require applicability review. Do not add overlapping test counts into a single product-completion total.

## Complete work inventory

Statuses describe implementation plus proof. **Partial** means some real source exists but the complete behavior is unfinished/unqualified. **Functional pass** is a bounded recorded pass. **Planned** means no sufficient delivered implementation is established. **Blocked** names an external/environment prerequisite, not a missing authorization for all already-scoped source work.

| ID / workstream | Existing position | Remaining implementation / integration | Required completion proof |
|---|---|---|---|
| C01 Verification environment and candidate | Blocked for local runtime work; shared dirty checkout and several frozen component candidates | Recover measured capacity without deleting preserved data; coordinate VM ownership; capture intended tracked/untracked source, locks, migrations, binaries/images and configurations in one immutable candidate | At least4GiB operating floor and an explicit peak budget; substantial image work targets8GiB plus peak needs; source/artifact continuity and exact platform evidence |
| C02 Physical infrastructure foundation | Development/fixture evidence; physical NixOS qualification open | Provision the explicitly approved physical NixOS/KVM/Firecracker/ZFS environment and its isolated test storage | Actual guest creation/boot, flushed data, stop/start, controlled host reboot and declared crash/reconciliation tests; committed bytes and identity preserved |
| C03 Host supervisor and isolation | Partial; lifecycle and recovery code plus host fixtures | Qualify separate-kernel filesystem appliance, trusted worker and sandbox prerequisites; finish real jailer/privilege/device/cgroup/TAP enforcement, lifecycle reconciliation and resource/health enforcement | Real import/create/start/stop/resize/clone and injected failures, one writer, independent clone identity/writes, no parser fallback, bounded cleanup and network denials |
| C04 Identity and authorization | Functional account-cutover pass; newer P0 fixes have narrower fixture proof | Requalify person accounts through the appliance; complete legacy `/root` workspace migration and historical grant audit; close applicable membership/name-allocation/issuer issues | Correct initiating UID on shared machines, wrong-person/machine/expired certificate denial, live revoke/cancel/approve checks, owner-only verification, no ambient agent root |
| C05 Durable threads, AHP/vsock and ZFS state | PostgreSQL journal/OptChat/AHP implemented; canonical transport/storage integration unqualified | Add/finish production machine-bound vsock execution; define and implement qualified pi-durable state references, checkpoint publication and cross-store reconciliation; bind activity/process leases and epochs | Restart/reconnect at each boundary, same committed history, stale runner/approval refusal, no blind replay, no idle stop during guest work/model wait/cleanup, consistent PostgreSQL/ZFS recovery |
| C06 OptChat correctness and long-thread behavior | Implemented pure core and PostgreSQL store with recorded conformance/prefix/reload tests | Qualify full-platform/concurrent budget admission and real provider cost disposition; qualify long-running stores and restored views; keep summaries subordinate to the authoritative log | Stable rendered bytes across restore, bounded views and actual token admission, retained source/provenance, safe fallback and accounted compressor cost; optional background/cache optimization follows benchmarks |
| C07 Keyless gateway and accounting | Partial integration; grants/accounting/proxy/meter components have recorded tests | Complete production ingress binding to real machine/person/thread/run, route/policy checks and revocation; resolve applicable usage arithmetic/budget issues | Real guest traffic, concurrent reserve/settle/exhaustion, denied forged/expired/revoked grants, exact public/ledger settlement, explicit unknown/error states, no upstream secrets in guests |
| C08 Codex native provider | Adapter, registry binding and root-managed components exist; complete composition RED | Resolve measured root-admission failure within required bounds; wire the real transport, durable approvals, exact execution effect and configured verification through the production path | Actual guest permission/effect/accounting/cancellation/disconnect/control-restart suite; no duplicate effect/charge, authenticated cleanup, same AHP/browser/CLI replay and unsupported capabilities kept disabled |
| C09 Claude native provider | SDK adapter and selected managed cleanup cases pass; production integration unqualified | Complete the same production path after Codex; qualify native interception, inherited policy/config rejection and hidden/background activity coverage | Real guest SDK effect/approval/gateway/recovery/cancellation tests with full descendant cleanup and exact authority; per-provider image/OS/architecture proof |
| C10 Native recovery and installed packaging | Durable session/receipt/decision components; exact native resume unsupported in current profile | Complete checkpoint/decision/receipt integration, conservative reconciliation and installed offline runtime packaging; declare system-bus/runtime prerequisites and rollback | Failure before/after approval, grant, effect, result publication and checkpoint; revoked access and late events fenced; independent provider/version rollout/rollback; exact native resume stays unavailable until separately proved |
| C11 Reproducible images and remote Nix | Blocked on dedicated-builder access; client/plugin pins and evaluation exist | Prove pinned binary/ABI compatibility, mTLS roles, signing, closure retention/GC, complete offline devShell export; implement immutable-source build manifests and receiver staging | Dedicated remote build -> verified signed transfer -> import -> real rootfs/kernel boot -> persistence/clone; last-good images survive builder outage; guest image lock preserved |
| C12 Repository launch and prebuilds | Ordinary machine tools/worktrees exist; one-click brokered repository/prebuild path incomplete | Permission-checked forge broker, exact-ref checkout, isolated dependency installation/package access, durable team-scoped build jobs/artifacts and private prebuild publication | New user opens authorized private repo/ref and runs its checks; unauthorized/cross-team requests denied; no durable forge secrets in guests; retry/GC/interruption/clone tests |
| C13 Client/developer journey | CLI/web/AHP and live-data/account flows have bounded passes; 2026-10-20: native console projections, permission routes and approval panel built (190/190 console tests), CLI terminal escaping (A24), modal mobile sheets (A20) | Complete actual native journal projections, supported SSH/VS Code/browser terminal and scoped app-preview journey; real-browser qualification of newer auth/revocation/render/mobile changes | Login -> create/open repo -> connect -> agent edit -> exact approval -> independent verify -> reconnect/share/revoke -> stop/start, on claimed desktop/phone/client matrix |
| C14 Recovery, audit, backup and operations | Recovery components and append-only audit exist; 2026-10-20: encrypted, hash-checked backup and empty-target restore scripts with a 16-check round trip on disposable pools ([runbook](../operations/backup-and-restore.md)); scheduling, off-host transfer, monitoring and physical-host drills unqualified | Off-host encrypted backups, PostgreSQL/ZFS consistent references, key/config recovery, clean-host restore, monitoring/alerts and install/upgrade/rollback/incident runbooks | Inject host/control/guest failures, audit-integrity checks under declared threat model, restore names/identities/permissions/files/threads/ledger on clean host, measured recovery and resource bounds |
| C15 Security backlog and final qualification | R1–R17 verified in scoped fixtures; 2026-10-20: A01–A08, A16, A17, A20–A25 and L01–L03 fixed or verified with RED/GREEN evidence, strict workspace Clippy clean, full workspace tests run; final-candidate and real-browser qualification remain | Disposition every applicable finding/advisory on the final source; complete safe editing/worktree/dispatch/identity/model/CLI boundaries; preserve or disable unsupported paths explicitly | Whole intended optimized Linux workspace, lint, console/adapter checks, fresh/populated upgrade DBs, real guest/browser failure matrix; no applicable unresolved release blocker |
| C16 Installable self-hosted distribution | Component binaries/images/scripts exist; full distribution incomplete | Existing Hearth license is MIT with an OpenAI/Anthropic rider, not OSI-approved; review compatibility and notices/provenance, pinned artifacts/signatures, supported versions and deployment/updates; coherent migration/rollback safeguards | Independent operator clean install, populated upgrade and restore, end-to-end pilot and evidence packet; separate explicit release authorization |
| C17 Managed Cloud and fleet | Multi-host records/design exist; fleet/commercial completeness not established | Secure host enrollment, placement/capacity reservations, drain/maintenance, verified stopped-disk relocation, one writable owner, HA/failover; resource metering/quotas and commercial operations | Multi-host disconnect/failure/DB failover drills, coherent backup recovery, measured CPU/RAM/I/O/storage/egress unit economics, billing correctness and capacity limits before any price promise |
| C18 Optional device keys and broader features | Warfare code/software tests/package exist; other expansion varies | Hardware Secure Enclave signing/persistence/authentication/cancel/locked-device/SSH-forwarding qualification; demand-led extra guests, browser editor, public app ingress, package/forge caches, launcher extension and checkpoint branches | Separate hardware/platform/feature matrices; no inference from boot-only, software-signer or one-platform tests |
| C19 Commerce and payments | Purchase broker and paid MCP exist with fixture evidence; no live settlement qualification | Add operable reconciliation for uncertain purchases, recoverable proof storage, aggregate allowances, reversal accounting, complete discovery and supported deployment; keep spending foreground and human-approved | Crash/retry and reconciliation evidence, allowance/revocation and reversal tests, then bounded real x402 and MPP purchases with independently verified settlement and duplicate denial |
| C20 Harness and profiles | Four fixed presentation presets and validated personal profiles exist; fixture evidence only | Qualify profile lifecycle and actual supported customization; retain draft, stream, stop and approval invariants; do not claim a third-party panel platform | Current-source authenticated browser acceptance, profile ownership and lifecycle checks, and explicit documentation of supported grammar and limitations |

C03–C15 are not all green merely because their source exists. Conversely, their recorded component passes are not work to reimplement. C08 and C09 must be independently enabled only after their own acceptance; a successful Claude cleanup fixture does not clear Codex or either provider's whole-stack gate.

## Remaining security/robustness register

The [readiness register](../releases/readiness.md) is the detailed source of finding dispositions. This consolidation does not represent every historical issue as a freshly reproduced current defect. Each remaining applicable row needs implementation or evidence of exclusion and a verification result:

- **Host/platform:** actual filesystem appliance and jailed KVM/ZFS/cgroup/device/TAP qualification; bounded diagnostics; real lifecycle, clone and cleanup fault tests.
- **Execution/data races:** teammate dispatch reservation, version-checked atomic editing, replacement modes/symlinks, worktree-removal reservation and locked teammate partial updates (A02–A06).
- **Identity/access:** historical `/root` migration and grant audit, transactional membership/grants, Unix-name collision handling, issuer compatibility, email lookup disclosure and real-browser auth/revocation (A01, A07–A08, A14–A17).
- **Model/memory/accounting:** compressor budget admission, malformed usage arithmetic, private Responses continuation state and explicit truncated-response/tool admission policy (A21–A23, A25).
- **Clients:** mobile focus/inertness, human-readable CLI control-sequence escaping and authenticated browser cache/reopen behavior (A20, A24 and R17). Agent HTML scripts never run in the reader's browser. `html_render` returns as script-free static snapshots drawn in a renderer unit with no network ([plan](html-render-static-snapshots.md), branch `feat/render-snapshots`), offered only where that renderer is configured.
- **Dependencies:** the recorded applied decoder patch cleared its finding; RSA advisory/private-operation reachability and paste maintenance disposition remain explicit. Refresh scans against the final lockfiles; do not call a failed advisory scan passed.
- **Optional-library findings:** lazy MCP filtering/pagination/detached reconciliation (L01–L03) require call-path reachability disposition before any affected capability is enabled.

An internal priority label is not a waiver of an applicable authorization, isolation, durability or accounting requirement. Do not weaken a guard or mark uncertain cleanup successful to obtain a pass.

## Execution order and next action

Environment/candidate preparation enables the work; it is not an alternative to the user's sequential architecture gates:

1. **Prepare evidence and capacity (C01).** Coordinate shared resources and freeze the intended candidate. Prove current authority, privilege-entry and uncertainty regressions before admitting guest/native work. Do not allocate under the operating floors.
2. **Prove physical infrastructure (C02), then the full supervisor/isolation contract (C03).** Actual NixOS + KVM + Firecracker + persistent ZFS is the next architecture milestone. Its early crash tests do not substitute for later whole-stack recovery/restore.
3. **Finish identity (C04), then durable AHP/vsock execution and PostgreSQL/ZFS reconciliation (C05–C06).** Keep the initiating person and one authoritative journal throughout.
4. **Prove the attributed gateway (C07), then complete Codex, Claude and installed recovery/packaging (C08–C10).** Leaf/source diagnostics can continue with appropriate resources; no higher architecture gate is claimed passed before its prerequisites.
5. **Complete whole-stack failure, audit, restore and benchmark acceptance (C14–C15).** Packaging prerequisites and image artifacts may need implementation earlier, but qualification follows the dependency order.
6. **Finish images, repository/prebuild launch, clients and OSS distribution (C11–C13, C16)** as their dependencies permit; run the whole user/operator journey on the final candidate. Native-complete and built-in-only previews must advertise their actual support boundary.
7. **Deliver managed fleet/cloud operations (C17), then optional expansion (C18).** Price decisions follow measured economics in a separate business document.

The exact next runnable architecture proof requires an approved physical NixOS/KVM/ZFS host and scoped access, sufficient capacity, the intended compatible image and installed filesystem-appliance prerequisites. The dedicated Nix builder is a separate role and access gate; do not assume that authorizing the runtime host authorizes builder use, or vice versa. The owner-authorized fcnest repair test runs are component evidence, not a fallback for physical-host qualification or authorization to use the dedicated Nix builder.

Current read-only environment observation during this consolidation: Mac available storage was1,268,609,024 bytes (1.18GiB), below the4GiB operating floor. No build, guest, installation, reboot, cleanup or paid call was started. Last native-attempt failures and cleanup remain recorded, not cleared by this planning pass.

### Lifecycle acceptance harness progress

The [resource-safety proof](../verification/lifecycle-smoke-2026-10-19/README.md)
closes a scoped harness gap: fresh resource claims, identity/GUID checks,
interrupted cleanup, outstanding filesystem-helper intent preservation,
capacity admission and five-minute fixture certificates now have 22 passing
command-fixture checks plus isolated baseline/guard RED proofs. These are not
physical host, per-person login or native-provider passes. Full ShellCheck retains
seven pre-existing informational findings. A later observation found about13GiB
Mac free and fcnest stopped; this chat started the existing VM under prior user
authorization after P0 confirmed its hold. The cause of reclaimed storage was
not established. Capacity must be measured for each new job.

### OptChat journal spike progress

The [OptChat durability spike](../verification/optchat-durability-2026-10-19/README.md)
uses the existing PostgreSQL journal/tree and closes reproduced mixed-snapshot
reads, missing interrupted-summary lifecycle outcomes and per-summary token-budget
admission. Five new Linux/PostgreSQL cases pass; historical zoom has an isolated
intended-assertion RED proof. Existing thread/tool/core tests and final-budget
thread/ancestor regressions pass in their recorded scopes. Strict Clippy then
failed on ten existing findings outside this slice (cleared 2026-10-20). No guest-local authority or
new UX was introduced. Real physical guest stop/start, process crashes, cross-store
restore, native integration and measured provider cost/cache behavior remain open;
C05/C06 are not production-verified by these component passes.

### Usage arithmetic and admission progress

The [A22 accounting proof](../verification/usage-accounting-2026-10-19/README.md)
reproduces signed token wrap, saturated price products and contradictory cached
input, including a real temporary SSH-tool effect on the original source.
Checked normalization now rejects those reports before assistant/tool admission;
unknown ledger cost and gateway retention semantics are preserved. The final
frozen Linux component candidate passes100 tests across nine nonzero suites,
including the prior OptChat spike, actual PostgreSQL accounting and scoped signed
ingress checks. Strict Clippy then failed on ten existing findings outside this
slice (cleared 2026-10-20). C07/C15 remain incomplete pending their other findings and real-stack
qualification; these component results do not enable native providers or release.

### Progress 2026-10-20 (Claude Code, continuing the 10-19 Codex goal)

Every change below is uncommitted in the working tree, with evidence under
`docs/verification/*-2026-10-20/`. All runs were on aarch64 `fcnest`: component
and fixture evidence, not physical-host qualification.

| Area | Done | Evidence |
|---|---|---|
| A24 CLI output | One terminal boundary for every human print; JSON escapes DEL/C1 | 5 RED → crate 29/29 |
| A25 truncated replies | Cut-off calls never admitted; cut-off answers marked; empty ones fail | 3 RED → GREEN + 59 regressions |
| A23 Responses state | Reasoning items kept outside the journal (migration 25), replayed within the run | mutant RED → GREEN |
| A02, A03, A05, A07 races | Shared teammate reservation; edit lock; worktree removal reservation (migration 26); grant under membership lock | RED on the original → GREEN |
| A01, A04, A06, A08 | Already fixed in the tree; tests confirmed by mutants | mutants RED |
| A16, A17 identity | Issuer verbatim; authorize before resolving an email | RED → GREEN |
| A20 mobile sheets | Modal drawer and changes panel on small screens | RED → GREEN (jsdom) |
| L01–L03 lifted library | Lazy MCP filters and pagination; detached reconciliation gate | RED → GREEN |
| C13 native console | Native projections, permission routes, approval panel | 10 failing tests → 190/190 |
| C14 backup/restore | `hearth-backup.sh`, `hearth-restore.sh`, `smoke-backup.sh` | 16/16 |
| C15 lint | Strict workspace Clippy, all targets: 0 findings (was 10 + 15 more found) | `cargo clippy -D warnings` |
| Tests | Full workspace: 874 passed, 1 failed (a Warfare upgrade test written before migrations 23–24; fixed) | first full run |
| Defect 5 / C14 integrity | Runtime role, audit and journal hash chains (migration 27), anchors in backup manifests | 5 mutants RED; [evidence](../verification/integrity-and-roles-2026-10-20/README.md) |
| C14 recovery | Snapshots, off-host replication, WAL + base backups + PITR, append-only off-host copies, systemd timers | smokes 16/13/7/19; [evidence](../verification/recovery-infrastructure-2026-10-20/README.md) |
| C17 placement, quotas, HA | Migrations 28–29; capacity placement, quotas, multi-instance relay, leases, locks, CA check, graceful hand-off | 15 mutants RED; [evidence](../verification/placement-and-multi-instance-2026-10-20/README.md) |
| Clients | Browser terminal, installable web app | 7 mutants RED; CSP checked in Chromium; [evidence](../verification/terminal-and-app-2026-10-20/README.md) |
| C02 host config, C05 vsock, pi-durable | `deploy/nixos` modules (evaluated), vsock device + relay + `guest_route`, pi-durable references (migration 30) | [evidence](../verification/nixos-durable-vsock-2026-10-20/README.md) |
| C17 billing | Usage samples (migration 31), monthly statements | 3 mutants RED; [evidence](../verification/billing-2026-10-20/README.md) |
| C06 OptChat on the journal | Memory log rebuilt from the journal; summary provenance (migration 32); audited check/restore CLI; restart (SIGKILL), interrupted call, stop/start cases; view sent as 4-line cache blocks | 7 mutants RED; [evidence](../verification/optchat-journal-2026-10-20/README.md) |
| C06 background compaction | Opt-in, lease-free, superseded by any turn, settled on restart; M2: no waits, one extra call | 5 mutants RED; [evidence](../verification/background-compaction-2026-10-20/README.md) |
| Provider stops | `insufficient_system_resource`, `aborted` and `content_filter` no longer pass as complete replies | 8 mutants RED; [evidence](../verification/finish-reasons-2026-10-20/README.md) |
| Real-engine cache (M3) and tool schemas | Real llama.cpp: about 96% of each turn's prompt (turns 2–6) served from cache. Schema bounds move into descriptions, so grammar engines accept Hearth's tools (every turn failed before) | 1 mutant RED; [M3](../verification/optchat-journal-2026-10-20/README.md), [schemas](../verification/tool-schemas-2026-10-20/README.md) |
| Real-stack gate prep | Host spec, read-only preflight, connection plan; fcnest cannot run it (systemd 255 lacks `PrivatePIDs`) | [evidence](../verification/real-stack-gate-2026-10-20/README.md), [host](../operations/real-stack-host.md) |
| Edit hashes | Every `edit_file`/`write_file` result journals the file's SHA-256 before and after, read on the machine under the write lock | 3 mutants RED; [evidence](../verification/edit-hashes-2026-10-20/README.md) |
| Drift check | Verify runs only on the tree the turn wrote: `verify.tree` proves it, `verify.drifted` fails the turn closed | 3 mutants RED; [evidence](../verification/drift-check-2026-10-20/README.md) |
| Language-server tools | `lsp_find` and an all-or-nothing `lsp_rename` (hash precheck, rollback), one configured server per call | 3 mutants RED; [evidence](../verification/lsp-tools-2026-10-20/README.md) |
| Debug tool | `debug`: one DAP session per call over stdio, no port, its process group ended with the call; an attach detaches | 4 mutants RED; [evidence](../verification/debug-tool-2026-10-20/README.md) |
| Model switch | A successor thread (migration 33) continues on another model with a journaled copy of the memory; the original keeps its pinned binding; one shared budget | 7 mutants RED; [evidence](../verification/thread-successors-2026-10-20/README.md) |
| VM sync rebuilds | `lima-dev.sh sync` merges by content, so a file a mutant run put back is rebuilt instead of served from the mutant's build | check RED before the fix and under the red proof; [evidence](../verification/lima-sync-rebuilds-2026-10-20/README.md) |
| Properties and fuzzing | proptest properties for edits, tool schemas, shell quoting, file keys, SSE chunking and the group-id marker; cargo-fuzz targets for the SSE framer, the three model-API decoders and stored provider bindings | 6 property mutants and 3 planted fuzz bugs RED; [evidence](../verification/properties-and-fuzz-2026-10-20/README.md) |
| Model-call rules (journey defects 1–7) | An early cancel ends the command; requests must fit the model's window (configured or reported by llama.cpp/Ollama); retry of safe model failures; errors in words; a dead debugger is an error; budget admission before each call | 10 mutants RED; [evidence](../verification/model-call-rules-2026-10-20/README.md) |
| Command writes, code tools in threads, guest sshd | `bash` records the files it wrote (hashes, git-ignored left out, at most 200) and the drift check covers them; `lsp_rename` and `debug` tested through the thread runner; guest `MaxStartups 64:30:128` | 8 mutants RED; [evidence](../verification/command-writes-2026-10-20/README.md) |
| vsock boot (2026-10-21) | A guest booted in fcnest with the vsock device; ssh over it through `machine connect` and `rpc` (hand-written record, unjailed, read-only CI image). Found: jailed socket paths too long for names over 16 characters (18 with `/srv/hearth-jail`); Ubuntu sshd units need `RuntimeDirectory=sshd` | 31/31 checks; [evidence](../verification/vsock-boot-2026-10-21/README.md) |
| Long names over vsock (2026-10-21) | A socket path too long for an address is reached through its directory (`/proc/self/fd/<n>/vsock.sock`); "(is the machine running?)" only for a missing or refusing socket | 3 mutants RED; [evidence](../verification/vsock-long-names-2026-10-21/README.md) |
| Replay rule per tool (2026-10-21) | Each tool declares `Safe` (only reads) or `Never`; a safe call cut short by a restart runs again (journaled, at most twice, then fails without reconciliation); `read_file` refuses pipes and devices | 10 mutants RED; [evidence](../verification/tool-replay-2026-10-21/README.md) |
| Partial text on reconnect (2026-10-21) | A client connecting mid-reply gets the reply so far (`partial`), then deltas; stale deltas after a stored reply are dropped | 4 mutants RED; [evidence](../verification/stream-reconnect-2026-10-21/README.md) |
| Historical redaction, slice 1 (2026-10-21) | Journal links cover payload digests (migration 34, one-time re-chain keeping `v1_hash`); `redact_thread_event` is the only way to replace a payload, recorded and audited; the verifier checks payloads, records and old checkpoints | [plan](historical-redaction.md); [evidence](../verification/journal-redaction-2026-10-21/README.md) |
| Historical redaction, slice 2 (2026-10-21) | Vendored gitleaks v8.30.1 (pinned by commit, with a manifest the build checks) plus two Hearth rules: 224 rules, 5 that cannot apply to stored text marked with why; Go patterns translated to keep their meaning; a default profile naming 38 rules; profiles immutable (draft, published, retired), managed only by an admin, audited, and checked against their digest on load (migration 36) | 13 mutants RED; [evidence](../verification/redaction-rules-2026-10-21/README.md) |
| Historical redaction, slice 3 (2026-10-21) | Every store in the coverage table besides the journal (19) is redacted only through `redact_stored` (migration 37: a fixed store registry, append-only records, receipts; each guard skips only the owner's marked text-column update). A thread is scanned with every thread its memory passes through: journals, then memory remade from the redacted journal, then summaries, in one locked transaction; `memory_check`, restore and the successor handover accept recorded redactions; a second pass writes nothing; a turn waiting for an approval is left for later | 17 mutants RED; [evidence](../verification/redaction-scan-2026-10-21/README.md) |
| Historical redaction, slices 4–5 (2026-10-21) | Runs of a profile cut into shards (migration 39): leased workers in every control plane, a fence in each write (run state and generation, profile published) so pause, cancel and retire stop a claimed batch, a catch-up pass, busy threads deferred and swept, `[redaction]` config, publishing starts a run, metrics. Admin API and a console Redaction page for instance admins, checked in Chromium at 1280 and 375 px with axe | 14 mutants RED; [evidence](../verification/redaction-runs-2026-10-21/README.md) |
| Thread search (2026-10-21) | `thread_search`, a read-only tool: full-text search over the journals of the threads the thread's starter may view in its team, each machine decided by `authz::authorize` (`ViewThread`); a GIN expression index over the payload (migration 38), so a redaction re-indexes the event; the first 100,000 characters of an event; a search's own calls and results are not searched | 11 mutants RED; [evidence](../verification/thread-search-2026-10-21/README.md); [plan](thread-search.md) |
| Live machine usage and build skew (2026-10-21) | `{"op":"usage"}` on the host: each VMM's CPU time, start and resident memory from `/proc`, each volume's written space; a sampler that claims each due host with an `UPDATE` (instances never ask a host twice an interval) and turns two readings of one process into a rate, keeping the last 40 (migration 40); `GET /api/v1/teams/{team}/usage` through the machine list's authorization, figures only from a sample under three intervals old; the host's build against the control plane's (`HEARTH_BUILD`); console tiles with a CPU sparkline and memory/disk meters. Jailed machines and the Playwright smoke with axe not yet run | 8 mutants RED; [evidence](../verification/live-usage-2026-10-21/README.md); [plan](live-machine-usage.md) |
| Eval harness, phase 1 (2026-10-21) | Cases name a decision point and store no input; `Threads::eval_case` rebuilds its request through the run's own `request_messages`, the view checked against `view_sha256` (a difference no redaction explains is refused; a redacted view is marked inexact); graders (`next_action`, `tool_args`, `never`, `answer`, `all`, `any`) give reason codes with no reply text and are proved offline by each case's passing and failing replies. No storage, runner or CLI yet | 12 mutants RED; [evidence](../verification/eval-phase1-2026-10-21/README.md); [plan](eval-harness.md) |
| Eval harness, phase 2 (2026-10-21) | Suites a team keeps, cases split by thread chain (held-out cases never listed), runs that call baseline, replica and candidate in rotation on a leased tick and resume from recorded results, `eval` calls on the ledger, provider errors leaving a run incomplete, the gate (noise floor, `hold`/`improve`, `must_pass`, McNemar from 20 cases), verdicts reused only while every digest holds (migration 43); the `/evals` API and `hearth eval`. First real run: `qwen2.5:1.5b`, 30 calls, `within_noise` | 17 mutants RED; [evidence](../verification/eval-phase2-2026-10-21/README.md); [plan](eval-harness.md) |
| Eval harness, phase 3 and the notes gate (2026-10-22) | `docs/verification/evals/CONFIGURATION` records the code's configuration digest (`SYSTEM`, `VIEW_DOC`, the built-in tools), a test fails when they differ, and `hearth-control eval digest` prints it; a pre-commit hook (`scripts/eval_verdict_guard.py`) refuses a changed digest without a passing `improve` run saved with `hearth eval verdict … --save`, or an exemption naming who decided and why. A configuration may add a `team_note`; adding or accepting a team note needs a passing `hold` run of that text when the team keeps a suite with cases, else it is stored unevaluated (migration 45). `.githooks/pre-push` re-checks every pushed commit against its own tree; nothing installs it | 18 mutants RED; [evidence](../verification/eval-phase3-2026-10-22/README.md); [eval plan](eval-harness.md), [notes plan](notes.md) |
| LSP and debug tools against real servers (2026-10-21) | rust-analyzer 1.99.1 and gdb 15.1 in fcnest (`real_code_tools`, 9 ignored tests). The first run failed 7 of 8 tests. rust-analyzer answers nothing while it loads, so the helper now waits for its `quiescent` status, or for work-done progress to end. gdb 15 runs the program at `launch`, so breakpoints go first when `initialized` comes early, and `notStopped` ends configuration. gdb's attach stop is passed over, an attach gdb could not make is said plainly, registers are skipped, types are asked for, and the default adapter is `gdb -q -i=dap`. Scripted adapters model each difference | 11 mutants RED (3 against the real servers); [evidence](../verification/real-code-tools-2026-10-21/README.md) |

Still open and why:

- **Needs hardware or access the session does not have.**
  - **The physical host (C02)** and everything gated on it:
    - the jailer and appliance (C03);
    - booting with the vsock device under the jailer, from a machine
      hearth-host created (unjailed, with a hand-written machine record,
      it works: 2026-10-21);
    - a second host for replication and the host route;
    - the C17 fleet;
    - a real machine stop/start.
  - **The dedicated Nix builder (C11).**
  - **Why not in fcnest.** The owner chose an x86_64 host and will supply
    it. fcnest cannot run the gate however it is provisioned: systemd 255
    has no `PrivatePIDs=`, and it has 1.5 GiB free and 2.5 GiB RAM.
  - **A hosted provider's prompt-cache reads** (Anthropic block caching).
    These need a key, and none is in a documented location. A real
    self-hosted engine was measured instead (M3).
- **Needs an owner decision:** C08 bundle verification strategy if the physical host still misses the admission bounds ([assessment](../experiments/provider-registry-verification-2026-10-18/production-acceptance/2026-10-19/guest-composition/README.md#assessment-2026-10-20-no-new-attempt)); hosted pricing (C17). Guest sudo retirement is decided and present in the repair candidate, not production-verified. C16 has a license, not an undecided license: compatibility and distribution qualification remain open.
- **Needs real providers:** C08/C09 end-to-end runs (provider credentials, a guest that admits within bounds).
- **Other language servers and debuggers.** The LSP and debug tools ran
  against a real rust-analyzer and gdb 15 on 2026-10-21 (see the table
  above). These have not been tried:
  - the other default servers: pylsp, gopls, typescript-language-server
    and clangd;
  - lldb-dap;
  - gdb 16 or later.

  A guest image must also put its servers on the PATH a non-login SSH
  command gets, or `[tools.lsp]` must name them by path: rustup's
  `~/.cargo/bin` is not on it.
- **Historical redaction:** built ([plan](historical-redaction.md)). Not
  done:
  - scanning `audit_events` (a decision for later);
  - a `hearth-control redaction` CLI for the local admin;
  - a drill of two control planes sharing a run's shards on a real host.
- **Remaining planned work (updated against later implementation):**
  - [skills](skills.md), phases 3 and 4: automated review/drafting and
    import/export. Phases 1 and 2 already implement storage, publication
    gating, frozen thread loading, console and skill-aware evals; do not
    rebuild them from the older checklist.
  - [loops](loops.md), phases 2 and 3: the console section and the
    starting prompt, then a real loop on the local model. Phase 1 (storage,
    the runner and the API) was built 2026-10-21;
  - [a PDD trial](pdd-trial.md): needs a download approval and a model for
    PDD's own calls;
  - [the eval harness](eval-harness.md): optional outcome cases (phase 5)
    and real-provider effectiveness qualification. Phase 3, the notes gate
    and skill-aware configuration/load-then-grade integration were built
    2026-10-22. Skill review and import/export remain separate planned work;
  - [checkpoints and merge-back](checkpoints-and-merge-back.md), proposed:
    a git checkpoint of the tree after each writing call, and merging a
    subagent's branch back. Nothing is built.
- **Mirrored native sessions (C10):** nothing captures the harnesses' own
  history today. The adapters set `persistSession: false` (Claude) and
  `ephemeral: true` (Codex), and `load_session` has no caller. Mirroring
  needs:
  - persistence turned on;
  - a guest export request;
  - a fresh-state restore path;
  - the real-provider runs.
- **Not started:** C12 repository launch and prebuilds (forge broker, prebuild jobs); C18 optional expansion.
- **C14/C15.**
  - **Written 2026-10-21, not yet run against a real installation:**
    - [monitoring](../operations/monitoring.md), with alert rules in
      `deploy/monitoring/hearth-alerts.yml`. They have not been loaded into
      a Prometheus: no promtool here.
    - [upgrade and rollback](../operations/upgrade-and-rollback.md). It was
      not run as a drill. Rolling upgrades across schema versions are not
      supported.
  - **Remaining:**
    - loading the alert rules and running an upgrade drill on a real host;
    - final frozen-candidate qualification;
    - real-browser checks.
- **Not built:** a native mobile app (no Xcode or Android SDK here), invoice records and a desired-state reconciler. Payment broker and paid MCP components exist but remain fixture-verified and unqualified for live use (C19). (Background compaction and summary provenance were built on 2026-10-20; see above.)

## Definition of finished and evidence to close a row

For each row retain: exact source/artifact/configuration identity; named host/OS/architecture; implemented behavior; nonzero tests and realistic smoke/failure/restore results; skipped/failed/aborted checks; remaining limitations; cleanup and recovery evidence; and the authorized support/rollout boundary. Reuse old evidence only when source/dependency applicability is established. Test records from uncombined candidates do not establish one final release artifact.

Full completion requires the agreed core architecture and selected product boundary to work end to end for both users and operators. It includes failure and restoration behavior, not only a happy-path demo. General release and native enablement remain blocked; the historical deployment is recorded in the [readiness register](../releases/readiness.md); Nix remains blocked on dedicated-builder access. This checklist authorizes documentation and planning only, not every future implementation or operational action it lists.

## UniiChat follow-up

UniiChat is a memory/interaction reference, not a replacement platform or completed Hearth requirement. Hearth already has hierarchical OptChat memory, zoom, persisted views and a128,000-byte default view. After the foundation, benchmark background compaction, separate compactor views and cache-prefix request coordination against the existing implementation. Measure retrieval quality, restored-view stability, actual provider cache usage, end-to-end latency and total summarizer/turn costs. Keep projects/persons/threads scoped; preserve PostgreSQL authority, approvals, gateway accounting and conservative recovery. Imported conversations and automatic optimization remain optional separately scoped work.

## Review performed for this overview

Inspected the canonical architecture, current worktree/file inventory, shipping plan, readiness findings, P0/filesystem evidence, provider/Nix plans, native composition report, live-data/account-cutover records and Warfare verification requirements. This is a documentation/status review, not a fresh security audit, complete source audit, platform qualification or rerun of their suites. No release authorization or calendar/completion-percentage estimate is inferred.
