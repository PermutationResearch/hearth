# Heartbox removed-guard proofs

Guarded Heartbox production bytes (snapshots006/007) were tested through the public application/client and production driver seams with real PostgreSQL plus fake native lifecycle resources. Fixture state and database were explicitly memory-backed. This proves contract regression sensitivity; actual Firecracker, disk durability and egress remain separate pending acceptance.

The green baseline included native 15/15 and driver 8/8. The runner temporarily removed six checks from only three files in the isolated Linux source: expired-create admission, live disk comparison, ordinary deletion preservation, ordinary start admission, ordinary tunnel/wake admission, and the watch check between create and start. It changed no shared source or live installation.

- Removed checks: native 10/15 passed and exactly five named regressions failed; the cancellation-after-create journey also failed 0/1. The latter returned uncertain initialization instead of the cancellation outcome; no timeout assertion was relaxed.
- Restore: the exact three original source files were restored in `finally`; SHA-256 values are in [restore.json](restore.json).
- Green rerun: native 15/15 and cancellation-after-create 1/1 passed after restoration. [result.json](result.json) records completion. The unused admission-helper warning appeared only in the intentionally mutated build.

Exact patches and red/green logs are preserved beside this record. [runner.py](runner.py) is the exact executed runner, including task-specific source/cache/evidence paths; it requires deliberate path adaptation for another installation. The broader source review and limits are in [source-review.md](../source-review.md).

Snapshot008 subsequently flattens an equivalent native deletion error conditional for Clippy. Its focused lifecycle rerun is recorded separately in the parent verification record; the exact removed-guard proof above remains identified with its own restored source hashes.
