//! The operator's `/etc/hearth/egress.toml`.
//!
//! The file is the on-switch: a host without it runs no listener and installs
//! no rule, exactly as before this feature existed. Every field is validated
//! once at start, so a typo disables the proxy instead of quietly widening it.

use std::fmt;
use std::net::{IpAddr, SocketAddr};
use std::path::PathBuf;

use serde::Deserialize;

use crate::allowlist::Allowlist;

/// The document, with its single `[egress]` table.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Config {
    /// The one table; `deny_unknown_fields` makes a misspelt table a failure.
    pub egress: Egress,
}

/// What the host enables, and the limits it enforces.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Egress {
    /// Where the daily log files live. Must be an absolute path.
    pub state_dir: PathBuf,
    /// The port the proxy listens on, on each running machine's host-side
    /// address. Which machines are running comes from `hearth-host`, over
    /// [`Egress::events`], not from this file.
    #[serde(default = "default_proxy_port")]
    pub proxy_port: u16,
    /// The unix socket `hearth-host` writes slot events to.
    #[serde(default = "default_events")]
    pub events: PathBuf,
    /// Host names the proxy may reach. Empty refuses everything.
    #[serde(default)]
    pub allow: Vec<String>,
    /// Concurrent tunnels per listener.
    #[serde(default = "default_max_tunnels")]
    pub max_tunnels: usize,
    /// Bytes per listener per minute, counted over established tunnels.
    /// A minute already spent refuses new tunnels; open ones are not cut.
    #[serde(default = "default_bytes_per_minute")]
    pub bytes_per_minute: u64,
    /// DNS queries per machine per minute, over UDP and TCP together.
    #[serde(default = "default_dns_per_minute")]
    pub dns_per_minute: u64,
    /// Where queries are forwarded. Absent: the first `nameserver` in the
    /// host's `/etc/resolv.conf`, port 53, read once at start.
    #[serde(default)]
    pub resolver: Option<SocketAddr>,
}

fn default_proxy_port() -> u16 {
    3128
}

fn default_events() -> PathBuf {
    PathBuf::from("/run/hearth/egress.sock")
}

fn default_max_tunnels() -> usize {
    64
}

fn default_bytes_per_minute() -> u64 {
    200 * 1024 * 1024
}

fn default_dns_per_minute() -> u64 {
    1000
}

/// The port every machine's resolver listens on, on its host-side address.
pub const DNS_PORT: u16 = 53;

/// Why a configuration was refused. Every variant names the entry a person
/// has to edit.
#[derive(Debug)]
pub enum Error {
    /// The file could not be read or parsed.
    Parse(toml::de::Error),
    /// A validated field was wrong.
    Invalid { field: &'static str, why: String },
    /// An allowlist entry could not be used.
    Allow(crate::allowlist::Error),
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Error::Parse(err) => write!(f, "egress config: {err}"),
            Error::Invalid { field, why } => write!(f, "egress config: {field} {why}"),
            Error::Allow(err) => write!(f, "egress config: {err}"),
        }
    }
}

impl std::error::Error for Error {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Error::Parse(err) => Some(err),
            Error::Allow(err) => Some(err),
            Error::Invalid { .. } => None,
        }
    }
}

impl Config {
    /// Reads and validates the file at `path`.
    ///
    /// # Errors
    /// Returns [`Error`] when the file is absent, unreadable, malformed, or
    /// fails any of the checks in [`Egress::validate`].
    pub fn load(path: impl AsRef<std::path::Path>) -> Result<Self, Error> {
        let text = std::fs::read_to_string(path).map_err(|err| Error::Invalid {
            field: "file",
            why: format!("cannot be read: {err}"),
        })?;
        let config: Config = toml::from_str(&text).map_err(Error::Parse)?;
        config.egress.validate()?;
        Ok(config)
    }

    /// Parses a document that is already in memory. Tests and `--check` use
    /// this; the binary uses [`Config::load`].
    ///
    /// # Errors
    /// Same as [`Config::load`], minus the read.
    pub fn parse(text: &str) -> Result<Self, Error> {
        let config: Config = toml::from_str(text).map_err(Error::Parse)?;
        config.egress.validate()?;
        Ok(config)
    }
}

