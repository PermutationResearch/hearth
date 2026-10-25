# Integrated Linux qualification

Source: `/Users/cno/hearth` at `2d3d0768b540730564743a78ac02ee1e04333528`, including its concurrent dirty fleet/runtime working tree. The source snapshot contains 2,752 files; all source bytes and ordinary file modes were verified before and after execution in `/home/cno.guest/hearth-universal-candidate-01a17010`. Archive SHA256: `3a919d4f56cf2e0082c759c5eaac62f668d76744fb0b9976e8aad999b85d85ab`. The archive remains outside disposable worktrees with the full source manifest.

## Passed

- 59 selected integration tests across 10 suites: ui_profiles 6, commerce_policy 5, commerce_ledger 10, wallet_links 8, purchase_broker 17, purchase_gateway_e2e 1, console_wallet_provider 5, payment_integration_upgrade_probe 1, fleet_http 2, thread_fleet 4.
- Two selected Rust request-ID configuration unit tests passed; 47 other library tests were filtered, not claimed passed.
- The upgrade tests exercised a populated prefeature database through current routes and a payment-only database already at maximum version 57 through missing Fleet 52/53, preserving an existing authenticated login and accessing new profile/wallet routes.
- The cross-language E2E used the real Rust broker/PostgreSQL/SDK/payment-helper/wallet/MCP seams and all four protocol/mode combinations. Merchants, chains and wallet were fixtures; no live payment or vendor settlement was performed.

## Failed

All-target `cargo clippy -p hearth-control ... -- -D warnings` exited 101 with eight lints in concurrent fleet source: cleanup.rs:64 (collapsible_if); integration.rs:379/478/513 (nested format); worker.rs:298/519 (collapsible_if), 695 (question_mark); threads/fleet.rs:24 (collapsible_if). No files were edited and no lint was suppressed. The all-target check did not finish; absence of another emitted finding is not a pass.

## Execution and limits

Each command/exit/timing is in its JSON receipt and combined stdout/stderr log. Execution was serial, offline, release profile with only hearth-control opt-level 0; PostgreSQL serving role was `hearth_app`, Node 24.21.0, rustc/cargo 1.99.1. Disk guards were 4 GiB Mac and 1 GiB guest. Actual minimum across phases was approximately 15.10 GB Mac and 2.749 GB guest. No guard fired.

Post-run source checks passed; no owned process records, compiler processes or Node fixture processes remained. fcnest remains running and idle for the parent task. The stable external working-disk path and VM identity/configuration were unchanged. Build/test writes affected the existing working disk only; the read-only cold backup and separate live hearth VM were untouched. No shared-source sync wrapper, package installation, production source edit, commit, deployment or live wallet action was performed. See infrastructure papercuts for sandbox status and safe-extraction permission normalization.
