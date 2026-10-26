# Heartbox developer workflow: prioritized implementation plan

Date: 2026-10-25. Status: Phases 1 and 2 authorized; implementation and scoped verification are recorded in the isolated standalone candidate. Native/rollout qualification remains separate. Later phases remain a prioritized backlog, not deployment authorization.

## Outcome and first release

Make an existing coding assistant able to request a clean Heartbox, run tests, inspect results, review selected changes, and return those changes through Hearth's existing verification/publication contract. The person should not need to conduct a fleet conversation to run one sandbox command.

The first release is standalone execution plus artifact/change review using prepared images and the current restricted network. Controlled package-network access comes next. Warm starts require timing evidence; credential proxying and a native Mac backend remain separate later decisions.

## Inspected baseline

Read-only inspection used `/Users/cno/hearth`, HEAD `1d26f432842cbc3e8e03c8a200b3f3193e28d9a3`, including the existing dirty Heartbox source and runbook. That differs from the AKV prototype's clean committed base. These observations describe available source/contracts, not new runtime qualification.

| Existing capability | Evidence | Gap relevant to this plan |
| --- | --- | --- |
| Native Firecracker/ZFS disposable workers, person-bound execution, live presence checks and exact cleanup | `docs/operations/heartbox.md`; `crates/hearth-control/src/fleet/heartbox.rs`; `src/service/heartbox.rs`; `src/threads/heartbox.rs` | Ownership currently joins fleet attempts/items/runs. A general external-client session needs a real durable owner/admission contract and an external command driver. Merely exporting the private fleet client is insufficient. |
| Authenticated HTTP machine and fleet lifecycle; SSH certificate, tunnel and terminal routes | `src/http.rs`; `src/fleet/http.rs` | No standalone sandbox HTTP/CLI product surface found in these routes. Existing SSH tunnel targets port 22, not a general dev-server port API. |
| Built-in bash/read/write/edit tools and MCP client machinery | `src/tools.rs`; `crates/agent/tools/src/mcp_host.rs` | These run inside Hearth agent threads; the MCP host consumes external tools. Existing `/mcp/{thread_uuid}` serves paid tools (`src/commerce/mcp.rs`), not Heartbox execution. A sandbox MCP adapter must be added explicitly. |
| Journaled Git changes snapshots and immutable proposal bundles with checked candidate publication | `src/threads/changes.rs`; `src/fleet/integration.rs`; `src/fleet/integration_scripts.rs` | Changes snapshots are bounded observations, not complete file exports. There is no demonstrated selected-file import/export/undo product contract. |
| Per-TAP network isolation, prepared dependency images | `crates/hearth-host/src/host/network.rs`; Heartbox runbook | Current policy denies guest-origin forwarding. Registry presets and request/grant/revoke of outbound access require a new qualified route, not a UI toggle over existing capability. |
| Stopped-machine clone, recovery snapshots, journal/storage architecture | `docs/DESIGN.md` D6; `docs/ARCHITECTURE.md`; `docs/operations/recovery.md` | General disk snapshots are not a qualified thread checkpoint/restore API. Running-process snapshots and native macOS VM backend are not established by these sources. |

Paths beginning `src/` above are relative to `crates/hearth-control/` unless otherwise stated. Resolve current source and qualification receipts again before implementation; the shared tree is changing.

## Priorities and dependencies

| Order | Deliverable | Dependency | Decision |
| --- | --- | --- | --- |
| 1 | Standalone CLI/HTTP tools and MCP adapter for existing assistants | Current native Heartbox lifecycle | Build first. Highest user value; extends infrastructure already owned. |
| 2 | Review/export selected files; selected-change candidate and verified publication | Standalone session and durable artifact identity | Build in first product slice. Existing fleet publication remains authoritative. |
| 3 | Controlled outbound host requests and registry presets | Standalone session, explicit operator network policy | Build next for projects that cannot use fully prepared images. |
| 4 | Checkpoint → experiment → fork/restore | Standalone session, artifact collection, journal/storage checkpoint contract | Begin with stopped disk forks into a new session. Defer process-memory resume. |
| 5 | Warm prepared environments | Baseline phase timings and capacity accounting | Measure before building a pool. Could advance if measurements show startup dominates. |
| 6 | Credentials supplied outside the guest | Qualified outbound proxy and credential authority | Later, scoped service broker first; broad TLS interception only if a concrete use case requires it. |
| 7 | Native Apple Silicon execution backend | Stable lifecycle/ownership conformance suite | Separate substantial project; do not block the Linux release on it. |

