//! Address pinning: the one place a request is allowed to point at.
//!
//! The allowlist decides *which name*; this decides *which address*. A name
//! resolves once, every returned address is checked against the private and
//! link-local ranges, and the connection goes to an address from that same
//! answer. A second resolution between the check and the connect is the
//! classic rebinding bypass, so there isn't one.

use std::fmt;
use std::future::Future;
use std::io;
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::pin::Pin;

use crate::allowlist::Allowlist;

/// A boxed resolve future, so a resolver can be a plain value without a
/// dependency on an async-trait crate.
pub type ResolveFuture<'a> = Pin<Box<dyn Future<Output = io::Result<Vec<IpAddr>>> + Send + 'a>>;

/// Turns a host name into addresses. The system resolver in production, a map
/// in tests.
pub trait Resolve: Send + Sync {
    /// Resolves `host` for `port`. The port only feeds `getaddrinfo`; the
    /// returned addresses are what the guard checks.
    fn resolve(&self, host: &str, port: u16) -> ResolveFuture<'_>;
}

/// The host's own resolver, through `getaddrinfo`.
#[derive(Debug, Clone, Copy, Default)]
pub struct SystemResolver;

impl Resolve for SystemResolver {
    fn resolve(&self, host: &str, port: u16) -> ResolveFuture<'_> {
        let host = host.to_owned();
        Box::pin(async move {
            let addrs = tokio::net::lookup_host((host.as_str(), port))
                .await?
                .map(|addr| addr.ip())
                .collect::<Vec<_>>();
            Ok(addrs)
        })
    }
}

/// Why a request was refused before connecting. The name is what the log
/// records and what the refusal body shows.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Denied {
    /// The method/port pair is not 80 or 443.
    Port,
    /// The host is not on the allowlist.
    Allowlist,
    /// The name resolved to, or the literal was, a private or special address.
    PrivateRange,
    /// Nothing resolved.
    Unresolvable,
    /// The per-minute byte budget is spent.
    Bytes,
    /// Too many connections are in flight to read this one's request.
    Busy,
    /// Every tunnel slot of this machine is in use.
    Tunnels,
    /// The name left the allowlist while its tunnel was open.
    Revoked,
    /// The request head could not be read or parsed.
    Malformed,
}

impl Denied {
    /// The stable word written to the log.
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Denied::Port => "port",
            Denied::Allowlist => "allowlist",
            Denied::PrivateRange => "private_range",
            Denied::Unresolvable => "unresolvable",
            Denied::Bytes => "bytes",
            Denied::Busy => "busy",
            Denied::Tunnels => "tunnels",
            Denied::Revoked => "revoked",
            Denied::Malformed => "malformed",
        }
    }

    /// The sentence a client sees. It names the host and the config file, and
    /// says nothing about the host's own addresses.
    #[must_use]
    pub fn explanation(self, host: &str) -> String {
        match self {
            Denied::Port => format!(
                "hearth-egress: {host} is not reachable; only port 443 (CONNECT) and \
                 port 80 (http) are proxied"
            ),
            Denied::Allowlist => format!(
                "hearth-egress: {host} is not on the allowlist. Ask the operator to add \
                 it to /etc/hearth/egress.toml"
            ),
            Denied::PrivateRange => format!(
                "hearth-egress: {host} resolves to an address the proxy will not \
                 connect to"
            ),
            Denied::Unresolvable => {
                format!("hearth-egress: {host} does not resolve from this host")
            }
            Denied::Bytes => {
                "hearth-egress: this machine's egress budget for the minute is spent".to_owned()
            }
            Denied::Busy => {
                "hearth-egress: too many connections in flight for this machine; retry".to_owned()
            }
            Denied::Tunnels => {
                "hearth-egress: this machine has every tunnel it may open; retry when one ends"
                    .to_owned()
            }
            Denied::Revoked => format!("hearth-egress: {host} is no longer on the allowlist"),
            Denied::Malformed => "hearth-egress: the request head could not be read".to_owned(),
        }
    }
}

impl Denied {
    /// The status the proxy answers with.
    #[must_use]
    pub fn status(self) -> u16 {
        match self {
            Denied::Bytes | Denied::Busy | Denied::Tunnels => 503,
            Denied::Malformed => 400,
            Denied::Port
            | Denied::Allowlist
            | Denied::PrivateRange
            | Denied::Unresolvable
            | Denied::Revoked => 403,
        }
    }
}