impl Egress {
    /// Checks the fields the type system cannot: absolute paths, a proxy port
    /// that is neither 0 nor DNS's, positive limits, a usable resolver.
    ///
    /// # Errors
    /// Returns [`Error::Invalid`] naming the first field that fails.
    pub fn validate(&self) -> Result<(), Error> {
        if !self.state_dir.is_absolute() {
            return Err(Error::Invalid {
                field: "state_dir",
                why: format!("must be absolute, got {}", self.state_dir.display()),
            });
        }
        if !self.events.is_absolute() {
            return Err(Error::Invalid {
                field: "events",
                why: format!("must be absolute, got {}", self.events.display()),
            });
        }
        if self.proxy_port == 0 || self.proxy_port == DNS_PORT {
            return Err(Error::Invalid {
                field: "proxy_port",
                why: format!("must be a port other than 0 and {DNS_PORT}"),
            });
        }
        if self.max_tunnels == 0 {
            return Err(Error::Invalid {
                field: "max_tunnels",
                why: "must be at least 1".into(),
            });
        }
        if self.dns_per_minute == 0 {
            return Err(Error::Invalid {
                field: "dns_per_minute",
                why: "must be at least 1".into(),
            });
        }
        if let Some(resolver) = self.resolver
            && (resolver.ip().is_unspecified() || slot_of_ip(resolver.ip()).is_some())
        {
            return Err(Error::Invalid {
                field: "resolver",
                why: format!(
                    "{resolver} is not a resolver this host can forward to; name the \
                     host's own upstream, not a machine address"
                ),
            });
        }
        Allowlist::parse(&self.allow).map_err(Error::Allow)?;
        Ok(())
    }

    /// Where DNS queries go: [`Egress::resolver`], or else the first
    /// `nameserver` in `resolv_conf`'s text.
    ///
    /// # Errors
    /// Returns [`Error::Invalid`] when neither names one.
    pub fn upstream(&self, resolv_conf: &str) -> Result<SocketAddr, Error> {
        if let Some(resolver) = self.resolver {
            return Ok(resolver);
        }
        resolv_conf
            .lines()
            .filter_map(|line| line.trim().strip_prefix("nameserver"))
            .filter_map(|rest| rest.trim().parse::<IpAddr>().ok())
            .map(|ip| SocketAddr::new(ip, DNS_PORT))
            .next()
            .ok_or_else(|| Error::Invalid {
                field: "resolver",
                why: "is absent and /etc/resolv.conf names no nameserver".into(),
            })
    }

    /// The compiled allowlist.
    ///
    /// # Errors
    /// Returns [`crate::allowlist::Error`] for an entry that cannot be used.
    pub fn allowlist(&self) -> Result<Allowlist, crate::allowlist::Error> {
        Allowlist::parse(&self.allow)
    }
}

/// The allowlist entries a fresh install starts from: package and source
/// hosts only, so `cargo`, `npm`, `pip`, `nix` and `git` work and nothing else
/// does.
pub const STARTER_ALLOW: &[&str] = &[
    "crates.io",
    "static.crates.io",
    "index.crates.io",
    "registry.npmjs.org",
    "pypi.org",
    "files.pythonhosted.org",
    "github.com",
    "codeload.github.com",
    "objects.githubusercontent.com",
    "cache.nixos.org",
    "channels.nixos.org",
];

/// The machine slot a listener address belongs to, or `None` when it is not a
/// Hearth host-side address.
///
/// The rule is `crates/hearth-host/src/net.rs`'s: machines take one `/30` each
/// from `172.30.0.0/16`, and `.1` of that subnet is the host end, so the slot
/// is `(((third << 8) | fourth) - 1) / 4`. Kept here because the proxy must
/// label its own log lines; the host remains the authority that assigns the
/// address.
#[must_use]
pub fn slot_of(address: SocketAddr) -> Option<u16> {
    slot_of_ip(address.ip())
}

