//! hearth-control integration tests: fleet runs, Heartbox, worktrees and upstream sync.
//!
//! Each test file is a module of one of a few binaries, because every binary
//! links the whole control plane again. Run one test with
//! `cargo test -p hearth-control --test it_fleet -- --exact <file>::<test>`.
//! A new file goes in one group; `groups_cover_every_file` checks.

mod common;
#[path = "fixtures/real_heartbox_evidence.rs"]
mod real_heartbox_evidence;

mod fleet_diagnostics;
mod fleet_driver;
mod fleet_failures;
mod fleet_http;
mod fleet_integration;
mod fleet_retention;
mod fleet_store;
mod fleet_supervisor;
mod fleet_tools;
mod fleet_transport;
mod fleet_wakeup;
mod fleet_worker;
mod heartbox_client;
mod heartbox_migration;
mod heartbox_native;
mod heartbox_review;
mod heartbox_runtime;
mod heartbox_sessions_migration;
mod heartbox_state;
mod heartbox_store;
mod home_fleet_executor;
mod real_heartbox_fleet;
mod real_workbench;
mod thread_fleet;
mod worktree_landing;
