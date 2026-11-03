//! The per-machine egress path for Hearth guests.
//!
//! A machine reaches the internet through one proxy listener bound to its own
//! host-side address, and resolves names through a forwarder on the same
//! address. The proxy allows host names from an operator allowlist,
//! resolves and pins the address it checked, tunnels TLS untouched, and writes
//! one line per request for the control plane to ingest. Nothing is forwarded:
//! the host keeps `net.ipv4.ip_forward` at `0`, so a guest can reach exactly
//! the ports this proxy and its resolver listen on.
//!
//! The binary (`hearth-egress`) is what the root-owned systemd unit runs. The
//! library exists so the decisions — allowlist matching, address pinning,
//! limits — are testable without root, a guest, or a TAP device.
//!
//! See `docs/plans/guest-egress.md` for the design and the acceptance list.

pub mod allowlist;
pub mod config;
pub mod dns;
pub mod guard;
pub mod ledger;
pub mod limits;
pub mod proxy;
pub mod slots;

/// How long any single connect, header read or write may take.
pub const IO_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(10);

/// The largest request header block the proxy will read.
pub const MAX_HEAD: usize = 8 * 1024;
