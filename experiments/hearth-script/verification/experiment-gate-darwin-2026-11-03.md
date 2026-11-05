# Experiment gate on macOS, 2026-11-03

The isolated, dirty checkout was based on commit
`96164af90ef3d8604bc3520803d97caed405afa5`. The machine was Darwin ARM64;
`rustc 1.99.0 (b940084d7 2026-09-28)` and
`cargo 1.99.0 (5f94df478 2026-08-27)` were used. The run used the existing
machine-wide build queue, an isolated temporary Cargo target, and offline
Cargo mode:

```sh
env TMPDIR=/private/tmp \
  CARGO_HOME=/Users/cno/hyper-stigmergic-morphogenesisII/.codex-worktrees/hearth-script-cargo \
  CARGO_TARGET_DIR=/private/tmp/hearth-script-clippy-target \
  CARGO_INCREMENTAL=0 CARGO_PROFILE_DEV_DEBUG=0 \
  RUSTC_WRAPPER= RUSTC_WORKSPACE_WRAPPER= CARGO_NET_OFFLINE=true \
  /Users/cno/hyper-stigmergic-morphogenesisII/scripts/build-queue.sh run -- \
  bash experiments/hearth-script/gate.sh
```

The gate exited 0. The policy and push-hook suites ran 5 and 6 tests; format
and Clippy checks passed; the Rust suites ran 23 tests and passed. The binary,
Linux-only sandbox suite, and doc-test targets selected zero tests on this
host. This result does not qualify the Linux sandbox, real ZFS, Firecracker,
production performance, server-side branch protection, or a pushed commit.
The push-hook tests used disposable repositories and a simulated script gate.

The gate-related files had these SHA-256 digests at execution time:

```text
bbf2469103fd871e9ca30393bbfba680ac9eaa26b7872d995c24d6a33fb7be6e  experiments/hearth-script/gate.sh
004202d5ad1006373d6d4e5f4f73e1999023cd7f3c46b8dfda035b749af5ec0f  experiments/hearth-script/engineering_policy.py
27be1599be8135466d9693cc875aa25fde0c24bde86171a2f50adf3cefac4bf7  scripts/hearth_main_push_gate.py
8664f7be45e4beea1f8f68d68c723ce14969ff229117e9599c816f9e6cf3bb4e  experiments/hearth-script/tests/test_engineering_policy.py
3e6262f9a011e4931328d2e4a2154258c256e5eba3636ff94c9ceaac19b9fef5  experiments/hearth-script/tests/test_main_push_gate.py
```

These file hashes identify the gate implementation, not the entire dirty Rust
source tree or build artifacts; this is local working-tree evidence only.
