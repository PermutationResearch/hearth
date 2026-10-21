//! Per-host machine manager for Hearth.
//!
//! A machine is a Firecracker microVM whose root disk is a ZFS zvol. The disk,
//! name and address belong to the machine record, not to the VM process, so they
//! survive stop, start, resize and clone. Every side effect (zfs, ip,
//! filesystem appliances, ssh, spawning firecracker) goes through [`sys::Sys`], which keeps the
//! lifecycle rules in [`host::Host`] testable without root, KVM or ZFS.

pub mod artifact;
pub mod cert;
pub mod error;
pub mod filesystem;
pub mod firecracker;
pub mod host;
pub mod jail;
pub mod model;
pub mod names;
pub mod net;
pub mod rpc;
pub mod store;
pub mod sys;

pub use error::{Error, Result};
pub mod vsock;

/// The build this binary was compiled from: `HEARTH_BUILD` at compile time
/// (`scripts/lima-dev.sh` sets the git commit; other builds should set it
/// too), or `unknown`. Reported in `usage`, so the control plane can show
/// a host running a different build.
pub const BUILD: &str = match option_env!("HEARTH_BUILD") {
    Some(build) => build,
    None => "unknown",
};