## Phase 1 — Standalone execution and assistant access

1. Define a durable standalone session binding the initiating person, team/machine authorization, immutable image and repository seed, resource identity, epoch, limits and lifecycle state. Reuse Heartbox lifecycle/execution helpers beneath that contract; do not invent a coordinator conversation or let an external client impersonate an existing fleet attempt. A fleet worker and external client must never drive the same resource concurrently.
2. Add a thin external command driver over authenticated, unprivileged Heartbox execution. Expose create/status/exec/cancel/read/write/diff/collect/destroy through one HTTP contract and a CLI. An exec result includes command identity, stdout/stderr, exit status, truncation, timeout/cancellation and any uncertain cleanup. Large outputs stay in bounded artifacts with explicit retrieval.
3. Add a stdio MCP adapter to the same HTTP/CLI boundary. Suggested names: `heartbox_create`, `heartbox_exec`, `heartbox_read_file`, `heartbox_write_file`, `heartbox_diff`, `heartbox_collect`, `heartbox_status`, `heartbox_destroy`. Return structured tool errors and operation IDs. Provide project-local install instructions for Codex, Claude Code and Cursor; do not rewrite user configuration automatically.
4. Start with a complete committed repository bundle and prepared dependencies, matching current Heartbox bootstrap. Make uncommitted local source import an explicit later capability, rather than claiming TryBoxi-style continuous sync exists. Dev-server port exposure is optional after exec/files are usable: a person-bound loopback-only forward with explicit close and session cleanup, not a public tunnel.

Gate: one end-to-end journey through each CLI/HTTP/MCP front door creates an owned native worker, executes a real test command, returns a nonzero exit correctly, reads/writes within the worker workspace, and collects artifacts before exact stop/delete. Two people cannot operate each other's session. Revocation fences new effects. A cancelled command is joined or remains explicitly uncertain; a lost create/delete response is reconciled by exact resource observation, never blindly replayed. Record timings and cleanup evidence. External-model token spend is not inferable from the Heartbox command API and must not be reported as measured Hearth spend.

## Phase 2 — Review and retrieve without bypassing publication

1. Produce an immutable manifest with base identity, selected repository-relative paths, content hashes, deletion markers, size/type and originating session/command. Store bytes outside the disposable worker before teardown. The existing bounded `changes.snapshot` can be a preview, not the authoritative export.
2. Support complete binary/text artifact export and selected-file download. Keep exported artifacts separate from applying code to the canonical target.
3. For code changes, build a selected-path proposal in an isolated candidate, compare against the recorded base and current target, run configured checks, then publish through the existing serialized mechanism. Conflicts leave the canonical tree untouched. Do not turn `pull` into an unchecked overwrite of another person's edits.
4. Define undo precisely: an exported local file can be restored from its local before-image; a published repository change is undone by a new reviewed/verified reverse proposal. Neither action rewrites journal history or resets the shared canonical checkout.

Gate: a formatter result and a binary artifact round-trip; changed/deleted/renamed paths have explicit outcomes; concurrent canonical edits are preserved or produce a visible conflict; out-of-scope paths are refused; proposal receipts and exported bytes survive worker deletion. A selected change failing a configured check cannot publish. Undo restores the expected content while keeping unrelated later edits/history intact.

## Phase 3 — Controlled outbound requests

Add an operator-configured outbound route for public package registries and named hosts. Preserve the current no-egress profile as the default. A blocked command produces a destination request associated with its session; the person can approve an allowed destination for a bounded duration or decline it. Agents may request, not grant. A grant records who approved, destination/preset, expiry and session scope. Revocation/expiry is enforced at the host route, not only by the assistant prompt.

This needs both an actual egress proxy/path and host-policy changes: today's per-TAP rules and qualified namespace have no external forwarding. Implement and qualify on dedicated infrastructure first. No generic open-network setup window, credential interception, LAN access or changes to running hosts are part of this slice.

