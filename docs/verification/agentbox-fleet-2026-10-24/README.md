# AgentBox coordinator verification — 2026-10-24

Latest status — 2026-10-25: functional acceptance reopened by the owner; the prior complete label was too broad. Real Docker worker publication passed; the separate corrected real NixOS/Firecracker smoke passed 14/14 with cleanup. Current console build / 32 focused tests passed. See the [completion audit](completion-audit.md) for exact source baselines, failed attempts and qualification limits. Older checkpoints below are historical. The [closure plan](../../plans/agentbox-fleet-closure.md) is authoritative for remaining acceptance gates.

Status: fleet source, real Docker two-worker publication, real failed-worker recovery and full host package tests passed. Real NixOS guest checks passed 11/12; a duplicate generated vsock listener is fixed in source but awaits image rebuild/capacity. Full acceptance remains open. No production rollout, cloud resource creation, commit or push occurred.

The accepted scope is in [the plan](../../plans/agentbox-fleet.md); operator setup and remaining live acceptance are in [the runbook](../../operations/agentbox-fleet.md).

## Source and environment

Base fa365ce on fix/repair-2026-10-23, with feature edits plus unrelated pre-existing native/OptChat/docs changes preserved. Rust builds ran serially in the task-owned fcnest copy `/home/cno.guest/hearth-agentbox-01a16eaa`, sharing the existing Cargo target without replacing another session's source. The earlier 55 feature-owned Rust/migration/config/fixture hashes matched at that checkpoint. The current source manifest now records 65 matching feature files, including diagnostic retention and the opt-in real harness; see source-manifest.json. Console source hashes are recorded separately; its production build ran locally and the resulting dist was copied into the Linux build for embedding.

AgentBox 0.33.0 and Docker 29.9.2 were installed as task-private tooling under `/home/cno.guest/hearth-agentbox-lab-01a16eaa`. Both version commands ran successfully. No hub, daemon or real worker was launched; no private daemon socket or data mount existed at inspection. Initial lab preparation stopped at its root-disk reserve check (about 2.1 GiB free). The Mac subsequently had about 4.5 GiB free, close to the briefing's 4 GiB floor. Shared builds and services were preserved. Firecracker and /dev/kvm were present; that does not qualify AgentBox execution. No cloud account, destination or deployment authorization is inferred.

## Executed checks

A combined corrected run passed 170 Rust tests (including CLI 7). After the final quarantine/cancellation/expiry changes, all 63 affected tests passed again. Together these cover 175 distinct focused Rust tests; this is not a single 175-test current workspace run.

| Suite | Passed |
|---|---:|
| AgentBox HTTP/CLI backend |21|
| Production-driver journeys |5|
| Proven failure settlement |7|
| Authenticated fleet HTTP |1|
| Real Git integration/recovery/quarantine |26|
| PostgreSQL fleet store/migration |21|
| Owned supervisor/failover/shutdown |9|
| Built-in coordinator tools |7|
| Bound transport outcomes |5|
| Worker binary Git transfer |3|
| Canonical home executor |4|
| Machine command seam |3|
| Existing subagents/tasks/thread-fleet/thread-tools |56|
| Fleet CLI |7|

The final 63 were driver 5, failures 7, Git 26, store 21, Home 4. Five driver journeys use real PostgreSQL, admitted home SSH, real Git and the built-in model loop, with external AgentBox REST/CLI fakes. They cover overlapping workers and sequential combined verification, check rejection, worker cancellation, lost-publication-reply observation, and cancellation of a canonical RPC waiting on the publication lock. The lock-blocked RPC is likely the prepublication observation call; the test does not claim to pause inside the merge itself. The separate home test demonstrates cancellation preventing later shell effects.

Fleet panel 7 tests passed after completion UI was added. Earlier related task/team-task tests 16 passed. Console typecheck and production build passed; Vite reported existing large-chunk warnings. No browser accessibility/live-console smoke was run.

