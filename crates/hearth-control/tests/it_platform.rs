//! hearth-control integration tests: hosts, machines, egress, migrations, placement and billing.
//!
//! Each test file is a module of one of a few binaries, because every binary
//! links the whole control plane again. Run one test with
//! `cargo test -p hearth-control --test it_platform -- --exact <file>::<test>`.
//! A new file goes in one group; `groups_cover_every_file` checks.

mod common;

mod app_ingest;
mod audit_atomicity;
mod ci;
mod console_api;
mod console_telemetry;
mod console_wallet_provider;
mod create_reconciliation;
mod durable;
mod egress_allow;
mod egress_api;
mod egress_ingest;
mod github_issue_trigger;
mod groups_cover_every_file;
mod guest_route;
mod host_overview;
mod hosting;
mod image_templates;
mod integrity;
mod job_reconciliation;
mod migrations;
mod multi_instance;
mod name_contract;
mod operations_probes;
mod otel_export;
mod papercut_atomicity;
mod placement;
mod properties;
mod schedule;
mod service;
mod service_pool_boundaries;
mod test_sshd_fixture;
