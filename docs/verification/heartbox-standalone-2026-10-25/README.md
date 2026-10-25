# Standalone Heartbox phase 1

The isolated candidate implements person-owned sandbox sessions over the CLI,
authenticated HTTP and stdio MCP. It supports committed repository creation,
exec/cancel/status, bounded binary file read/write, diff, collection, retained
output/artifact retrieval and exact destruction. No coordinator or fleet row is
required. [Operator instructions](../../operations/heartbox-tools.md) and
[Codex, Claude Code and Cursor configuration](../../operations/heartbox-tools-clients.md)
describe the same API.

## Source and delivery boundary

Checkout: `/Users/cno/hearth-wt/heartbox-standalone`, branch
`codex/heartbox-standalone`. The shared checkout and its index were preserved.
The prerequisite checkpoint `d5d6a58c53364cbcf7de3222e792559da61e2a7f`
captures the existing uncommitted native Heartbox/Pact/OptChat inputs against
shared HEAD `1d26f432842cbc3e8e03c8a200b3f3193e28d9a3`.
[Input provenance](input-source-snapshot.json) distinguishes that snapshot from
the standalone feature. The implementation and checks include working-tree
changes above that checkpoint; the final source manifest records their hashes.

This delivery does not deploy Control/Host/CLI, migrate a serving database,
install assistant configuration, change network policy, or publish repository
changes. Network grants, port forwarding, warming, snapshots and selected-file
apply/publish remain later phases.

## Verification

The final targeted suites executed **63 distinct software tests: 63 passed,
0 failed** (51 Control cases and 12 CLI/MCP cases). Software fixtures use a
private durable PostgreSQL cluster, real router/authentication and the existing
native adapter with FakeSys.
Actual shipped Python/Git scripts run against temporary repositories. The
process journeys launch the built CLI and MCP server against the real router;
guest execution at that boundary is explicitly scripted. These are not
Firecracker tests or proof of a real assistant installation.

The source review covered the runtime, HTTP, scripts, admission store,
authorization/native lifecycle integration, client bundle/artifact handling,
MCP protocol and application composition/shutdown. Concrete findings were
corrected: protected `.git` aliases, repository shadowing of Python imports,
retaining observed failed-collection output, configured-deadline idempotency,
and joining all owned tasks before returning an error. The first successful
rerun did not establish the original hang's cause. A later reproduction despite
watch-state snapshotting exposed execution starvation: an authority check awaited
a row lock while suspending the execution future that needed to release it.
Supervision now polls execution alongside the asynchronous monitor; a controlled
transaction regression checks the resulting progress.

| Check | Result / evidence |
| --- | --- |
| Four Control targets: native adapter, runtime/front doors/scripts, store, migrations | **51 passed**, no ignored/filtered cases. [Complete log](evidence/heartbox-final-tests.log). |
| CLI/MCP public tests | **12 passed**. [Log](evidence/heartbox-cli-tests-localrepo.log), [receipt](evidence/heartbox-cli-verification-manifest.json). |
| Actual CLI and MCP processes through real HTTP/auth/PostgreSQL | **2 passed**, also included in the final 51. [Process receipt](evidence/heartbox-frontdoors-verification.json). |
| Restricted NOLOGIN `hearth_app` store + migration checks | **14 passed**, overlapping the final store/schema cases. [Log](evidence/store/restricted-role-final.log). |
| CLI Clippy, binary + Heartbox test, `-D warnings` | **Passed**. [Log](evidence/heartbox-cli-clippy-localrepo.log). |
| Control Clippy, library/binary + three new test targets | Inventory completed, **8 warnings in existing fleet/threads code**. The new standalone shutdown warning was fixed. [Final log](evidence/heartbox-control-clippy-final.log). Strict Control Clippy was not run and is not called passed. |
| Native Firecracker/ZFS journey and real Codex/Claude Code/Cursor connection | **Not run**; readiness and qualification boundary below. |
| Full workspace/all-features suite and `cargo doc` | **Not run**; verification was scoped to affected targets under the storage reserve. |

Commands ran offline with one compiler job in the private target
`/private/tmp/hearth-heartbox-target`, direct stable rustc and inherited rustc
wrappers disabled. The complete test command was:

```bash
cargo test -p hearth-control --test heartbox_runtime --test heartbox_native \
  --test heartbox_store --test heartbox_sessions_migration --offline --locked -j 1 \
  -- --include-ignored --test-threads=1 --nocapture
```

`HEARTH_TEST_CLI_BIN` selected the matching built CLI for the two process cases;
`HEARTH_TEST_DATABASE_URL` selected only the private Unix-socket PostgreSQL cluster.
The CLI command was `cargo test -p hearth-cli --test heartbox --offline -j 1`.
Exact Clippy commands appear in the logs. Test runtimes were 14.24 s native
adapter, 16.88 s runtime/front doors/scripts, 0.84 s migrations and 5.75 s store;
these are software test timings, not native VM startup measurements.

The private PostgreSQL cluster was cleanly stopped and its data retained:
[stop receipt](evidence/private-pg-stop.log). The test lab was also returned to
Stopped. No serving database or resource was used for these suites.

## Regression proofs

Deliberate source mutations occurred only in this isolated candidate. Receipts
record original/mutated/restored SHA-256 values and selected-case outcomes.
Restoration was byte-for-byte; these expected failures are not suite passes.

