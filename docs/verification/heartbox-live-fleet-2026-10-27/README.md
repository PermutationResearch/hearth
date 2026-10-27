# Live native Heartbox fleet qualification — 2026-10-27

The combined committed source `df404dd41a4f7647cd2e719add837489911dc3b9` builds as a whole workspace. All 45 focused fleet tests passed at their existing deadlines and default test concurrency. The console build passed and all 366 destination asset hashes matched. See [preflight.json](preflight.json) and the retained build/test logs. The first static-build command selected a nonexistent package; the corrected `hearth-host` package build passed. The failed command is retained rather than reported as a pass.

The live coordinator and two-worker publication gate is **pending**. No deterministic model result counts as a live reasoning pass. Private run artifacts and credentials remain outside this checkout.

## Driver

[qualify.py](qualify.py) runs against a fresh private Control realm and exact pinned production binaries. Root supplies an isolated Host, an imported credential-free native image, a migrated empty database, an admitted synthetic test session, a pinned SSH host enrollment and a mode-0600 manifest. `Configuration` documents its fields. The driver cannot provision infrastructure or edit serving configuration.

Run `allocate MANIFEST`, then `seed MANIFEST`. Install the emitted `fleet-fragment.toml` into only the private Control configuration and restart that private service. Run `qualify MANIFEST`; `observe MANIFEST` resumes observation without recreating the coordinator. `export MANIFEST` preserves the ledgers and journals; `settle MANIFEST` requests cancellation and requires independent resource inspection afterward.

The live coordinator receives an outcome-level specification for two Python utilities. It must read the immutable README/acceptance files, create exactly two machine tasks, choose disjoint scopes and enqueue them itself. The driver approves only one tightly bounded fleet and those two scopes, with two workers, one attempt each and a 900-second attempt timeout. It injects no model replies or decomposition. One operator completion update is allowed after both items integrate; this does not qualify autonomous wakeup.

Completion requires two distinct native VMMs/disks observed over a common running interval, successful live model calls by the coordinator and both worker threads, a sequential two-commit publication chain, independent complete acceptance, unchanged input files, a clean canonical checkout and retained verified bundles/receipts after worker destruction. Physical Host absence is checked separately from catalog deletion. The published diff and coordinator journal still require human-readable review.

The parent token threshold is 200000, model context 64000, output 4096 per call and request timeout 180 seconds. The threshold does not strictly reserve simultaneous in-flight calls. Report actual accounted usage; zero configured token prices do not establish monetary cost.

## Isolation and preservation

Recovery and evaluation chats were consulted. About 5.8 GiB of this run's cold public image inputs were copied to external storage, fully hash-verified and replaced by archive symlinks at their original paths. VM roots, recovery history, diagnostics and evaluation grants were preserved. The older copied lab failed a filesystem checksum inspection and was not repaired or reused. A fresh task-owned pool, network namespace, helper identity, cgroup slice, ports and root-owned runtime were prepared inside the idle fcnest VM. Production Hearth configuration is unchanged.

The normal native image import passed with the qualified serving appliance's verified public kernel/initrd/root and the prepared NixOS worker image. No filesystem or jail protection was weakened. A single disposable native guest then passed personalization and jailed Firecracker start, followed by normal stop/deletion and an independent `resource_presence=false` reply. Its logs are retained. This is hardware preflight evidence, not the composed live-model gate. Credential transfer into the private Control fixture remains pending explicit user approval following automatic review.