Scoped hooks passed merge markers, case conflicts, large files, TOML, ShellCheck, rustfmt, guarded-column review and migration registration. YAML and configuration-eval hooks were skipped. JSON validation passed in the final scoped run. The staged-diff gitleaks hook ran with no staged changes; it was not a full-source secrets scan. Early formatting failures were corrected. The final scoped run passed all applicable hooks, including manifest JSON validation.

## Red/green evidence

- Backend protocol tests failed 5/5 on provider `state` before decoder correction;21 backend tests then passed.
- Installation binding failed against a no-op seam, then passed after write-once fingerprint admission.
- Retained-publication tests failed 5/5 against the unimplemented observation seam; all 7 retained-proof cases now pass, including tampered log/bundle/metadata/tree refusal.
- Deleted workers originally vanished from pending-publication recovery; the regression failed then passed after recovery selection and guarded SQL finalization.
- Proven preflight/verification settlement tests failed 3/7 against stubs; all 7 then passed. Unknown transport outcomes remain uncertain.
- Completion failed on empty/unfinished runs against the no-op seam; guarded nonempty/all-integrated sealing now passes. The panel test failed before the action existed and passed afterward.
- Home cancellation originally reported success after cancellation; forwarding and joined SSH cleanup now pass both in-flight and pre-cancelled cases. A non-Send watch-guard compile failure during this fix was corrected before the final 63-test run.
- Lease expiry originally changed destroying to uncertain; the regression reproduced it and passes after preserving deletion intent.
- A rejected independent-repository bundle originally imported worker objects into canonical storage; the regression reproduced it and passes with bounded private inspection and promotion after validation.
- Hidden tracked-byte changes were accepted under assume-unchanged/skip-worktree flags before fresh-index checks. Exact guard removal in the owned VM made both regression tests fail; restoration made both pass. The retained mutation patch still applies. The framework replay itself was not run against the dirty shared checkout.

## Review and remaining limits

Foundation spec/quality reviews and final source review ran. Final review found missing in-flight cancellation, erased deletion intent, and non-quarantined imports; all were corrected and re-review found no new blocking issue. New implementation files remain under 1000 lines.

Quarantine caps are 64 MiB bundle input, 512 MiB process virtual memory, 60 s CPU, 128 MiB per file and 256 MiB post-inspection directory size. These are bounded process/file checks, not a filesystem-wide quota or decompression qualification.

The earlier checkpoint did not run a real provider. The later Docker gate below proves creation, UID execution, overlapping workers, provider stop/deletion and artifact survival for its stated profile; cloud/provider failure-injection coverage remains limited. Physical NixOS/Firecracker/ZFS qualification remains separate. Failed/uncertain workers without durable receipts remain stopped until an explicit initiating-person disposal decision. Migration 0053 implements immutable 1–168-hour retention and a durable canonical decision-manifest receipt before authorized discard. It preserves journal pointers and bounded metadata, not uncollected worker files. Operator resolution of permanently lost artifacts/ambiguous resource identity remains explicit. No successful release or full-goal completion is claimed.

## Current retention and qualification-tooling checks

The current focused checks passed **74 Rust tests** across separate commands: driver 7, diagnostics 7, failure settlement 7, HTTP 2, retention/migration 11, store 21, supervisor 9, CLI 10. These counts include earlier suites and are not additive to the historical 175. The driver uses real home SSH, Git and PostgreSQL with an external AgentBox fixture. Its new retention journey observes stop without consent, retains uncollected work before the deadline, then proves canonical diagnostic bytes/hash and receipt exist before provider deletion, while the task remains open and the main proposal receipt stays absent.

A batch initially timed out after 90 seconds in the rejected-candidate driver case (5 other cases passed). That case passed in isolation, and the final seven-case driver run passed. The initial timeout remains unexplained. A retention test initially failed the existing machine-scoped journal trigger because its fixture omitted the machine identity; the corrected fixture uses a machine event counter and scoped insertion in one transaction. All 11 retention cases then passed. The upgrade regression first failed observing a legacy 0052 deletion after 0053, then passed after the narrow observation-only exception. No new deletion bypass was added.