Gate: a real worker fetches from an approved registry while an unapproved public host and existing host/LAN boundaries remain blocked; a declined/expired/revoked grant cannot authorize a new connection. Exact grant/request events survive restart. Run ordinary build/test using fetched dependencies and retain destination/latency evidence. Package downloads are separately visible from model/forge control-plane traffic.

## Phase 4 — Checkpoint experiments

Start with a stopped/joined worker disk checkpoint and a new forked session: label checkpoint → create fresh identity from its disk state → run experiment → export result or discard the fork. Preserve the original session. If restore is offered, restore into a new session rather than moving a live disk behind its journal.

Bind storage/checkpoint identity to person, machine, thread/session, epoch and journal watermark; publish the reference only after storage exists. Apply Hearth's existing cross-store reconciliation rule: disk state alone cannot authorize replay of old tools, approvals or uncertain operations. Running-memory snapshots remain a separate backend capability and same-host cache with cold-start fallback, not portable migration.

Gate: a dependency-upgrade experiment forks from known disk content, produces a result, and leaves the original unchanged. Interrupted checkpoint publication stays pending until reconciled; restoring cannot rerun an uncertain external effect. Show exactly what returns (disk/files, transcript branch and, only if qualified later, process memory).

## Phase 5 — Measure startup, then decide on warming

Instrument scheduler wait, clone/create, boot, certificate admission, workspace transfer and command-ready latency now, using Phase 1's real journeys. Measure at least 30 cold/prepared starts and report P50/P95 with image/repository sizes, host capacity and peak memory/disk use. Do not import TryBoxi's Mac timings as Hearth targets.

First improve the measured dominant phase using existing prepared images and CoW storage. Prototype a bounded warm pool only if boot/create remains a meaningful part of the user wait. Proposed go/no-go: at least 20% lower P95 time-to-first-command in the same workload without worsening active-job capacity or retained-diagnostic guarantees. Count warm resources in admission; evict unused clean templates before rejecting active work. Never warm from a person's working disk or transfer its credentials/identity into a new session.

## Later decisions

**Credentials outside the guest.** After Phase 3, inventory an actual private-registry/API need. Prefer a fixed service-specific broker that applies the credential outside the guest and exposes only the needed operation. A general placeholder-swapping/TLS proxy adds certificate-trust, protocol and response-handling work; select it only for a demonstrated requirement. Gate with a fake credential and real private-service-compatible fixture: secret absent from guest files/environment/output; allowed operation succeeds; unauthorized destination/operation refused; revocation effective. Do not claim this removes all sensitive information from model-visible service responses.

**Native Apple Silicon backend.** Scope a separate backend over Virtualization.framework with explicit alternatives to Linux KVM, ZFS, jailer/cgroups and per-TAP nftables. Keep control-plane ownership, identity, journal, artifacts and publication contracts. First prove image boot, person execution, files, cancellation/join, isolation and teardown against the same conformance suite on one supported Mac. Then measure and compare with the existing Linux route. State architecture/macOS requirements and unsupported snapshot semantics; do not promise Linux-host qualification automatically transfers to macOS.

## First implementation ticket

Ship Phase 1's CLI/HTTP create → exec → inspect → collect → destroy journey and its durable standalone owner/admission contract, then connect the MCP adapter. Keep prepared images and restricted network. Attach a concrete Phase 2 selected-change review to that journey before enabling canonical imports. The remainder is a sequenced backlog with explicit evidence gates, not a commitment to build every feature.

## Verification boundary

This plan is based on source/runbook inspection only. No service, host socket, VM, model, package registry, build, test, deployment or network-policy change was invoked while drafting it. The AKV prototype's evidence is separate. Preserve the shared checkout's dirty source and existing qualification history.


## Phase 1 delivery

The standalone implementation, limits and HTTP/CLI/MCP contracts are in [the tools runbook](../operations/heartbox-tools.md). Verification and remaining native qualification gates are in [the delivery receipt](../verification/heartbox-standalone-2026-10-25/README.md). Source is isolated from the shared checkout; no serving installation is changed by this delivery.

## Phase 2 delivery

Selected-file review/export and verified canonical import/reversal are implemented
in the isolated candidate. See [the operator contract](../operations/heartbox-selected-files.md)
and [the phase 2 verification receipt](../verification/heartbox-selected-files-2026-10-25/README.md)
for exact executed checks and remaining gates.
