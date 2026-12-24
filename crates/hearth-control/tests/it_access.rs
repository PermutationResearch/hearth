//! hearth-control integration tests: sign-in, sessions, SSH certificates, tunnels and who may do what.
//!
//! Each test file is a module of one of a few binaries, because every binary
//! links the whole control plane again. Run one test with
//! `cargo test -p hearth-control --test it_access -- --exact <file>::<test>`.
//! A new file goes in one group; `groups_cover_every_file` checks.

mod common;

mod approval_path;
mod authz_table;
mod decisions_need_browser;
mod email_lookup;
mod groups;
mod http_auth;
mod membership_races;
mod oidc_issuer;
mod oidc_verify;
mod p0_access;
mod p0_auth;
mod p0_reconcile;
mod p0_ssh_limits;
mod p0_tunnel_revoke;
mod people_accounts;
mod runtime_role;
mod session_revocation_atomicity;
mod ssh_certs;
mod ssh_duplex;
mod terminal;
mod tunnel;
mod ui_profiles;
mod warfare;
mod web_auth;