The ignored real AgentBox harness compiled successfully and was reported **1 ignored / 0 executed**. It requires an explicitly configured real hub/image/socket before invocation with `--ignored`; this is not live qualification evidence. It uses a deterministic model fixture but actual AgentBox/CLI/Docker resources when explicitly run. The existing canonical SSH World remains a harness, not a physical Firecracker smoke.

Fleet panel **16** tests, application/e2e TypeScript typecheck, and the console production build passed. Vite retained its large-chunk warnings. The resulting dist was copied into the task-owned Linux source before the final retention/driver build. No browser accessibility smoke, full workspace tests, full clippy sweep or production migration ran.

Scoped hooks passed merge markers, case conflicts, large files, rustfmt, guarded-column review and migration registration. YAML/TOML/JSON/ShellCheck/configuration-eval hooks with no matching files were skipped in that run. Gitleaks ran against the staged diff with no staged feature changes; it was not a source-wide secrets scan. A final all-feature scoped hook check is recorded below after the mutation proof.

The due-retention cleanup regression was mutation-proven in the task-owned VM: replacing the due-retention lookup with `None` left the worker `stopped` instead of `destroyed` (test exit 101). Restoring the original source made the same test pass (exit 0); the restored source hash matches the Mac. The retained patch and red/green logs are alongside this record. This proof disables cleanup wiring; it makes no real-provider claim.

The final explicit-file hooks passed merge markers, case conflicts, large files, TOML, JSON, rustfmt, guarded-column review and migration registration. YAML, ShellCheck and configuration-eval hooks were skipped because no matching files were selected. Staged-diff gitleaks ran, with the scan limitation above. No files were staged or committed.

Current review source: `/Users/cno/hearth` at base `fa365ce3b5466492fc126941009a760053ec69bc`, including the recorded dirty feature changes. The retention writer, consent/receipt gates, cleanup/recovery call path and migration upgrade exception were reviewed under Hearth's Rust review guidance. Previous source reviews cover the earlier pipeline. No new blocking source issue was found in this slice; the unexplained initial driver timeout and live qualification remain limits.

## Real-provider continuation — in progress

The initial capacity assessment missed the existing external `/Volumes/HearthVM` volume backed by the LaCie drive. A task-only VM was created there, but starting it coincided with root free space dropping below the 4 GiB floor amid heavy macOS swap use. Only this new empty VM was stopped; shared VMs stayed running. Pinned tooling was archived externally, verified (SHA256 `c003d0eeec1177a2b3d79851897fac79a17fba450e9454180641798b17c91de7`), then its redundant task-only fcnest copy was removed and free blocks trimmed. Source, history and shared build outputs were preserved.

The lab now uses the already-running external Hearth host, `/var/lib/hearth-abx01a16`: fresh OS/DB role `habx01a16`, UID 2000, private HOME, separate Docker socket/bridge, 8 GiB filesystem and 1 GiB aggregate service cap. Existing Hearth, PostgreSQL and Dex services were not restarted. Firewall/NAT changes are disabled. Official Node 22.23.4 matched SHA256 `6287aa46b6c375d816e63ae66d024fbbfd70404825aabdfdf898a970871d2f4b`. The genuine custom image built and passed AgentBox preparation; actual authenticated Hub version is 0.33.0. Per-container limits were observed as 256 MiB, 1 CPU, 128 PIDs, privileged=false. Provider-added capabilities/FUSE remain an isolation limit, not Firecracker qualification. Private setup evidence lives under `/Volumes/HearthVM/abx-01a16eaa/evidence` and the host lab's `verification/`.

Run 1 (`real-agentbox-a6182a90-069f-4d55-a244-d1bc418e56f7`, DB `hearth_t_f6ab2f0accb54bbe9fb105e2a9b18e98`) created two containers, then failed because `borrowCredentials:["none"]` is invalid in the actual provider. Explicit no-borrow is `[]`. The regression failed before the minimal adapter fix; 21 backend and 7 driver tests then passed. Both uncertain attempts and exact stopped containers remain preserved; no creation was replayed.

