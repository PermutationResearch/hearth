# Script experiment gate, 2026-11-03

In the isolated dirty checkout based on
`96164af90ef3d8604bc3520803d97caed405afa5`, the focused
`experiments/hearth-script/gate.sh` exited zero on macOS ARM64 using the
repository build queue and offline Cargo cache. The engineering policy, its
Python unit suites, `cargo fmt --check`, scoped Clippy with warnings denied,
and the experiment's Rust tests passed. The Linux-only sandbox test binary
selected zero tests on macOS; this run does not qualify Linux isolation.
Doc tests also selected zero tests.

This is a local focused gate, not proof that the gate is installed or
enforced by the remote `main` branch, nor proof of production readiness.
