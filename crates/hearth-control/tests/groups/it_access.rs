//! hearth-control integration tests: sign-in, sessions, SSH certificates, tunnels and who may do what.
//!
//! The test files are grouped into a few binaries (Cargo.toml's `[[test]]`
//! entries), each file a module, so the library is linked once per group
//! rather than once per file, and each group still compiles within a 4 GB
//! test VM. A test's name is `<file>::<test>`:
//! `cargo test -p hearth-control --test it_access -- --exact <file>::<test>`.
//! A new test file goes in one group; `groups_cover_every_file` checks.

#[path = "../common/mod.rs"]
mod common;

#[path = "../authz_table.rs"]
mod authz_table;
#[path = "../email_lookup.rs"]
mod email_lookup;
#[path = "../groups.rs"]
mod groups;
#[path = "../http_auth.rs"]
mod http_auth;
#[path = "../membership_races.rs"]
mod membership_races;
#[path = "../oidc_issuer.rs"]
mod oidc_issuer;
#[path = "../oidc_verify.rs"]
mod oidc_verify;
#[path = "../p0_access.rs"]
mod p0_access;
#[path = "../p0_auth.rs"]
mod p0_auth;
#[path = "../p0_reconcile.rs"]
mod p0_reconcile;
#[path = "../p0_ssh_limits.rs"]
mod p0_ssh_limits;
#[path = "../p0_tunnel_revoke.rs"]
mod p0_tunnel_revoke;
#[path = "../people_accounts.rs"]
mod people_accounts;
#[path = "../runtime_role.rs"]
mod runtime_role;
#[path = "../session_revocation_atomicity.rs"]
mod session_revocation_atomicity;
#[path = "../ssh_certs.rs"]
mod ssh_certs;
#[path = "../ssh_duplex.rs"]
mod ssh_duplex;
#[path = "../terminal.rs"]
mod terminal;
#[path = "../tunnel.rs"]
mod tunnel;
#[path = "../ui_profiles.rs"]
mod ui_profiles;
#[path = "../warfare.rs"]
mod warfare;
#[path = "../web_auth.rs"]
mod web_auth;