Run 2 (`real-agentbox-ec2eadac-f5a8-4011-bb87-0513bd1f5dd4`, DB `hearth_t_855a077c387140208bab370147a205b4`) completed both workers' successful bash turns/commits, then failed closed during canonical proposal upload on the 1-second authority watchdog. Leases still had about 29 seconds remaining and grants were valid. Lock/pool delays versus scheduling/IO pressure cannot be distinguished from retained evidence. Both exact containers were stopped with disks retained. No receipt, submission or publication is claimed. The lab CPU cap is now two cores; production watchdog bounds are unchanged.

Real inventory exposed synthetic job rows shadowing real containers. Four regressions failed before the raw-state/live-inventory fix (22/26 passed); genuine duplicates remained rejected. Further RED checks cover version-qualified absence and read-only in-flight authority observation. Real acceptance remains incomplete; current source changes and the next live run require verification.

## Real Docker publication — passed

Current source passed **73 affected Rust tests** (backend 28, driver 7, store 25, supervisor 9, home executor 4), then the explicit real test passed **1/1 in 69.64 s**. This is not a full-workspace test claim. The live Hub/CLI/Docker were genuine; only model replies were deterministic, and canonical SSH remained the World harness.

[Passed manifest](live-docker/passed-manifest.json), [PostgreSQL publication chain](live-docker/postgres-publications.json), [combined-candidate checks](live-docker/candidate-checks.log), exact bundles/receipts, image/binary hashes and secret-free PG samples are retained under `live-docker/`. Run `0174ad64-ebdb-4174-859c-71623968334a` in preserved DB `hearth_t_7b74a7311d2b4d7cb886d1d9a846cea5` integrated both tasks. Publications were `f673f332815aecffa35a8d6fdc330f9c6a04dc1d` then `86c3022d39ccd59bcb273e23d33be2dd258bfa54`; the second expected the first head. Both actual container IDs were observed running together, then absent by full ID. Both bundles still matched their recorded byte counts and SHA256 after deletion. The fleet remains active for explicit sealing; tasks/items/attempts are done/integrated.

The watchdog now reads committed authority in a read-only query without taking the run mutation lock. All existing identity/lease/access/quarantine predicates, locking admission, one-second bound and 200 ms cadence remain. Its regression failed with the delegating locking implementation, then passed. Wrong-build absence and synthetic-row regressions similarly went red before their guards. PG sampling during the successful run recorded 114 samples, at most 5 connections, 3 blocked connection samples and a maximum observed transaction age of 0.473 s. Sampling does not establish the historical timeout's sole cause.

A direct gitleaks directory scan over the newly copied live evidence passed (about 103 KiB, no leaks). Private Hub logs, bearer files, Docker environments and complete queue logs were not copied. The first two failed manifests remain failed; their stopped disks are retained. A separate recovery test is being prepared and cannot satisfy the publication gate by itself. No production deployment, production migration, cloud resource creation, commit or push is claimed.

## Final checkpoint for this continuation

The 65 recorded compiled feature files matched the fcnest source. Scoped hooks over those files and live evidence passed merge/case/large-file/TOML/JSON/rustfmt/column/migration checks; YAML, ShellCheck and eval-verdict hooks were skipped for no matching files. Staged-diff gitleaks passed with the previously stated limitation; the separate direct live-evidence scan found no leaks.

The cleanup-only recovery helper is prepared at `crates/hearth-control/tests/real_agentbox_recovery.rs` (288 lines). Its formatting/scoped hooks passed; **it has not been compiled or executed**. Before that check, the Mac fell to 1.1 GiB free amid about 15 GiB swap use. Only the task's Hub and Docker daemon were stopped; both are confirmed inactive. Free fcnest blocks were trimmed without removing shared artifacts. This did not restore the required 4 GiB reserve. All databases, manifests, bundle receipts, private tooling and four stopped diagnostic containers remain preserved. No further builds or live qualification were started under that condition.

