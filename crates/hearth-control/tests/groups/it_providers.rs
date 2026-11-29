//! hearth-control integration tests: model providers, native runtimes, the gateway, payments and billing.
//!
//! The test files are grouped into a few binaries (Cargo.toml's `[[test]]`
//! entries), each file a module, so the library is linked once per group
//! rather than once per file, and each group still compiles within a 4 GB
//! test VM. A test's name is `<file>::<test>`:
//! `cargo test -p hearth-control --test it_providers -- --exact <file>::<test>`.
//! A new test file goes in one group; `groups_cover_every_file` checks.

#[path = "../common/mod.rs"]
mod common;

#[path = "../billing.rs"]
mod billing;
#[path = "../commerce_ledger.rs"]
mod commerce_ledger;
#[path = "../commerce_policy.rs"]
mod commerce_policy;
#[path = "../evaluation_funding.rs"]
mod evaluation_funding;
#[path = "../gateway_accounting.rs"]
mod gateway_accounting;
#[path = "../gateway_grants.rs"]
mod gateway_grants;
#[path = "../gateway_meter.rs"]
mod gateway_meter;
#[path = "../gateway_proxy.rs"]
mod gateway_proxy;
#[path = "../native_gateway.rs"]
mod native_gateway;
#[path = "../native_gateway_receipts.rs"]
mod native_gateway_receipts;
#[path = "../native_guest_acceptance.rs"]
mod native_guest_acceptance;
#[path = "../native_permission_routes.rs"]
mod native_permission_routes;
#[path = "../native_runtime.rs"]
mod native_runtime;
#[path = "../native_transport.rs"]
mod native_transport;
#[path = "../pact_gateway.rs"]
mod pact_gateway;
#[path = "../provider_native_checkpoints.rs"]
mod provider_native_checkpoints;
#[path = "../provider_native_lifecycle.rs"]
mod provider_native_lifecycle;
#[path = "../provider_native_permissions.rs"]
mod provider_native_permissions;
#[path = "../provider_native_restore.rs"]
mod provider_native_restore;
#[path = "../provider_native_turn_checkpoints.rs"]
mod provider_native_turn_checkpoints;
#[path = "../provider_runtime.rs"]
mod provider_runtime;
#[path = "../provider_schedules.rs"]
mod provider_schedules;
#[path = "../provider_sessions.rs"]
mod provider_sessions;
#[path = "../provider_state.rs"]
mod provider_state;
#[path = "../provider_stops.rs"]
mod provider_stops;
#[path = "../purchase_broker.rs"]
mod purchase_broker;
#[path = "../purchase_gateway_e2e.rs"]
mod purchase_gateway_e2e;
#[path = "../usage_accounting.rs"]
mod usage_accounting;
#[path = "../wallet_links.rs"]
mod wallet_links;
