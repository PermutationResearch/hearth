**Archive location:** The snapshot originally recorded below at `docs/.review-gaeD85/` was moved intact to `/Users/cno/hearth-wt/review-gaeD85/`. Historical paths in this report and raw logs identify its original location.

# Hearth: security, correctness, fuzzing, and market-readiness review

## Decision

**Do not release this build to untrusted customers.** The review reproduced guest-to-host file deletion and an unbounded chart-generation loop. Source review also found cross-person execution, unsafe recovery and disk lifecycle paths, an upgrade failure, and incomplete revocation enforcement.

This was a review and verification pass, not a remediation pass. No product source files were changed, no service was deployed, and no release was approved. A passing frontend build is not evidence that the whole product is safe or production-built.

## Scope and evidence labels

Reviewed the Rust host, control plane, CLI, lifted agent/runtime/provider crates, OptChat integration, SQL migrations, NixOS guest configuration, React console, existing tests and operational scripts. Five independent read-only reviewers covered control correctness, control security, privileged host operations, agent/CLI behavior, and console readiness. The first extension-based reviewer launch failed authentication; a separate native review fan-out completed. Failed launches are not counted as reviews.

The checkout was changing independently during the review. The reproducible primary snapshot is `docs/.review-gaeD85/source`, with 448 source/evidence files and manifest SHA-256 `a0fd973e3b86fb5fed6fb9f42f8a6107d2148a526baad1c0bb73b3a1f4a03182`. Manifest construction is documented in `docs/.review-gaeD85/source-fingerprint.txt`. Frontend dependencies and generated bundles are excluded from that fingerprint.

- **EXERCISED:** Observed against that snapshot using the stated environment and harness.
- **SOURCE / [INFERENCE]:** The code path was inspected; the resulting exploit, failure, or interleaving was not run end to end.
- **CURRENT-SOURCE DELTA:** Independently changed checkout files were compared after the primary snapshot. This is not a new complete build or runtime certification.
- **NOT RUN:** A required tool, permission, service, or environment was unavailable.

Unless explicitly marked current, file/line references below are relative to the primary snapshot root. Do not assume they still identify the same lines in the moving checkout.

## Checks actually performed

| Check | Observed result | Limit |
|---|---|---|
| Locked console install | `npm ci --ignore-scripts --no-audit --no-fund` passed | Isolated snapshot/cache; no product lockfile changes |
| Console typecheck | Passed, including the e2e TypeScript project | Type correctness, not browser behavior |
| Console production build | Passed | Vite warned about chunks over 500 kB |
| Console tests | 17 files, 132 tests passed | Snapshot only; jsdom emitted a canvas-not-implemented notice and a null-select-value warning |
| JavaScript dependency audit | `npm audit --json` reported zero vulnerabilities | Known-advisory scan, not application security proof |
| Host source build/tests | Exact unmodified snapshot host sources compiled through an auxiliary manifest; 50 tests passed, 1 failed | macOS compatibility/FakeSys checks, not Linux/KVM/ZFS qualification; the 11 cached dependency versions match the lockfile |
| Host program smoke | Compiled `hearth-host --help` executed successfully | CLI launch only; no real VM lifecycle |
| Host RPC input mutation | 4,010 inputs; zero panics and zero malformed JSON responses | FakeSys; deterministic mutation, not coverage-guided fuzzing |
| Guest-account path probes | Absolute and `..` names both deleted a disposable sentinel outside the guest directory; `apply` returned success | Only review-owned temporary files were targeted; no real host files damaged |
| Account-collision probe | Snapshot rejected first call after changing passwd; retry then overwrote the unmanaged group | Concurrent work fixed the preflight ordering in current source; current tests not run |
| Numeric parser mutation | 1,000 inputs; 192 accepted non-finite results | Small deterministic corpus, not exhaustive numerical analysis |
| Chart boundary probes | 8 ranges; `ticks(0, 1.7e308)` exceeded a 75 ms computation deadline and was terminated | Isolated worker with a 32 MiB old-generation limit prevented an uncontrolled browser/process hang |
| Actual browser surface | Production assets rendered; desktop signed-out page and keyboard link focus observed; phone page at 375 px had no horizontal overflow; explicit backend-503 error state rendered | Assets fulfilled from the built snapshot because binding a local server is denied; no fabricated successful backend; no authenticated E2E claim |
| Render-policy capability probe | Exact render CSP and `sandbox="allow-scripts"` allowed WebRTC construction and local SDP creation | `iceServers: []`; no STUN destination or external egress configured; exfiltration not proven |
| Rust advisory scan | Cached RustSec scan reported `rsa 0.9.10` advisory and unmaintained `paste 1.0.15` | `--no-fetch --stale`; database freshness and product exploitability not established |
| Operational shell syntax | All 18 top-level/shared shell scripts parsed with `bash -n` individually | Scripts were not executed against real infrastructure |

