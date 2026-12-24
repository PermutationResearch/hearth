//! Hearth control plane.
//!
//! The registry of teams, hosts and machines lives in Postgres. Every
//! operation goes through [`authz::authorize`] and leaves an audit row, and
//! machine operations are carried out by `hearth-host rpc` on the machine's
//! host ([`hostrpc`]). People sign in through the operator's OIDC provider
//! ([`auth`], [`oidc`]) and use the HTTP API ([`http`]); root on the host
//! uses the local admin CLI.

// Queries go through `db::GenericClient`, which prepares each statement once
// per connection; `clippy.toml` lists the methods that prepare it again on
// every call. Tests and the binary may still use them (Cargo.toml).
#![deny(clippy::disallowed_methods)]

/// The build this binary was compiled from: `HEARTH_BUILD` at compile time
/// (`scripts/lima-dev.sh` sets the git commit; other builds should set it
/// too), or `unknown`. A host whose build differs is shown on the
/// console's Machines page.
pub const BUILD: &str = match option_env!("HEARTH_BUILD") {
    Some(build) => build,
    None => "unknown",
};

pub mod ahp_host;
pub mod approval_rules;
pub mod audit;
pub mod auth;
pub mod authz;
pub mod billing;
pub mod chatgpt_plan;
pub mod chatgpt_plan_auth;
pub mod chatgpt_plan_store;
pub mod ci;
pub mod commerce;
pub mod config;
pub mod console;
pub mod db;
pub mod desktop_view;
pub mod durable;
pub mod error;
pub mod eval;
pub mod evaluation_funding;
pub mod fleet;
pub mod gateway_accounting;
pub mod gateway_grants;
pub mod gateway_meter;
pub mod gateway_proxy;
pub mod github_comment_event;
pub mod github_issue_event;
pub mod github_issue_trigger;
pub mod heartbox;
pub mod hosting;
pub mod hostrpc;
pub mod http;
pub mod improvement;
pub mod instances;
pub mod integrity;
pub mod ledger;
pub mod mcp;
pub mod memory;
pub mod models;
pub mod native_gateway;
pub mod native_transport;
pub mod notes;
pub mod notifications;
pub mod oidc;
pub mod otel;
pub mod owned_snp;
pub mod pact;
pub mod papercuts;
pub mod people;
pub mod placement;
pub mod preview_proxy;
pub mod previews;
pub mod principal;
pub mod read_only;
pub mod redaction;
pub mod registry;
pub mod renders;
pub mod research;
pub mod review;
pub mod schedule;
pub mod secret;
pub mod sentinel;
pub mod service;
pub mod skills;
pub mod specs;
pub mod sshca;
pub mod sshexec;
pub mod tasks;
pub mod terminal;
pub mod thread_triage;
pub mod threads;
pub mod tls;
pub mod tools;
pub mod ui_profiles;
pub mod upstream;
pub mod wallets;
pub mod warfare;

pub use error::{Error, Result};

/// Sends small writes at once. By default a connection holds one back until
/// the peer acknowledges the last, and Linux may take 40 ms to do so: a stall
/// a person sees in a terminal, and a tunnelled protocol pays per exchange.
/// The setting is an optimisation, so failing to set it is not an error.
pub fn without_delay(stream: &tokio::net::TcpStream) {
    let _ = stream.set_nodelay(true);
}