| Removed behavior | Observed result |
| --- | --- |
| Historical owner check / immutable SQL owner guard | Each selected test failed; restored store/migration suite passed. See [store receipt](evidence/store/README.md). |
| Cached operation deadline recovery | Same Read ID returned HTTP 409 instead of 202; one selected test failed. [Receipt](evidence/proof-deadline.json). |
| Protected `.git` aliases / isolated Python imports | Five guest cases ran; exactly these two cases failed, three passed. [Receipt](evidence/proof-python-guards.json). |
| Failed-collection output preservation | Observed exit 37 became null; the selected test failed. [Receipt](evidence/proof-collection.json). |
| Continuous execution polling during supervision | Released execution failed to complete within 10 seconds while the old checker waited on its transaction lock. The owned process then hit its explicit 100-second limit and was joined. [Receipt](evidence/proof-supervision.json). |
| CLI argv separator guard | Guest `--help` was consumed by the client; one selected public test failed, then passed after exact restoration. [Source receipt](evidence/heartbox-cli-help-guard-source.json). |

The join-all error-handling change is supported by source review, **not a
removed-fix proof**. Three bounded attempts passed with the old loop because of
their observed task ordering. The unproved regression and its fixture machinery
were removed. [Attempt receipt](evidence/proof-join.json) and logs remain; they
must not be counted as coverage for that correction. Proof scripts under
`evidence/` are historical records; the removed join test is not a current target.

## Native qualification remains pending

The user authorized reuse of stopped Lima lab `heartbox01a1722f`, preserving
its existing disks. Only that lab was booted and inspected, then cleanly
returned to Stopped. No live Hearth service, live host socket or shared staging
path was used.

The lab has nested KVM and ZFS devices, but no native Hearth host executable,
storage pool, prepared image, resource inventory or host enrollment. The older
native qualification receipt names `fcnest` and cannot establish that these
prerequisites exist in this lab. No image or worker was created. Fresh native
provisioning was not performed: the Mac reached the explicit 1 GiB build
reserve during software verification, and a prepared guest image alone is
approximately 2 GiB. Existing disks and historical diagnostics were preserved.
[Lab readiness](evidence/native-lab-readiness.md) records the actual observations.

Phase 1's native CLI/HTTP/MCP acceptance gate is therefore **not passed**.
The next runnable qualification step is to provision the documented native
host/image prerequisites on an isolated host with adequate storage, enable
`[heartbox]` in an isolated Control configuration and run the three journeys in
the operator/client runbooks. Record actual command exits, ownership denial,
collection and exact absence after deletion before calling native rollout
qualified. The existing fleet's earlier qualification is separate evidence.

## Failed and interrupted attempts

The baseline macOS check failed because rustix does not expose
`OpenptFlags::CLOEXEC` there; the narrow PTY portability correction was checked
afterward. Initial CLI mock tests encountered `WouldBlock`; accepted sockets
now explicitly use blocking mode. A build emitted a `rust-objcopy` missing
libLLVM strip warning while completing successfully. The first runtime suite
stalled after eight passing cases and was interrupted and joined. A second
run passed 13 active cases before reproducing the supervision hang; it too was
interrupted and joined. A later compile hit the 1 GiB disk reserve and executed
no new tests. Only superseded files from this task's private target were
reclaimed, with a receipt. Expected
removed-fix failures are retained as regression evidence, not counted as passes.

The first CLI mock failure's original output survives in the conversation tool
output, not a separate raw failure file; the subsequent green log must not be
mistaken for that failure. [CLI provenance](evidence/heartbox-cli-verification-manifest.json)
and [papercuts](evidence/heartbox-cli-papercuts.md) state this explicitly.

[Source hashes](source-manifest.json) identify the delivered feature and runbooks.
Control built successfully and its help smoke exited 0 without starting a server.
After the formatting-only hook correction, a final build passed in 39.87 s;
the current executable's `--help` also exited 0. [Final build](evidence/heartbox-control-build-post-format.log),
[help output](evidence/heartbox-control-post-format-help.log) and
[post-format source/binary manifest](evidence/heartbox-post-format-manifest.json)
record the delivered binaries. The 51 behavior tests were not repeated for a
formatting-only change. The [earlier receipt](evidence/validation-receipt.json)
is retained with its original hashes and build log.

Runnable local binaries are `/private/tmp/hearth-heartbox-target/debug/hearth`
and `/private/tmp/hearth-heartbox-target/debug/hearth-control`; no binary was installed.

## Local commit checks

`bash scripts/check-before-commit.sh` passed on the staged feature and evidence.
[Complete hook output](evidence/commit-hooks.log):

| Hook | Result |
| --- | --- |
| Merge conflict check | Passed |
| Case conflict check | Passed |
| Added large files | Passed |
| YAML | Skipped — no applicable files |
| TOML | Passed |
| JSON | Passed |
| Shellcheck | Skipped — no applicable files; raw evidence scripts are excluded by existing policy |
| Gitleaks staged diff | Passed |
| Rustfmt, individual staged Rust files | Passed |
| Guarded-table column/trigger check | Passed |
| Unique/registered migration numbers | Passed |
| Evaluation verdict | Skipped — no applicable files |

The initial hook run failed on the new audit helper's formatting and on a
non-secret file digest in the CLI source-hash report. The helper was formatted;
the byte-identical report was named as a manifest to use the existing
purpose-specific digest rule. No hook was bypassed, weakened or suppressed.
[Initial failure summary](evidence/initial-hook-failures.json) records the causes.

The source/runbook whitespace check passed, excluding byte-preserved raw
verification evidence. The parent workspace's scoped red-squigglies check passed;
its shared-tree doctor reported zero fatal conditions and zero warnings.
Pre-push checks and CI were not run because no push is part of this delivery.