### Checks not completed

- **Daybreak Red was not run.** No authorized Daybreak-capable tool or endpoint is exposed in this session. OpenAI documents it as an access-controlled cybersecurity model alias, not a standalone fuzzing executable; the documented alias is deprecated in favor of the latest available cyber model. See [official Daybreak model documentation](https://developers.openai.com/api/docs/models/gpt-daybreak-red-latest). The local checks above are not equivalent to Daybreak Red or a professional penetration-test certification.
- **Canonical Rust workspace build/tests:** the shared compiler wrapper failed on sccache permissions. Removing the wrapper exposed missing cached locked crates; offline builds could not download them, and online attempts were rejected by the network proxy with CONNECT 403. A fresh isolated Cargo cache encountered the same network denial. An exact-source host-only auxiliary manifest recovered useful local coverage without changing production code or dependency versions.
- **Linux/KVM/ZFS/OIDC/Postgres stack:** starting `fcnest` failed with `unlinkat .../ha.stdout.log: operation not permitted`. No local Postgres executables were on PATH. Therefore no migration execution, real certificate/SSH cancellation, host boot lifecycle, authenticated console E2E, or restore drill is claimed.
- **Live local web listener:** Vite binding `127.0.0.1:43187` failed with `listen EPERM`. Browser checks used the actual built assets with an explicitly unavailable backend, not a mock successful application stack.
- **Fresh RustSec fetch:** the advisory clone failed on a `.git/hooks/docs.url` permission error. The existing local advisory database was used and labeled stale-permitted.

Machine-readable observations are in `docs/.review-gaeD85/evidence.json`. Runnable probes are `docs/.review-gaeD85/chart-fuzz.mjs` and `docs/.review-gaeD85/host-check/adversarial.rs`, with the auxiliary Cargo manifest beside the Rust probe.

## Release-blocking findings

### R1 — Guest-controlled account names can delete host files

**High; EXERCISED on snapshot; unchanged vulnerable path confirmed in current source.** Snapshot: `crates/hearth-host/src/host/accounts.rs:166-187,271-274`; deletion helper `src/host.rs:947-953`. Current: `host/accounts.rs:210-215,254-258,339-342`; helper `host.rs:948-954`.

Guest-controlled account metadata reaches a root-owned host cleanup operation without validation or directory containment. An isolated snapshot check confirmed that invalid guest records can delete review-owned files outside the guest tree, while refresh reports success. The same code path runs with the host command's privileges.

**Remedy:** Validate guest-derived managed identities before writing and enforce directory containment at the deletion boundary. A guest-writable marker is not provenance. Add a regression asserting invalid guest records cannot modify host-owned state.

### R2 — A machine editor can cause execution as another person

**High; SOURCE / [INFERENCE].** `crates/hearth-control/src/threads/mod.rs:189-194,645-670,1146-1157`; `threads/calls.rs:273-282,310-343`; `authz.rs:197-221`.

Thread messaging, approval, and mode changes authorize the requester as a machine editor, while tool execution uses `thread.started_by`. A nonsudo editor can steer a sudo-enabled person's thread and have commands execute with that starter's Unix and potentially cross-machine authority. Rechecking the starter's access does not authorize the person currently steering the thread.

**Remedy:** Bind steering, approval, and mode changes to the execution identity, or implement an explicit identity transfer that does not retain the previous person's credentials or home. Do not silently turn shared editing into delegated impersonation.

### R3 — Shared teammate verification executes editor-written commands as future askers

**High; SOURCE / [INFERENCE].** `crates/hearth-control/src/threads/teammates.rs:275-307,539-559`; `threads/run.rs:77-83`; `threads/calls.rs:476-498`.

An editor can change a shared teammate's `verify` shell command. A later asker runs that configuration as their own account, and verification bypasses tool approval even in `ask` mode. This creates a direct cross-person command-execution path that does not require persuading the model to issue a malicious tool call.

**Remedy:** Restrict executable shared configuration to the appropriate owner-level trust boundary or require the asker to approve the exact command/configuration revision before execution.

### R4 — Migration 15 can fail on valid historical rows

**High; SOURCE / [INFERENCE].** `crates/hearth-control/migrations/0015_people_accounts.sql:50-51`; `0012_teammates.sql:70-72,96-97`; `0011_routines.sql:72-74,95-96`.

The migration updates every teammate/routine whose workdir is `/root`. Existing triggers reject every update to an already removed row. A database containing a removed default-workdir record therefore rejects the migration and rolls back the migration transaction.

**Remedy:** Exclude removed historical rows from the conversion. Exercise an upgrade from a populated pre-15 database with removed teammates and routines, not just a clean-schema install.

### R5 — Accepted asks/firings can disappear across a creation crash

**High; SOURCE / [INFERENCE].** `crates/hearth-control/src/threads/mod.rs:531-569,627-629,1086-1088`; `threads/routines.rs:707-718`; `threads/teammates.rs:695-722`.

Thread insertion commits before its initial message and runnable state. A crash in that gap leaves an idle thread without the accepted work; recovery selects running threads, while queue recovery treats thread existence as successful dispatch.

**Remedy:** Atomically persist thread creation, the initial message, and runnable ownership/state. Spawn only after commit; recovery must recognize durable runnable work rather than a bare thread row.

### R6 — Lease recovery does not fence a still-live old runner

**High; SOURCE / [INFERENCE].** `crates/hearth-control/src/threads/mod.rs:1081-1110,1516-1531`; `threads/calls.rs:200-225`; `threads/run.rs:505-570`.

A runner can survive failed lease renewal while recovery starts another task. Call claims do not check lease generation or prior call state, and stale termination can still append terminal events or cancel replacement work. Existing tests that abort the old runner before takeover do not exercise this interleaving.

**Remedy:** Fence every execution and mutation with a distinct run generation checked under the thread lock. Losing ownership must prevent side effects and roll back terminal-state writes, not merely make a late update affect zero rows.

### R7 — Host lifecycle crash windows can leave two writers or truncate a disk

**High; SOURCE / [INFERENCE].** `crates/hearth-host/src/host.rs:301-334,407-420,657-669,711-715,785-813`.

Three separate invariants are missing:

- Firecracker is spawned before its PID/state save. Save failure or a crash leaves an unrecorded live VMM while the record still says stopped.
- A crash or persistent unmount failure can leave the guest disk mounted on the host. Starting again does not prove the device is no longer mounted, allowing host and guest kernels to write it independently.
- Growth changes the actual zvol/filesystem before saving the new size. A later request larger than the stale record but smaller than the real device can reduce `volsize` and truncate the filesystem.

**Remedy:** Introduce recoverable starting/growing state and reconcile real process, mount, and volume ownership before disk operations or boot. Never lower actual device size; clean up failed launches and refuse unresolved mounts.

### R8 — A guest can prevent the promised host stop deadline

**High; SOURCE / [INFERENCE].** `crates/hearth-host/src/host.rs:353-374,756-771`; `src/sys/real.rs:16-21`.

Synchronous SSH `systemctl poweroff` runs while holding the global host lock before the stop-timeout polling begins. SSH's connection timeout does not bound an authenticated command. A guest-controlled startup/command/session can therefore block shutdown and unrelated machine management indefinitely.

**Remedy:** Start one overall deadline before SSH, terminate the subprocess at expiry, and continue to forced VMM shutdown and reconciliation.

### R9 — Remote cancellation loses cleanup authority after certificate expiry

**High; SOURCE / [INFERENCE].** `crates/hearth-control/src/sshexec.rs:140-171`; `sshca.rs:18-22`; `tools.rs:23,480-484`; `threads/mod.rs:86`.

Cleanup opens a new SSH connection with the original five-minute certificate, although bash and verification may run longer. After expiry that connection cannot authenticate. Cleanup errors are ignored, but tool text can still assert all processes were killed.

**Remedy:** Retain an authorized cleanup channel or obtain fresh cleanup authorization. Check and report cleanup outcomes; represent uncertain remote effects explicitly instead of asserting success.

### R10 — The first SSH stderr line bypasses the output cap

**High; SOURCE / [INFERENCE].** `crates/hearth-control/src/sshexec.rs:289-310`; `sshca.rs:116-130`; `images/nixos/guest.nix:72-87`.

The process-group-marker reader accumulates an unrestricted first line before capped reading starts. Guest-controlled SSH startup output without a newline can grow control-plane memory without the intended bound. The retained first line can also exceed the final output cap even when it eventually terminates.

**Remedy:** Bound marker parsing itself and route all remaining bytes through the cap. Disable irrelevant SSH user-rc behavior where appropriate, but do not rely on guest configuration instead of bounding input.

### R11 — A persisted numeric table can make chart generation unbounded

**High; EXERCISED.** `web/console/src/tableChart.ts:62-89,251-258`; `components/TableChart.tsx:267-270`.

An extreme but finite numeric table selects a line chart and causes tick generation to exceed a bounded worker deadline. The root cause is overflow in the loop's termination bound; 192 of 1,000 additional parser inputs were accepted with non-finite values. Because replies are persisted, revisiting one can re-trigger this denial of service.

**Remedy:** Reject non-finite/unrepresentable chart values and derived ratios/ranges; bound tick generation by an explicit iteration count. Fall back to the original readable table rather than constructing an unsafe chart. Include extreme positive/negative values, scale overflow, underflow, and ratios in the regression.

### R12 — Approval details do not disclose destructive file mutations

**High; SOURCE / [INFERENCE].** `web/console/src/threads.ts:53-57`; `pages/ThreadView.tsx:542-543`; `crates/hearth-control/src/tools.rs:138-166,410-412`.

`write_file` and `edit_file` approval details show only a path, not the proposed contents or old/new text. Different destructive mutations to the same file look identical to the approving person.

**Remedy:** Keep compact timeline summaries, but show the full mutation or a faithful diff in the approval surface. The approved bytes must be the bytes admitted for execution.

### R13 — Cached thread navigation can mix journals and approval state

**High; SOURCE / [INFERENCE].** `web/console/src/pages/ThreadView.tsx:82`; `src/useThreadEvents.ts:29-43`; `src/threads.ts:221-224`.

The loaded subtree has no thread-specific key. Navigating between already-cached records reuses the reducer and draft state while only replacing EventSource. Sequence deduplication can then discard the new thread's events and show the previous thread's messages or approval context beneath the new action target.

**Remedy:** Reset the entire thread-local subtree on thread identity change, normally with a key. Exercise navigation between two already-cached threads, including pending approvals and drafts.

### R14 — Revoked sessions/access can retain streaming read access

**High for AHP session revocation; medium for SSE; SOURCE / [INFERENCE].** `crates/hearth-control/src/ahp_host/mod.rs:222-354,714-725`; `http.rs:1725-1767`; `threads/mod.rs:989-1000`.

AHP retains the principal from upgrade and only re-resolves the session for action dispatch; initialization/reconnect/history and live read paths lack equivalent current-session checks. SSE authenticates and authorizes once, then forwards broadcast events without retaining a revalidation path. Session revocation or membership removal therefore need not end already-open access.

**Remedy:** Revalidate live session and current resource authorization before data-bearing commands/events, and periodically while idle. Close affected sockets/streams promptly when either fails.

### R15 — Approval-mode changes and cancellation do not reliably stop later batch calls

**High for stale approval admission; medium for cancellation; SOURCE / [INFERENCE].** `crates/hearth-control/src/threads/calls.rs:17-35,120-225`; `threads/mod.rs:774-796`; `threads/teammates.rs:860-889,947`; `tools.rs:537-545,595-603`.

Mode is captured once for the batch, so changing `auto` to `ask` during a slow earlier call does not protect a later mutation. Cancellation is not checked between every call, and some cancelled wait/file operations become ordinary outcomes; subsequent journaled calls can still run.

**Remedy:** Check authoritative mode and cancellation when admitting each call under the execution-state lock. Preserve cancellation as a distinct outcome across all tool adapters.

### R16 — Ambiguous host failures erase the only registry reference

**High operational risk; SOURCE / [INFERENCE].** `crates/hearth-control/src/service.rs:771-797,899-925`; `hostrpc.rs:129-149`.

Create/clone deletes its reserved registry record on any host RPC error. Timeout or a lost/unreadable reply does not prove the host failed; a successfully created resource can become orphaned and inaccessible through Hearth, while a retry allocates another host identity.

**Remedy:** Preserve ambiguous reservations and reconcile the same host-machine identity through `show`. Delete the reservation only after confirmed absence or confirmed rollback.

### R17 — Authenticated render HTML is cached beyond authorization changes

**Medium/high confidentiality risk; SOURCE / [INFERENCE].** `crates/hearth-control/src/renders.rs:149-152`; `http.rs:1525-1527`; `threads/mod.rs:1342-1361`.

A render is served with `private, max-age=86400, immutable` at a session-independent URL. A browser can reuse it without rechecking current access after logout/revocation or for a subsequent user of the same browser profile. Immutable content does not imply immutable authorization.

**Remedy:** Use `Cache-Control: no-store` for authenticated render documents and verify load/revoke/reopen behavior in a real browser.

## Other actionable findings

All rows below are **SOURCE / [INFERENCE]**, not exercised failure claims, unless a different status is stated.

| Priority | Finding and evidence | Smallest safe action |
|---|---|---|
| P2 | Existing threads retain `/root` workdirs while tools now use per-person accounts. `migrations/0007_thread_tools.sql:7-8`, `0015_people_accounts.sql:41-51`, `threads/mod.rs:160-177`. | Migrate legacy defaults to each execution identity's intended home/workspace; preserve custom paths. |
| P2 | Manual routine Run now and scheduled/inbox dispatch do not share one teammate reservation. `threads/routines.rs:433-452,535-570`; `threads/teammates.rs:604-643`. | Use one teammate lock/reservation in every dispatch path. |
| P2 | `edit_file` reads and replaces across separate SSH operations without a version check; concurrent edits silently overwrite each other. `tools.rs:650-684`. | Compare expected content/hash under a shared writer lock immediately before atomic replacement; refuse stale edits. |
| P2 | File replacement loses executable/readability bits and reads through a symlink before replacing the link itself. `tools.rs:570-600,683-685`. | Preserve existing regular-file permissions and define/enforce symlink semantics. |
| P2 | Worktree removal checks idle state, awaits remote work, and can force-remove changes created by a newly started turn. `threads/changes.rs:272-307`; `threads/mod.rs:1425-1453`. | Reserve removal against turn-start before leaving the transaction. |
| P2 | Concurrent teammate patches write back full stale definitions. `threads/teammates.rs:283-330`. | Lock and reread before patching, following the existing routine update pattern. |
| P2 | Grant creation checks membership separately from insertion and can race removal, restoring access on later re-add. `service.rs:1560-1579,495-507`. | Coordinate membership locking and grant insertion/removal transactionally. |
| P2 | First-use Unix-name allocation does not recover from a unique-constraint collision between users. `people.rs:91-101`; migration 15 line 10. | Serialize allocation or handle the unique violation in a savepoint and retry the suffix. |
| P2 | Clone rollback unconditionally destroys target resources/state without proving this invocation created them. `hearth-host/src/host.rs:443-466,605-615`. | Reuse create's exclusive reservation and resource-ownership tracking. The passing pre-existing-dataset test does not cover the post-check race or unrecorded directory. |
| P2 | Account-file replacement unlinks the old passwd/shadow/group file before writing the replacement. `hearth-host/src/host.rs:919-933`; `host/accounts.rs:364-371`. | Write/sync a new exclusive sibling and atomically rename; sync the directory for crash durability. |
| P2 | Clone personalization resets only root principals and can retain source per-person principals on supported low-level starts without account refresh. `hearth-host/src/host.rs:864-887,284-286`; `rpc.rs:43-49`. | Remove all inherited principal files, then explicitly populate the clone's authorized identities. |
| P2 | Guest-controlled account files are read and copied without byte/row/field limits. `hearth-host/src/host/accounts.rs:330-344`. | Bound disk-derived inputs before materializing them. Current preflight reads all four tables but still has no bounds. |
| P2 | Guest serial output grows an ordinary unbounded host `serial.log`. `hearth-host/src/sys/real.rs:36-45`; `firecracker.rs:7`. | Cap/rotate the sink or enforce per-machine storage quotas that protect shared state. |
| P2 | Web login state/PKCE is server-side but not bound to the initiating browser. `auth.rs:141-203`; `http.rs:445-450,506-517`. | Bind the transaction to an unpredictable short-lived HttpOnly browser cookie and consume/clear it at callback. |
| P2 | Omitted `email_verified` is accepted for email-based authorization lookup; only explicit false is rejected. `oidc.rs:116-119`; `auth.rs:470-487`; `service.rs:572-590`. | Require explicit verified status for email-based grants; keep unverified email display-only. Exploitation depends on the configured identity provider allowing the relevant claim. |
| P2 | Issuer trailing-slash normalization accepts discovery but can reject correctly issued ID tokens. `oidc.rs:154,169-172,242`; `auth.rs:97-101,196-198,479`. | Preserve canonical issuer identity verbatim; normalize only discovery-URL construction. |
| P3 | Global email lookup precedes target-team authorization and leaks registration through different errors. `http.rs:615-617,830-834,954-968`. | Authorize target access before resolving email. |
| P2 | Logout leaves process-wide query-cache data available to history navigation. `web/console/src/queries.ts:74-75,169-170`; `components/Shell.tsx:201`. | Cancel requests and clear authenticated caches on successful logout, or perform a full document transition. |
| P2 | Composer completion unconditionally clears text typed after submission; pending Enter can submit duplicate work. `pages/ThreadView.tsx:602-605,660`; `pages/Overview.tsx:121-140`. | Guard pending sends and clear only the submitted draft; retain and report failed sends. |
| P2 | Mobile sidebar/changes sheets lack initial focus, background inactivity, containment/restoration, and complete keyboard dismissal. `components/Shell.tsx:94-100,208-217`; `pages/ThreadView.tsx:238-253`; `styles.css:194-199,429-430`. | Reuse a native-dialog modal pattern for mobile overlays; verify keyboard behavior, not only click/automated scans. |
| P2 | Compression can continue making model calls after its thread/ancestor token budget is exhausted. `threads/run.rs:27-30,348-418`. | Check budget before each compressor dispatch; retain completed compression work when stopping. |
| P2 | Provider usage arithmetic clamps individual values then adds/subtracts unchecked, allowing overflow panic/wrapped undercount on malformed reports. `models.rs:272-299`. | Use checked arithmetic and reject impossible reports or saturate consistently without wrapping. |
| P2 | Hearth's model seam drops private reasoning-continuation items used by the stateless Responses adapter. `models.rs:121-126,258-263`; `threads/run.rs:654-665`; `agent/provider-http/src/responses.rs:109-120,288-337`. | Persist/replay typed private provider state without exposing it as user-visible text. Provider rejection/cost impact was not measured. |
| P2 | Untrusted model/tool text reaches the local CLI without terminal control-character escaping. `hearth-cli/src/attach.rs:88-91,107,153,222-224,239-240`; `threads.rs:217-222`. | Escape control sequences at human-readable boundaries; keep ordinary newlines and explicitly supported formatting. Clipboard/display effects are terminal-dependent; no code execution is claimed. |
| P2 / contract decision | Hearth journals `Reply.truncated` but can still admit its calls and complete truncated text, unlike the lifted executor's fail-closed rule. `threads/run.rs:173-239`; `agent/transport/src/executor.rs:1108-1118`. | Define one explicit incomplete-response/tool-admission contract; do not silently represent incomplete answers as complete. No malformed tool execution was demonstrated. |

### Optional lifted-library defects

These were found in the requested lifted-agent scope, but no production Hearth caller of these optional paths was established. They are not presented as currently reachable through the built-in thread runner.

| Priority | Finding | Action |
|---|---|---|
| P2 | Lazy MCP discovery drops configured allow/deny filters. `crates/agent/tools/src/mcp_host.rs:61-84,202-226`; reusable filter at `mcp_protocol.rs:687-707`. | Retain the server filters and reuse the existing filtered-entry builder before committing discovery. |
| P2 | Lazy MCP pagination returns for `next_cursor` without retaining that page's tools, leaving only the final page. `mcp_host.rs:202-226`. | Accumulate filtered pages and commit only when discovery completes; discard partial discovery on failure. |
| P2 | Detached results bypass the foreground reconciliation-required stop gate; cancellation/panic can be represented with unjustified cleanup certainty. `agent/transport/src/executor.rs:1406-1456` versus `1313-1332`; `detach.rs:429-435`. | Enforce the same typed reconciliation gate before provider continuation and preserve unknown effects/cleanup state. |

### Render networking remains an unresolved boundary

`crates/hearth-control/src/renders.rs:21-23` and `web/console/src/components/HtmlRenderFrame.tsx:55` permit arbitrary scripts inside an opaque-origin sandbox while the documentation promises a network-free page. In a browser probe using the exact CSP/sandbox, WebRTC construction and local offer creation remained available. No STUN endpoint was configured, no external traffic was intentionally sent, and no exfiltration was demonstrated.

**Do not treat CSP as proven network isolation.** Validate WebRTC/DNS/navigation and other egress classes under supported browsers with controlled destinations and capture. If the product contract truly requires zero egress, use an enforceable isolated rendering boundary or disable active arbitrary scripts until that guarantee exists. This is a conditional design/security risk, not a confirmed network-exfiltration exploit.

## Concurrent changes and superseded evidence

The original checkout changed after snapshot creation, including host accounts, people/service/thread code, NixOS users/sudo configuration, CLI SSH setup, and several console pages/types/tests. Independent follow-up reviews compared those changes rather than overwriting them.

- **Account-collision refusal ordering is fixed in current source:** `crates/hearth-host/src/host/accounts.rs:205-253,282` reads/validates all relevant tables before the first passwd write. The snapshot's failing existing test is baseline evidence, not a claim that current tests fail. Current tests were not rerun.
- **Host path containment remains unfixed:** current `accounts.rs:210-215,254-258,339-342` still sends guest-derived identity data into host-side cleanup.
- The current `host.rs` delta was formatting only; the lifecycle, rollback, mount, stop and disk-growth findings remain.
- Current NixOS configuration now explicitly keeps mutable users, enables sudo and includes host-written sudoers at `images/nixos/guest.nix:88-96`. This improves integration but is not boot/runtime evidence.
- **Current console delta has a likely build blocker, not yet compiled:** `web/console/src/types.ts:5-9` requires `Me.login`, while `web/console/tests/pages.test.tsx:43-46` still constructs `Me` without it. The configured typecheck includes tests. Fix the fixture and rerun the typecheck/build on a frozen current tree.
- **Current console delta adds stale Accounts-panel data:** `web/console/src/queries.ts:108-113,140-153,176-182,221-230` refreshes account eligibility only after sudo changes, not after machine starts, grants, or team membership changes. Invalidate relevant query keys after those mutations; state the refresh policy for external transitions.
- **Current console delta uses a non-focusable overflow wrapper for Accounts:** `web/console/src/pages/MachineSettings.tsx:65-67` does not reuse the keyboard-scroll `TableWrap`. Reuse the existing component.
- Independent current-source control/host reviews confirmed that the execution-identity, migration/recovery, lifecycle, cancellation and host-containment findings remain. The current console review confirmed the previous console blockers remain. These follow-ups were read-only; the current tree has not been compiled or tested.

## Dependency findings: disposition, not alarm counting

- `rsa 0.9.10`: cached RustSec reports [RUSTSEC-2023-0071](https://rustsec.org/advisories/RUSTSEC-2023-0071.html), the Marvin private-key timing side channel. Dependency path is `rsa <- jsonwebtoken <- hearth-control`. The observed application seam verifies identity-provider tokens using public keys; this review did not establish an exposed RSA private-key operation. Record reachability and mitigation before release; an affected version alone is not proof of an exploitable Hearth endpoint.
- `paste 1.0.15`: [RUSTSEC-2024-0436](https://rustsec.org/advisories/RUSTSEC-2024-0436.html) reports an unmaintained dependency reached through tokenizers and the lifted context/transport chain. This is maintenance risk, not a demonstrated exploit.
- `npm audit` reported no known vulnerabilities. That does not clear the application-level trust-boundary findings above.

## Market-release gates

1. **Restore the host/identity boundaries first.** Close R1-R3 before exposing a host to untrusted customers; add regression coverage for untrusted guest account metadata and distinct user privilege levels.
2. **Make recovery conservative and durable.** Resolve migration compatibility, atomic initial work, run fencing, ambiguous RPC reconciliation and actual disk/process/mount ownership. Exercise process kills and lost replies, not only clean-path tests.
3. **Make approval/revocation truthful.** Show exact mutations; reset thread-local state; check current authority per call and per stream; report uncertain cleanup without asserting success.
4. **Qualify a frozen Linux release candidate.** Full locked workspace tests and strict lint; fresh dependency advisories; populated-database upgrades; real OIDC login/logout/revocation; SSH tools after certificate expiry; KVM/ZFS create/start/stop/grow/clone/delete and failure injection; authenticated desktop/phone browser workflows; backup/restore.
5. **Complete production isolation.** `README.md:28-32` explicitly excludes the jailer. Firecracker is launched under the host command's root identity (`sys/real.rs:38-48`); TAP setup installs no host filtering (`host.rs:692-705`); the guest firewall is disabled (`images/nixos/guest.nix:35-40`); guest-owned filesystems are mounted by the host kernel. These are independent public-multitenant risks. No VMM or filesystem-kernel exploit was attempted or proven. Lack of a guest default route is not enforced isolation against a privileged guest.
6. **Publish deployment/recovery and support boundaries.** The inspected tree has development/smoke tooling but no `.github` release pipeline, system service/deployment module, top-level product license, or operator backup/restore procedure established by this review. Do not mistake architectural plans for shipped controls. `docs/BRIEFING.md:20` explicitly leaves the product license open; imported-code license/provenance files exist. License choice is a product/legal decision, not something this review should silently make.
7. **Constrain market claims to tested platforms.** Only aarch64 has historical boot evidence in the repository (`README.md:61`); this review did not rerun it. Do not advertise x86_64 support, hostile-tenant isolation, zero-egress renders, or crash-safe recovery without the corresponding current evidence.
8. **Update release-facing docs after cutover.** README status and briefing behavior are stale relative to implemented threads, account identities and console features; some SSH tests still assert the removed machine-wide principal contract (`tests/ssh_certs.rs:40-47,199-208`). Migrate those to meaningful per-person behavior assertions rather than merely repinning strings.

## Positive controls observed

Centralized role checks exist for ordinary CRUD; instance-admin status does not automatically grant machine access. RPC input size and unknown fields are rejected; fixed guest paths have useful symlink defenses; SSH host keys are pinned; migration checksums and append-only journals/audit are enforced. Successful thread completion couples answer/memory/events/notifications transactionally, and schedule firing insertion has a uniqueness constraint.

The console avoids raw-HTML Markdown rendering, handles SVG as images rather than injecting it into the page DOM, constrains render message sources and link schemes, and requires explicit confirmation for machine/worktree destruction. Imported agent code has recorded license provenance. These controls are worth preserving, but none neutralizes the reproduced disk-derived path escape or the separate execution-identity defects.

## Review artifacts

The isolated source snapshot, fingerprint, and machine-readable check results are retained under `docs/.review-gaeD85/`. These artifacts are not product code or a release-validation substitute. The current checkout is still changing; freeze a release candidate before relying on snapshot results.

**Bottom line:** substantial implementation and useful existing tests, but not a market-ready release. Finish the security and durability corrections, then obtain full Linux and authenticated end-to-end evidence on a frozen candidate. This review does not certify the absence of additional vulnerabilities.