impl fmt::Display for Denied {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Whether an address is one a guest may reach: a global unicast address and
/// nothing else.
#[must_use]
pub fn is_public(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(addr) => is_public_v4(addr),
        IpAddr::V6(addr) => {
            if let Some(mapped) = addr.to_ipv4_mapped() {
                return is_public_v4(mapped);
            }
            // Unique-local (fc00::/7), link-local (fe80::/10) and multicast
            // (ff00::/8) are not reachable egress, and `::` and `::1` are the
            // unspecified and loopback addresses.
            const ULA_MASK: u128 = 0xfe00 << 112;
            const LINK_LOCAL_MASK: u128 = 0xffc0 << 112;
            const MULTICAST_MASK: u128 = 0xff00 << 112;
            let bits = u128::from(addr);
            !(bits == 0
                || bits == 1
                || (bits & ULA_MASK) == 0xfc00 << 112
                || (bits & LINK_LOCAL_MASK) == 0xfe80 << 112
                || (bits & MULTICAST_MASK) == 0xff00 << 112
                // 64:ff9b::/96: NAT64, which embeds an IPv4 address.
                || (bits >> 96) == 0x0064_ff9b
                // 2002::/16: 6to4, which embeds an IPv4 address.
                || (bits >> 112) == 0x2002
                // ::a.b.c.d: the deprecated IPv4-compatible form.
                || (bits >> 32) == 0)
        }
    }
}

fn is_public_v4(addr: Ipv4Addr) -> bool {
    let [a, b, c, ..] = addr.octets();
    !(addr.is_loopback()
        || addr.is_private()
        || addr.is_link_local()
        || addr.is_unspecified()
        || addr.is_multicast()
        || addr.is_broadcast()
        || a == 0
        // 100.64/10: carrier NAT.
        || (a == 100 && (64..=127).contains(&b))
        // 198.18/15: benchmarking, also the usual fake-IP range.
        || (a == 198 && (18..=19).contains(&b))
        // 192.0.0/24 IETF assignments (NAT64 discovery included) and
        // 192.88.99/24 6to4 relay.
        || (a == 192 && b == 0 && c == 0)
        || (a == 192 && b == 88 && c == 99)
        // 240/4 reserved, 255.255.255.255 handled by is_broadcast.
        || (240..=255).contains(&a))
}

/// The decision for one request: the address to connect to, or why not.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Target {
    /// Connect here.
    Address(SocketAddr),
    /// Refuse, and log this word.
    Refused(Denied),
}

/// Applies the allowlist to names and the range checks to addresses.
#[derive(Debug)]
pub struct Guard<R> {
    resolver: R,
}

impl<R: Resolve> Guard<R> {
    /// Wraps a resolver.
    pub fn new(resolver: R) -> Self {
        Self { resolver }
    }

    /// Decides where a request for `host:port` may connect.
    ///
    /// An IP literal is refused unless the allowlist names it exactly; a name
    /// is refused unless the allowlist permits it, and every address it
    /// resolves to must be public.
    pub async fn target(&self, host: &str, port: u16, allow: &Allowlist) -> Target {
        let literal: IpAddr = match host.parse() {
            Ok(addr) => addr,
            Err(_) => {
                // A name: the allowlist decides first, so an unlisted name
                // never reaches the resolver.
                let Some(name) = allow.admit(host) else {
                    return Target::Refused(Denied::Allowlist);
                };
                let Ok(addrs) = self.resolver.resolve(&name, port).await else {
                    return Target::Refused(Denied::Unresolvable);
                };
                if addrs.is_empty() {
                    return Target::Refused(Denied::Unresolvable);
                }
                if addrs.iter().any(|addr| !is_public(*addr)) {
                    return Target::Refused(Denied::PrivateRange);
                }
                // Pin an address from the answer that was checked.
                return Target::Address(SocketAddr::new(addrs[0], port));
            }
        };

        if !allow.permits(host) {
            return Target::Refused(Denied::Allowlist);
        }
        if !is_public(literal) {
            return Target::Refused(Denied::PrivateRange);
        }
        Target::Address(SocketAddr::new(literal, port))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Fixed(Vec<IpAddr>);

    impl Resolve for Fixed {
        fn resolve(&self, _host: &str, _port: u16) -> ResolveFuture<'_> {
            let addrs = self.0.clone();
            Box::pin(async move { Ok(addrs) })
        }
    }

    struct Failing;

