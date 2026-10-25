# Completion audit — 2026-10-25

Acceptance reopened by the owner on 2026-10-25. The earlier complete label covered source implementation and separate fixture/provider/guest gates too broadly. It is superseded by the required closure plan: commit the fleet boundary, build/test the combined tree, isolate the idle timeout, and run live-model coordination with real workers publishing to a real Firecracker canonical machine. Historical results below remain valid only within their stated scopes.

[Closure plan](../../plans/agentbox-fleet-closure.md).


The six implementation packages and selected first deliverable are complete. Two real disposable AgentBox Docker workers ran concurrently; Hearth retained their artifacts and verified/published their results sequentially. The separate real NixOS/Firecracker machine gate passed all 14 checks with successful owned-resource cleanup.

| Requirement | Evidence | Result |
|---|---|---|
| Plan and operator procedure | Accepted plan and operations runbook | Saved |
| Real provider and person-bound execution | AgentBox 0.33/Docker 29.9.2; overlapping alice/UID 2000 workers | Passed selected Docker profile |
| Durable artifacts before deletion | Bundle/manifest hashes and receipts; exact full-ID absence observations | Passed |
| Serialized combined verification/publication | Two actual publications; second accepted parent is first accepted head | Passed |
| Scheduling, authority, scopes, dependencies, cancellation and publication recovery | Recorded store/driver/supervisor/Git tests and mutation proofs | Passed tested seams |
| Failed real-worker recovery and diagnostic retention | Two cleanup-only recovery checks; explicit owner disposal workflow | Passed stated scope |
| Current affected Rust checks | Driver 7; unchanged serial tools 8/thread 4 rerun; recorded source hashes | 19 distinct tests passed |
| Completion-tool routing | Removing route fails at ledger assertion; restoring passes | Red/green proved |
| Current console | TypeScript source check and Vite build; 3 focused test files | 32 tests passed; build passed |
| Host private-umask startup fixes | Actual failures, red/green/restored-red probes, full host package tests | Passed recorded source |
| Generated vsock unit corrections | Listener reset; actual service composition red/green/restored-red; new built composition validates | Passed |
| Corrected NixOS image | Offline build, fsck/resize, three identical transfer hashes | Passed |
| Real nested Firecracker/ZFS guest | TCP/vsock certificate acceptance and wrong-principal refusal; UID 2000 Python/Git; no failed units; persistence/clone/data/cleanup | 14/14 passed in 480.975s; exit 0 |
| Shared build-VM migration | Three full disk hashes; unchanged config/identity; boot/database/toolchain checks | Complete; cold backup retained |
| Builder handoff | No builds remained; own redundant image cache reclaimed; trim/normal stop; authorized release message | Complete |

## Exact verification boundary

The Docker run uses production supervision, worker execution, SSH/Git and integration with a deterministic model SSE fixture. Its canonical SSH endpoint is the World harness. The Firecracker gate is a separate real aarch64 NixOS guest on Firecracker 1.17/ZFS inside Ubuntu Lima. These results do not establish combined physical fleet publication, bare-metal NixOS hosts, live-model reasoning or cloud-provider qualification.

Rust checks are tied to the recorded isolated source snapshot plus the latest worker/dispatch/regression files. During the work, another chat committed wallet/payment/chat-profile changes through 2d3d076. A final whole-file hash check flagged four shared Rust integration files and ThreadView; their fleet insertions were reviewed and preserved. The full current shared Rust branch was not rebuilt after those commits. Current console build/tests were refreshed successfully. See source-manifest.json and shared-fleet-insertions.patch.

A first affected parallel run passed driver 7 but hit an existing 10-second idle wait in one tools test; Cargo stopped before the thread suite. The same assertions/timeouts passed in the serial tools 8/thread 4 rerun. The timeout's sole cause is not proved. The first listener-reset image passed build/hashes but failed 2/14 real checks; its diagnostic and duplicate-ExecStart proof remain retained. No failed attempt was relabeled successful.

Production deployment, provider enablement, cloud spending, full-workspace Rust/clippy, browser accessibility and live-model checks were not performed. The current UI build emitted a nonfatal chunk-size warning; jsdom emitted a canvas diagnostic while all 32 focused tests passed.

## Local hooks

| Hook | Result |
|---|---|
| Merge conflicts | Passed |
| Case conflicts | Passed |
| Added large files | Passed |
| YAML | Skipped: no matching files |
| TOML | Passed |
| JSON | Passed |
| ShellCheck | Passed |
| Gitleaks staged diff | Passed; staged diff only |
| Rustfmt check | Passed |
| Guarded-column review | Passed |
| Migration numbering/registration | Passed |
| Configuration-eval verdict | Skipped: no matching files |

The direct verification-evidence secrets scan also passed. Scoped final document checks are recorded at handoff; no commit or push was performed.

The earlier reconciled empty pool was archived/removed. The later incomplete-helper pool and four stopped failed-worker disks remain intentionally retained under their existing safety/consent contracts. Shared Hearth/Dex/PostgreSQL services were active after the final run. This task did not replace production binaries/configuration. Current test resources cleaned up successfully.
