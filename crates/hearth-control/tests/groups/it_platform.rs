//! hearth-control integration tests: the registry, placement, migrations, console API and operations.
//!
//! The test files are grouped into a few binaries (Cargo.toml's `[[test]]`
//! entries), each file a module, so the library is linked once per group
//! rather than once per file, and each group still compiles within a 4 GB
//! test VM. A test's name is `<file>::<test>`:
//! `cargo test -p hearth-control --test it_platform -- --exact <file>::<test>`.
//! A new test file goes in one group; `groups_cover_every_file` checks.

#[path = "../common/mod.rs"]
mod common;

#[path = "../audit_atomicity.rs"]
mod audit_atomicity;
#[path = "../console_api.rs"]
mod console_api;
#[path = "../console_telemetry.rs"]
mod console_telemetry;
#[path = "../console_wallet_provider.rs"]
mod console_wallet_provider;
#[path = "../durable.rs"]
mod durable;
#[path = "../guest_route.rs"]
mod guest_route;
#[path = "../host_overview.rs"]
mod host_overview;
#[path = "../image_templates.rs"]
mod image_templates;
#[path = "../integrity.rs"]
mod integrity;
#[path = "../migrations.rs"]
mod migrations;
#[path = "../multi_instance.rs"]
mod multi_instance;
#[path = "../name_contract.rs"]
mod name_contract;
#[path = "../operations_probes.rs"]
mod operations_probes;
#[path = "../otel_export.rs"]
mod otel_export;
#[path = "../otel_traces.rs"]
mod otel_traces;
#[path = "../papercut_atomicity.rs"]
mod papercut_atomicity;
#[path = "../placement.rs"]
mod placement;
#[path = "../properties.rs"]
mod properties;
#[path = "../schedule.rs"]
mod schedule;
#[path = "../service.rs"]
mod service;
#[path = "../service_pool_boundaries.rs"]
mod service_pool_boundaries;
#[path = "../test_sshd_fixture.rs"]
mod test_sshd_fixture;
#[path = "../groups_cover_every_file.rs"]
mod groups_cover_every_file;