A concrete canonical-image prerequisite remains: fixed artifact scripts require Python3, while the current `images/nixos/guest.nix` system package list contains Git/Bash/coreutils/util-linux. No image change or physical smoke was performed in this continuation. Resolve that prerequisite and run the canonical physical-machine gate before claiming full completion/release qualification. No speculative runtime features are being added.

## Image dependency preparation

Added `pkgs.python3` to the default NixOS guest package list because fleet receipt/quarantine scripts invoke Python. `nix-instantiate --parse images/nixos/guest.nix` and the scoped check-only hooks passed. The image was not built or booted. Hooks passed merge/case/large-file and staged-diff gitleaks; nonmatching hooks were skipped. The recovery helper remains uncompiled/unexecuted. See [completion audit](completion-audit.md) for the remaining gates.

## Recovery qualification and image build

Capacity recovered above the 4 GiB Mac reserve. The recovery helper compiled after a task-only dependency rebuild; see [papercut](papercuts.md) for the observed shared-target artifact mismatch. Both actual preserved failed runs passed separately: **1/1 in 2.72 s** and **1/1 in 17.59 s**. [First recovery](live-docker/first-recovery.json) and [second recovery](live-docker/second-recovery.json) prove exact stopped container identities remain present, original failed manifests are unchanged, and no model calls, tool calls, SSH certificates, publications, receipts, task closures or discard consents were added. These are recovery-only results. The private Hub and Docker daemon were stopped afterwards; diagnostic disks remain retained.

The Python-enabled NixOS rootfs and pinned kernel built successfully in **82.303 s**, using the task-owned fcnest checkout and existing cached dependencies. Nix reported sandbox fallback because prerequisite namespaces were unavailable; build success does not assert sandbox isolation. A focused check was added to the existing isolated smoke to execute Python and Git through the admitted alice/UID 2000 login. Physical execution is pending. Earlier preparation-only checkpoints above are historical.

## Real Firecracker smoke — failed before boot

Built image SHA256: `09d9efc3eff8851b869532afae0499b37b9105af26af42f2386fb695d0f5d0ea`; pinned kernel: `25f2fc706353ec64fe3f822e1846c92e1d9bbb9886d84e7aeeed1d21f1a11cd9`. External Mac artifacts and lab copies matched. The focused smoke script matched SHA256 `eeb8c6a7db0afd73c0c447bf1ae3c4a412cb87a7da09fa12571499f7c7e0c6d7`.

[Attempt1](live-docker/physical-smoke-attempt1.log) stopped on missing reserved helper IDs; its resources were cleaned. [Attempt2](live-docker/physical-smoke-attempt2.log) loaded the existing host settings before the smoke claimed fresh state and a pool; the filesystem appliance exited 1 in 3.464s (69.1MiB peak), before guest boot. Systemd 259 satisfies PrivatePIDs support; the available journal did not expose the helper's error cause. [Retained intent](live-docker/physical-retained-intent-summary.json) identifies the test root, exact device and workspace. Pool GUID 10656815093776961404 and import 30c540a374b586c6e903420ee3874620 remain retained under the existing fail-closed contract. No running QEMU/Firecracker remained, and existing Hearth/Dex/PostgreSQL stayed active; their original machine stayed stopped.

The host's existing reconciliation code requires a changed boot ID. A maintenance reboot was requested because it would interrupt these shared services. No reboot, unsafe fallback, source-guard change or uncertain resource deletion occurred. Physical guest Python/Git execution therefore remains **unverified**, despite image-build success. This does not invalidate the separately passed Docker publication or real stopped-worker recovery checks. Full acceptance stays open.

Continuation review includes dirty feature work at current HEAD `96634453121474995b39aaeba02ce9e2e0688229`; shared-session commits advanced HEAD from the original base without changing the 65 recorded Rust feature hashes or 5 console hashes. The new recovery helper and focused smoke/image change were reviewed; no further source changes were needed for the host blocker.

