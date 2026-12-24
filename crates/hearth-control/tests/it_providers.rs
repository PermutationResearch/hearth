//! hearth-control integration tests: model providers, the gateway, native sessions and purchases.
//!
//! Each test file is a module of one of a few binaries, because every binary
//! links the whole control plane again. Run one test with
//! `cargo test -p hearth-control --test it_providers -- --exact <file>::<test>`.
//! A new file goes in one group; `groups_cover_every_file` checks.

mod common;

mod billing;
mod commerce_ledger;
mod commerce_policy;
mod evaluation_funding;
mod gateway_accounting;
mod gateway_grants;
mod gateway_meter;
mod gateway_proxy;
mod native_gateway;
mod native_gateway_receipts;
mod native_guest_acceptance;
mod native_permission_routes;
mod native_runtime;
mod native_transport;
mod pact_gateway;
mod provider_native_checkpoints;
mod provider_native_lifecycle;
mod provider_native_permissions;
mod provider_native_restore;
mod provider_native_turn_checkpoints;
mod provider_runtime;
mod provider_schedules;
mod provider_sessions;
mod provider_state;
mod provider_stops;
mod purchase_broker;
mod purchase_gateway_e2e;
mod router;
mod usage_accounting;
mod wallet_links;
