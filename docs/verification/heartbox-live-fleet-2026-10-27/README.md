# Live native Heartbox fleet qualification — 2026-10-27

**Passed.** One live built-in coordinator independently decomposed the supplied utility task, created and enqueued two disjoint machine tasks, reviewed their combined source, ran complete acceptance and sealed the fleet. Both real-model workers executed in distinct native Firecracker guests, overlapped physically and in model-call intervals, published verified proposals sequentially, joined and were destroyed. The independent publication/receipt/Host-absence gate passed. See [terminal proof](final/terminal.json).

The tested runtime is commit `6846c370a26105892a268c4b7a77d2f7e8768e2e`; the qualification driver is commit `02f4d2fdaa6e085248485f3c212a05aa8b70482f`. The driver-only allowance change required no Rust rebuild. Exact runtime binary/source hashes and check counts are in [corrected-build.json](corrected-build.json) and [run configuration](final/run-configuration.json). Unrelated shared-tree README/RA-JIT work was excluded from the source archive and preserved.

| Record | Identity |
| --- | --- |
| Coordinator | `bb9a2544-0d48-40ca-ac08-4749e6a2d7fa` |
| Fleet | `f39e1f9c-0709-4430-84e0-5e9e67751e83` |
| Canonical machine | `7f2c11c7-19fa-467f-9d14-d304fd8102eb` |
| Seed | `a7e617b130ea3ed513527ebc6f783c3a060acaf4` |
| First verified publication | `02c66148e430cc4a6a3f41ea271d36abaed12728` |
| Final verified publication | `05325adfb0212a3a941fe7c74088c4c8b03114c1` |

## Actual live composition

The immutable README/acceptance seed requests `slug.py` and `sizes.py`. The driver supplies the outcome and limits; it creates no machine task or Fleet row itself and injects no model response. The coordinator's [actual tool journal](final/coordinator-tool-calls.json) shows two `task_add` calls, one bounded `fleet_create`, two scoped enqueues, one final `fleet_status`, source inspection, complete acceptance and `fleet_complete`. It did not implement source on the canonical machine.

There was **one recorded operator completion update** after both items integrated. This qualifies that explicit continuation path, not autonomous coordinator wakeup. The coordinator did not poll in a status loop.

[Native overlap](final/native-overlap.json) records distinct VMM PIDs and datasets over a common running interval. [Independent review](final/independent-review.json) also records five overlapping successful worker-model call pairs. The route was the owner's explicitly approved ChatGPT bridge, reached only from private Control over an SSH loopback forward. Worker guests received no provider/database credentials.

The model ledger contains **46 successful calls: 33 turn calls and 13 mandatory memory-compression calls**. `background_compaction=false` does not disable mandatory compression. Accounted parent usage was **299,288 tokens** against a finite initial **350,000-token threshold**. The threshold does not strictly reserve simultaneous in-flight calls. Configured zero prices do not establish monetary cost; see [usage](final/usage-observation.json) and [model calls](final/model-calls.json).

## Independent verification and review

- Whole committed workspace build and static Host build: passed.
- Full owning Host suite: **173 passed**, zero failed/ignored/filtered, across 22 result targets.
- Focused fleet suite: **45 passed**, zero failed/ignored/filtered, across 5 targets. The original approval/idle checks ran with unchanged deadlines and default concurrency.
- Console build and 366 copied asset hashes passed before the Host-only change; console source is unchanged through the tested runtime commit.
- Supplied complete acceptance: passed. Independent [edge checks](final/independent-edge-check.py): **140 passed** (7 Unicode/length cases, 120 exact arithmetic roundtrips, 5 explicit precision cases, 8 malformed/nonintegral cases), seed 1729. The checkout stayed clean.
- Independent code review accepted the published implementation for the supplied specification: standard-library normalization, exact coefficient/denominator arithmetic, only the two scoped files changed. This is an agent review, not human sign-off. [Published diff](final/published.diff), [review output](final/independent-edge-acceptance.txt).
- [Publication chain](final/publication-chain.json) proves seed→first→second expected-head chaining and passing verification. [Receipts](final/verified-receipts.json) were independently rehashed against canonical-stored bundles after worker deletion. Both [exact Host presence probes](final/native-absence.json) returned false.