The final direct evidence scan initially flagged the generated filesystem operation nonce under the `token` key as a generic API key. The original intent remains unmodified on the host. Its repository copy is now an explicitly labeled projection omitting that nonce; scanner rules and hooks are unchanged. A maintenance reboot was subsequently approved and requested; reconnection is pending.

## Maintenance recovery and demonstrated sandbox fix

The user approved maintenance. The guest reboot changed boot ID but Lima forwarding did not recover; normal Lima stop/start restored access. Hearth/Dex/PostgreSQL were all active afterwards. The original test intent was archived unmodified on the host, then existing `filesystem reconcile` and exact `image recover` commands reconciled ownership and rolled back the first import. Production binaries/configuration stayed unchanged.

A current static task-only host/worker pair also failed appliance launch. Read-only checks confirmed binding, QEMU and appliance-file access. The cleared-environment standard libguestfs scratch diagnostic passed in 39.900 s; the same diagnostic with Hearth's protections and all retained disk/request/source access removed failed because QEMU could not inspect `/etc/qemu/qemu.conf`. Empty sandbox `/etc` inherited 0700 from `umask 077`. A single-directory mutation proved causation: [700 failed](live-docker/qemu-permission-red.log), [755 passed](live-docker/qemu-permission-green.log), [restored 700 failed](live-docker/qemu-permission-restored-red.log). No retained disk was bound.

The minimal host source fix sets empty mount-directory permissions explicitly to 0755, preserving the outer workspace 0700 and existing isolation settings. All 12 host library tests passed (0.14s); task-only static binaries rebuilt. [Smoke attempt4](live-docker/physical-smoke-attempt4.log) then imported Ubuntu successfully but stopped on the missing preprovisioned private jail base. That setup was corrected without another source change. Smoke attempt5 is running. The third failed root/pool remain retained until safe reconciliation; no uncertain cleanup was attempted.

Only the redundant task-built rootfs was removed from fcnest after verified external/lab copies existed; targeted Nix deletion freed 1.9 GiB, and trimming restored Mac reserve to 5.5 GiB. The image/source history and both verified external copies remain.

## Native API-bind failure and verified host fixes

The unchanged NixOS smoke imported the image and created nix1, then timed out on SSH. The next diagnostic used the installed strace on start-RPC stderr only; it did not trace stdin, stdout or private-file writes, and target stdio/isolation stayed unchanged. It was stopped when Mac free space fell to 3.7 GiB; its TERM result is **not a passing test**. [Native stderr projection](live-docker/native-firecracker-launch-error.json) identifies Firecracker's API-bind EACCES. Shared services remained active and no VMM/tracer remained.

The same caller umask blocked jailed traversal of empty API-socket ancestors. An [empty-chroot socket probe](live-docker/api-bind-permission-proof.json) under UID 2000001 failed with ancestor 0700, passed 0755, then failed with restored 0700. Outer fixture and API leaf stayed 0700. The source fix changes only empty ancestors inside the chroot, preserving the outer jail and leaf policy. This is a real observed startup failure, not a speculative guard.

The full `hearth-host` package test command passed under aarch64 Linux/musl, including nonzero library, worker and integration suites; main/doc targets contained zero tests. Static binaries rebuilt. Production binaries stayed unchanged. Current test-only host SHA256 is `f6833f04c2e594905d4c4bb044fc15e99f9d023b06fe64a582a78170c184b8ae`; worker is `f89764a97d6bb80f4e125c4e826aa8d13f39bdca50abf7e815cb19f60cd96306`.

After the other shared build finished, free space recovered to 5.7 GiB and the fix was tested without stopping fcnest. The normal NixOS smoke is now running with the same labeled NixOS checks, both source fixes, no tracing, and normal discarded serial output. Its outcome is pending.

## Current completion boundary

