//! Hearth control plane.
//!
//! The registry of teams, hosts and machines lives in Postgres. Every
//! operation goes through [`authz::authorize`] and leaves an audit row, and
//! machine operations are carried out by `hearth-host rpc` on the machine's
//! host ([`hostrpc`]). The HTTP API and sign-in arrive in a later step; until
//! then the only entry point outside tests is the local admin CLI.

pub mod audit;
pub mod authz;
pub mod config;
pub mod db;
pub mod error;
pub mod hostrpc;
pub mod principal;
pub mod registry;
pub mod service;

pub use error::{Error, Result};