/// [`slot_of`] for a bare address.
#[must_use]
pub fn slot_of_ip(ip: IpAddr) -> Option<u16> {
    let IpAddr::V4(v4) = ip else {
        return None;
    };
    let [first, second, third, fourth] = v4.octets();
    if first != 172 || second != 30 {
        return None;
    }
    let value = u32::from(third) << 8 | u32::from(fourth);
    if value % 4 != 1 {
        return None;
    }
    u16::try_from((value - 1) / 4).ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn document(allow: &[&str]) -> String {
        let list = allow
            .iter()
            .map(|entry| format!("{entry:?}"))
            .collect::<Vec<_>>()
            .join(", ");
        format!("[egress]\nstate_dir = \"/var/lib/hearth-egress\"\nallow = [{list}]\n")
    }

    #[test]
    fn minimal_config_parses_with_defaults() {
        let config = Config::parse(&document(&[])).expect("minimal config");
        assert_eq!(config.egress.max_tunnels, 64);
        assert_eq!(config.egress.proxy_port, 3128);
        assert_eq!(
            config.egress.events,
            PathBuf::from("/run/hearth/egress.sock")
        );
        assert_eq!(config.egress.bytes_per_minute, 200 * 1024 * 1024);
        assert!(
            !config
                .egress
                .allowlist()
                .expect("allowlist")
                .permits("example.com")
        );
    }

    #[test]
    fn unknown_field_is_refused() {
        assert!(Config::parse(&document(&[]).replace("state_dir", "state_directory")).is_err());
        let retired = format!("{}listeners = [\"172.30.0.5:3128\"]\n", document(&[]));
        assert!(
            Config::parse(&retired).is_err(),
            "listeners come from hearth-host now; the old key must not be silently ignored"
        );
    }

    #[test]
    fn the_proxy_port_cannot_be_zero_or_dns() {
        for port in [0, 53] {
            let text = format!("{}proxy_port = {port}\n", document(&[]));
            assert!(Config::parse(&text).is_err(), "port {port}");
        }
    }

    #[test]
    fn a_relative_events_socket_is_refused() {
        let text = format!("{}events = \"egress.sock\"\n", document(&[]));
        assert!(Config::parse(&text).is_err());
    }

    #[test]
    fn relative_state_dir_is_refused() {
        let text = document(&[]).replace("/var/lib/hearth-egress", "egress");
        assert!(Config::parse(&text).is_err());
    }

    #[test]
    fn the_resolver_defaults_to_the_hosts_first_nameserver() {
        let config = Config::parse(&document(&[])).expect("config");
        assert_eq!(config.egress.dns_per_minute, 1000);
        let upstream = config
            .egress
            .upstream("# comment\nsearch example\nnameserver 192.0.2.53\nnameserver 192.0.2.54\n")
            .expect("upstream");
        assert_eq!(upstream, "192.0.2.53:53".parse().expect("addr"));
        assert!(config.egress.upstream("search example\n").is_err());
    }

    #[test]
    fn a_machine_address_is_refused_as_the_resolver() {
        let text = format!("{}resolver = \"172.30.0.5:53\"\n", document(&[]));
        assert!(Config::parse(&text).is_err());
        let text = format!("{}resolver = \"192.0.2.53:53\"\n", document(&[]));
        let config = Config::parse(&text).expect("explicit resolver");
        assert_eq!(
            config.egress.upstream("").expect("upstream"),
            "192.0.2.53:53".parse().expect("addr")
        );
    }

    #[test]
    fn the_file_the_nixos_module_writes_parses() {
        // deploy/nixos/host.nix writes this shape: JSON strings and arrays.
        let text = "[egress]\nstate_dir = \"/var/lib/hearth-egress\"\n\
                    allow = [\"crates.io\",\"*.github.com\"]\nresolver = \"192.0.2.53:53\"\n";
        let config = Config::parse(text).expect("the module's file");
        let allow = config.egress.allowlist().expect("allowlist");
        assert!(allow.permits("crates.io") && allow.permits("api.github.com"));
        assert_eq!(
            config.egress.resolver,
            Some("192.0.2.53:53".parse().expect("addr"))
        );
    }

    #[test]
    fn starter_allowlist_compiles() {
        let config = Config::parse(&document(STARTER_ALLOW)).expect("starter allow");
        let allow = config.egress.allowlist().expect("allowlist");
        assert!(allow.permits("crates.io"));
        assert!(allow.permits("objects.githubusercontent.com"));
        assert!(!allow.permits("evil.example"));
    }
}
