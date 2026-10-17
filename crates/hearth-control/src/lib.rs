//! Hearth control plane.
//!
//! The registry of teams, hosts and machines lives in Postgres. Every
//! operation goes through [`authz::authorize`] and leaves an audit row, and
//! machine operations are carried out by `hearth-host rpc` on the machine's
//! host ([`hostrpc`]). People sign in through the operator's OIDC provider
//! ([`auth`], [`oidc`]) and use the HTTP API ([`http`]); root on the host
//! uses the local admin CLI.

pub mod ahp_host;
pub mod audit;
pub mod auth;
pub mod authz;
pub mod config;
pub mod console;
pub mod db;
pub mod error;
pub mod hostrpc;
pub mod http;
pub mod ledger;
pub mod memory;
pub mod models;
pub mod notifications;
pub mod oidc;
pub mod papercuts;
pub mod principal;
pub mod registry;
pub mod renders;
pub mod schedule;
pub mod secret;
pub mod service;
pub mod sshca;
pub mod sshexec;
pub mod tasks;
pub mod threads;
pub mod tls;
pub mod tools;

pub use error::{Error, Result};
