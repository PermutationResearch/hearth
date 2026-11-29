//! hearth-control integration tests: Fleet runs and workers, and Heartbox.
//!
//! The test files are grouped into a few binaries (Cargo.toml's `[[test]]`
//! entries), each file a module, so the library is linked once per group
//! rather than once per file, and each group still compiles within a 4 GB
//! test VM. A test's name is `<file>::<test>`:
//! `cargo test -p hearth-control --test it_fleet -- --exact <file>::<test>`.
//! A new test file goes in one group; `groups_cover_every_file` checks.

#[path = "../common/mod.rs"]
mod common;

#[path = "../fleet_diagnostics.rs"]
mod fleet_diagnostics;
#[path = "../fleet_driver.rs"]
mod fleet_driver;
#[path = "../fleet_failures.rs"]
mod fleet_failures;
#[path = "../fleet_http.rs"]
mod fleet_http;
#[path = "../fleet_integration.rs"]
mod fleet_integration;
#[path = "../fleet_retention.rs"]
mod fleet_retention;
#[path = "../fleet_store.rs"]
mod fleet_store;
#[path = "../fleet_supervisor.rs"]
mod fleet_supervisor;
#[path = "../fleet_tools.rs"]
mod fleet_tools;
#[path = "../fleet_transport.rs"]
mod fleet_transport;
#[path = "../fleet_wakeup.rs"]
mod fleet_wakeup;
#[path = "../fleet_worker.rs"]
mod fleet_worker;
#[path = "../heartbox_client.rs"]
mod heartbox_client;
#[path = "../heartbox_migration.rs"]
mod heartbox_migration;
#[path = "../heartbox_native.rs"]
mod heartbox_native;
#[path = "../heartbox_review.rs"]
mod heartbox_review;
#[path = "../heartbox_runtime.rs"]
mod heartbox_runtime;
#[path = "../heartbox_sessions_migration.rs"]
mod heartbox_sessions_migration;
#[path = "../heartbox_state.rs"]
mod heartbox_state;
#[path = "../heartbox_store.rs"]
mod heartbox_store;
#[path = "../home_fleet_executor.rs"]
mod home_fleet_executor;
#[path = "../real_heartbox_fleet.rs"]
mod real_heartbox_fleet;
#[path = "../real_workbench.rs"]
mod real_workbench;
#[path = "../thread_fleet.rs"]
mod thread_fleet;