The separate old ten-second approval/idle timeout did not reproduce in the current focused run. The live SSH failure below has its own demonstrated cause; no common cause is claimed. Full workspace test suites, clippy, frontend test/a11y suites, public OIDC login, deployment and cloud-provider qualification were not run as part of this gate. This is a nested aarch64 native qualification with a fresh seeded private session and a bounded utility workload.

## Failures retained, with corrections

1. [First live run](first-live-run-failure.json): the real coordinator decomposed the task, but a worker's SSH banner timed out while another guest provisioned. `Host::connect` called `show`, acquiring the global mutation lock held through filesystem/boot work. Commit 6846c37 makes admission read-only while retaining regular typed records, exact machine name, a unique live recorded VMM PID and unchanged jail/vsock scope. Legacy migration and crash recovery stay on the locked lifecycle path. The [held-lock regression failed without the fix](connect-host-lock-red.log), then all 14 vsock and 32 adjacent authority/jail/recovery tests passed. The full 173-test Host suite also passed on the exact committed source. The failed database, stopped uncertain disks and journals were preserved.
2. [Second live run](second-live-run-budget-stop.json): physical overlap, two verified serial publications and worker destruction succeeded. The initial 200,000-token qualification allowance was insufficient for the final receipt-heavy coordinator review, and the harness cancelled the fleet after the budget guard stopped it. The cancelled terminal history was preserved. The final run used a separate empty database and 350,000-token allowance; worker count, attempts, timeout, immutable acceptance and completion assertions did not change.
3. Harness preflights also exposed an omitted explicit canonical disk size (the 16 GiB placement default exceeded the private 7 GiB pool), and an HTTP send failure immediately after service restart. The request now names its configured 2 GiB disk and startup waits for authenticated readiness before launch. Diagnostics remain retained.

## Isolation, space and cleanup

Recovery and evaluation chats coordinated the VM window. About **5.8 GiB** of this run's cold public image inputs were fully hash-verified onto external storage, with archive symlinks preserving their original paths. VM roots, recovery history, diagnostics and evaluation grants were preserved. An older lab copy failed a filesystem checksum inspection; it was not repaired or reused. A fresh task-owned pool, namespace, identities, cgroups, ports and root-owned runtime inside fcnest used verified public appliance/image inputs and unchanged isolation guards.

The final [private export manifest](final/export-manifest.json) records hashes of the protected Mac evidence archive and database dump. Source journals, all three databases, proposal bundles and published source were exported to protected Mac storage. Canonical and earlier diagnostic disks are retained in the exported fixture pool at `/var/lib/hearth-fleet-01a16eaa-20261027/pool.raw`; they were not deleted or copied out of fcnest. Preserve that backing file before retiring the shared VM.

[Cleanup verification](final/fixture-cleanup.json) proves copied model/database/session credential files absent, private ports closed, all private guests stopped, Control/SSH/anchor services stopped, the pool exported and the namespace removed. Both exact SSH forwards were cancelled without killing the shared master; private PostgreSQL was stopped. Production Hearth and evaluation configuration were unchanged. Both chats received an explicit drain/export confirmation; further heavy/shared-serving work is held for recovery's quiet maintenance window.

Applicable staged hooks passed. YAML/TOML/shell/Rust/migration/eval hooks with no matching staged files were skipped as reported in the hook logs. An initial Rust hook invocation lacked rustfmt on PATH; the unchanged hooks passed after the installed formatter was restored to PATH. [Hook output](staged-hooks-connect-fix.log).

## Reproducing the driver

`qualify.py` requires a fresh private migrated realm, exact pinned production Control/CLI binaries, a clean imported native image, an admitted test identity/session, pinned Host enrollment and a mode-0600 manifest. `Configuration` documents the fields. It does not provision infrastructure or edit serving configuration.

Run `allocate MANIFEST`, then `seed MANIFEST`; install the emitted native Fleet fragment into only the private Control and restart it with authenticated readiness checks. Run `qualify MANIFEST`. `observe MANIFEST` resumes observation of an existing coordinator; do not replay allocation or qualification intents. `export MANIFEST` preserves ledgers/journals. `settle MANIFEST` requests cancellation and requires independent resource inspection afterward. Preserve failed histories; never rewrite a cancelled Fleet to manufacture completion.