The normal refreshed-certificate NixOS smoke completed **11/12 passed, one failed, in 299.466 s**. [Exact result](live-docker/physical-nixos-refreshed.log): hostname, accepted certificate, refused other principal, NixOS identity, Python/Git as alice/UID 2000, registered store, full 4 GiB filesystem, clean stop, restart persistence, clone hostname and inherited data passed. The sole failure was `sshd-vsock.socket`. This was a real NixOS guest on Firecracker/ZFS nested inside the Ubuntu Lima host; it is not bare-metal NixOS-host or combined physical fleet-publication qualification.

[Unit diagnostics](live-docker/physical-nixos-unitdiag.log) show the generated unit at `/run/systemd/generator/sshd-vsock.socket` and the Nix override both contributing `vsock::22`; `Listen` appears twice and the unit reports `Result=resources`. The verified kernel's embedded config has built-in VSOCKETS and VIRTIO_VSOCKETS. The prepared image-source correction resets inherited listeners before adding Hearth's listener, preserving the vsock service and authentication. [systemd's socket contract](https://www.freedesktop.org/software/systemd/man/257/systemd.socket.html) documents empty-list reset semantics. Nix parse and scoped hooks passed; **this changed image has not been rebuilt or booted**.

The smoke now renews each short-lived certificate with its originally recorded principal, preserving the wrong-principal denial check. All later restart/clone checks passed after that change. Two new actual-vsock authentication probes are prepared in the smoke and **not run**; the failed-unit check is retained and now reports names. The earlier anonymous count and timing-related failures remain preserved.

The user-approved idle fcnest shutdown completed normally. Another active chat subsequently restarted it for builds; Mac free space again fell below 4 GiB. No running VM disk was copied or moved and no cross-chat message was sent. The [storage proposal](build-vm-storage-plan.md) names the actual 20 GiB disk, roughly 15 GiB Mac footprint, private external destination, verified cold-copy procedure and rollback. Coordination/migration approval is pending. No more builds or guest runs are started below the reserve.

## Final source/evidence checks at this checkpoint

The 65 recorded fleet Rust/config/migration files and 5 console files still match their tested hashes. Explicit-file hooks passed merge conflicts, case conflicts, large files, TOML, JSON, ShellCheck, staged-diff gitleaks, rustfmt, guarded-column review and migration registration. YAML and configuration-eval verdict hooks had no matching files and were skipped. Staged-diff gitleaks is not a source-wide scan.

The separate direct scan of live evidence initially flagged two public build-time X.509 kernel-certificate fingerprints in the standard appliance diagnostic. Its repo copy is now an explicitly labeled projection, with original host path, full source hash and omitted line numbers recorded; the complete original remains private on the host. No scanner rule changed. The subsequent direct scan passed over about 211 KiB with no leaks. The earlier operation-nonce projection is likewise labeled.

Current prepared Nix source parses successfully. Updated smoke source passes Bash syntax and ShellCheck. The listener-reset image and two new vsock authentication probes remain unexecuted. Mac free space most recently fell to 2.8 GiB while another chat's builder was active. No additional build/guest run or VM disk copy was launched under that condition. The proposed storage cutover remains unapproved.

## Safe cleanup and cold-backup preparation

A fresh check found only an idle login/session in fcnest, with Cargo/rustc/Nix/Node absent. The existing stop-when-idle approval was applied: free blocks were trimmed and normal shutdown completed. The unchanged source disk is now being read into a private external cold-backup candidate. Qualification requires matching source/copy hashes, unchanged source identity and a stopped VM; any restart invalidates the candidate. No cutover or source deletion is authorized by that preparation.

The already-reconciled first failed smoke pool was verified against GUID 10656815093776961404 with no VM volumes or incomplete helper. Its metadata was archived privately, then only that exact empty pool/root/backing were removed. [Cleanup receipt](live-docker/reconciled-smoke-cleanup.json) records archive hash and verified absence. The later incomplete-helper pool and all original failed-worker diagnostics remain retained. Shared services stayed active.

## Cold candidate refused; unit evaluation passed

The read-only-source copy reached 20 GiB, but fcnest restarted before verification. The operation refused qualification; [attempt receipt](cold-backup-attempt.json) is `not_qualified_no_cutover`. The private candidate remains unused. The source was not relocated/deleted and Lima configuration stayed unchanged. Do not retry or cut over without a reserved offline window; explicit cross-chat coordination/storage approval is pending.

The offline Nix unit evaluation initially hit a sandbox cache-lock denial; rerunning with normal cache access and import-from-derivation disabled passed. [Exact output](live-docker/nix-listener-evaluation.log) contains an empty `ListenStream=` reset followed by exactly one `ListenStream=vsock::22`. This verifies generated unit configuration, not a rebuilt/booted image.


## Approved storage migration in progress

The owner approved “Coordinate and migrate safely.” The named chat confirmed no build/helper remained and reserved fcnest. An actual process inventory was empty; normal shutdown completed. The earlier unqualified task staging copy was removed while preserving its rejection receipt. A fresh full cold copy completed, and full source/copy/working-clone hash verification is running. No source replacement is claimed until its verified receipt exists.

The current NixOS-only projection preserves the original allocation, ownership, cleanup and NixOS checks, adds no tracing, and includes both real-vsock authentication checks. Bash syntax and the repository's ShellCheck severity gate pass. Default ShellCheck also reports the pre-existing SC2015 informational diagnostic on the filesystem-size assertion; the repository gate is `--severity=error`, unchanged.

A fresh comparison found three current source hashes differ from the prior tested manifest (fleet worker, control main and thread calls); the five console hashes still match. These changes will be compared with the preserved VM source after boot before final acceptance. Earlier passing results remain tied to their recorded source hashes.


## Migration complete; generated-service correction — 2026-10-25

The approved storage migration is boot-verified. The stopped original, cold backup and independent working clone matched their full disk hashes before the stable-path cutover. The immutable cold backup remains retained. Configuration/VM identity and existing workspace, database and toolchain checks passed; current operation depends on the external HearthVM volume. [Migration receipt](build-vm-migration.json).

All 19 current affected tests passed across driver 7 and the unchanged serial tools 8/thread 4 rerun. The earlier parallel tools run retained one 10-second idle timeout; its sole cause is not established. The completion-route regression goes red when the route is removed and passes restored. [Exact checks and source hashes](post-drift-checks/summary.json).

The first listener-reset image passed offline build, fsck/resize and three transfer hashes but passed only 12/14 real guest checks. [Failed smoke](live-docker/physical-nixos-vsock-reset-failed.log) and [shortened diagnostic](live-docker/vsock-diagnostic.log) remain. The guest loaded the new profile with one listener and bound an unprivileged high vsock port, but the SSH socket still failed. Actual generated-template composition exposed a second error: duplicate ExecStart. [Red/green/restored-red proof](vsock-service-proof/README.md) supports the minimal command reset. The new source-built service composition passes verification, and the corrected full image is rebuilding. Full acceptance remains open until the complete real smoke passes.


## Final real guest acceptance — 2026-10-25

The ExecStart-reset image built offline, passed fsck/resize and matched SHA256 `e87dbf44a7948adab61d8b87b98eb330004344d45b3420f732ef3042bf147f25` in the build VM, external artifact and Firecracker-host copy. [Full smoke](live-docker/physical-nixos-complete.log) passed 14/14 in 480.975s, with exit 0 after owned cleanup. Both vsock authentication checks and the failed-unit check passed. [Exact projection](live-docker/physical-nixos-complete.sh) preserves all original ownership/allocation/cleanup guards and adds only failure diagnostics.

The builder was trimmed, stopped normally and released. Current console TypeScript/Vite build and 32 focused UI tests passed after shared wallet/profile commits. The final whole-file comparison correctly identified those shared-base changes; the full current Rust branch was not rebuilt. Feature Rust results remain tied to their recorded snapshot. The audit records all limits and retained failures. No production rollout occurred.