    impl Resolve for Failing {
        fn resolve(&self, _host: &str, _port: u16) -> ResolveFuture<'_> {
            Box::pin(async { Err(io::Error::other("no such host")) })
        }
    }

    /// Answers for one exact spelling and no other.
    struct Spelled(&'static str);

    impl Resolve for Spelled {
        fn resolve(&self, host: &str, _port: u16) -> ResolveFuture<'_> {
            let known = host == self.0;
            Box::pin(async move {
                if known {
                    Ok(vec!["93.184.216.34".parse().expect("v4")])
                } else {
                    Err(io::Error::other("no such host"))
                }
            })
        }
    }

    fn allow(entries: &[&str]) -> Allowlist {
        Allowlist::parse(entries).expect("allowlist")
    }

    #[tokio::test]
    async fn the_name_resolved_is_the_spelling_the_allowlist_checked() {
        let guard = Guard::new(Spelled("example.test"));
        assert_eq!(
            guard
                .target("EXAMPLE.test.", 443, &allow(&["example.test"]))
                .await,
            Target::Address(SocketAddr::new("93.184.216.34".parse().expect("v4"), 443))
        );
    }

    #[tokio::test]
    async fn a_public_name_is_pinned_to_the_checked_address() {
        let guard = Guard::new(Fixed(vec![
            "93.184.216.34".parse().expect("v4"),
            "2606:2800:220:1::1".parse().expect("v6"),
        ]));
        let target = guard
            .target("example.test", 443, &allow(&["example.test"]))
            .await;
        assert_eq!(
            target,
            Target::Address(SocketAddr::new("93.184.216.34".parse().expect("v4"), 443))
        );
    }

    #[tokio::test]
    async fn any_private_address_in_the_answer_refuses_the_name() {
        let guard = Guard::new(Fixed(vec![
            "93.184.216.34".parse().expect("v4"),
            "169.254.169.254".parse().expect("v4"),
        ]));
        assert_eq!(
            guard
                .target("example.test", 443, &allow(&["example.test"]))
                .await,
            Target::Refused(Denied::PrivateRange)
        );
    }

    #[tokio::test]
    async fn an_unlisted_name_never_reaches_the_resolver() {
        let guard = Guard::new(Failing);
        assert_eq!(
            guard
                .target("example.test", 443, &allow(&["other.test"]))
                .await,
            Target::Refused(Denied::Allowlist)
        );
    }

    #[tokio::test]
    async fn a_failed_lookup_is_not_a_refusal_of_the_name() {
        let guard = Guard::new(Failing);
        assert_eq!(
            guard
                .target("example.test", 443, &allow(&["example.test"]))
                .await,
            Target::Refused(Denied::Unresolvable)
        );
    }

    #[tokio::test]
    async fn an_unlisted_ip_literal_is_refused() {
        let guard = Guard::new(Fixed(vec![]));
        assert_eq!(
            guard
                .target("93.184.216.34", 443, &allow(&["example.test"]))
                .await,
            Target::Refused(Denied::Allowlist)
        );
    }

    #[tokio::test]
    async fn a_listed_ip_literal_is_used_as_given() {
        let guard = Guard::new(Fixed(vec![]));
        assert_eq!(
            guard
                .target("93.184.216.34", 443, &allow(&["93.184.216.34"]))
                .await,
            Target::Address(SocketAddr::new("93.184.216.34".parse().expect("v4"), 443))
        );
    }

    #[tokio::test]
    async fn a_listed_private_literal_is_still_refused() {
        let guard = Guard::new(Fixed(vec![]));
        assert_eq!(
            guard.target("127.0.0.1", 443, &allow(&["127.0.0.1"])).await,
            Target::Refused(Denied::PrivateRange)
        );
    }

    #[test]
    fn the_special_ranges_are_refused() {
        for text in [
            "127.0.0.1",
            "10.0.0.1",
            "172.16.0.1",
            "172.30.0.1",
            "192.168.1.1",
            "169.254.169.254",
            "0.0.0.0",
            "100.64.0.1",
            "198.18.0.1",
            "192.0.0.170",
            "192.88.99.1",
            "240.0.0.1",
            "255.255.255.255",
            "224.0.0.1",
            "::1",
            "::",
            "fe80::1",
            "fc00::1",
            "ff02::1",
            "::ffff:10.0.0.1",
            "64:ff9b::a00:1",
            "2002:a00:1::1",
            "::10.0.0.1",
        ] {
            let ip: IpAddr = text.parse().expect("literal");
            assert!(!is_public(ip), "{text} should not be public");
        }
    }

    #[test]
    fn ordinary_public_addresses_are_allowed() {
        for text in [
            "93.184.216.34",
            "1.1.1.1",
            "8.8.8.8",
            "2606:4700:4700::1111",
            "::ffff:93.184.216.34",
        ] {
            let ip: IpAddr = text.parse().expect("literal");
            assert!(is_public(ip), "{text} should be public");
        }
    }
}
