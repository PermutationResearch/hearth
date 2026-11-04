//! The operator's `/etc/hearth/egress.toml`.
//!
//! The file is the on-switch: a host without it runs no listener and installs
//! no rule, exactly as before this feature existed. Every field is validated
//! once at start, so a typo disables the proxy instead of quietly widening it.

use std::fmt;
use std::net::{IpAddr, SocketAddr};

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
    /// Host names the proxy may reach. Empty refuses everything.
    #[serde(default)]
    pub allow: Vec<String>,
    /// Concurrent tunnels per listener.
    #[serde(default = "default_max_tunnels")]
    pub max_tunnels: usize,
    /// Bytes per machine per minute. A spent minute refuses new tunnels and
    /// ends open ones.
    #[serde(default = "default_bytes_per_minute")]
    pub bytes_per_minute: u64,
    /// DNS queries per machine per minute, over UDP and TCP together.
    #[serde(default = "default_dns_per_minute")]
    pub dns_per_minute: u64,
    /// Where queries are forwarded. Absent: the first `nameserver` in the
    /// host's `/etc/resolv.conf`, port 53, read once at start.
    #[serde(default)]
    pub resolver: Option<SocketAddr>,
    /// Machines that get their own list and budget, chosen by their image. A
    /// machine in no class gets the lists above.
    #[serde(default)]
    pub class: Vec<Class>,
}

/// A kind of machine with its own policy, such as CI machines, which must reach
/// names no agent machine should. Names approved for ordinary machines do not
/// apply here: this list is the operator's alone.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Class {
    pub name: String,
    /// Image names, each exact or ending in `*`.
    pub images: Vec<String>,
    pub allow: Vec<String>,
    #[serde(default = "default_max_tunnels")]
    pub max_tunnels: usize,
    #[serde(default = "default_bytes_per_minute")]
    pub bytes_per_minute: u64,
    #[serde(default = "default_dns_per_minute")]
    pub dns_per_minute: u64,
}

impl Class {
    fn matches(&self, image: &str) -> bool {
        self.images
            .iter()
            .any(|pattern| match pattern.strip_suffix('*') {
                Some(prefix) => image.starts_with(prefix),
                None => image == pattern,
            })
    }
}

impl Egress {
    /// The class of a machine running `image`. The first match wins, and an
    /// unknown image gets the ordinary lists, which never name a class's hosts.
    #[must_use]
    pub fn class_for(&self, image: Option<&str>) -> Option<&Class> {
        let image = image?;
        self.class.iter().find(|class| class.matches(image))
    }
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

/// The port every machine's proxy listens on, on its host-side address. Not
/// configurable: the host's firewall rule, the guest's proxy file and the login
/// dispatcher's check all name it too.
pub const PROXY_PORT: u16 = 3128;

/// Where the request log and the approved names live. Not configurable:
/// hearth-host reads and writes here too, and has no TOML parser to learn
/// another place from.
pub const STATE_DIR: &str = "/var/lib/hearth-egress";

/// Where `hearth-host` writes each running slot's image, one file per slot, before
/// it says the slot is up. A missing file means the ordinary lists.
pub const SLOT_IMAGE_DIR: &str = "/run/hearth/egress-image";

/// The unix socket `hearth-host` writes slot events to; it names this too.
pub const EVENTS_SOCKET: &str = "/run/hearth/egress.sock";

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
    /// Checks the fields the type system cannot: positive limits and a usable
    /// resolver.
    ///
    /// # Errors
    /// Returns [`Error::Invalid`] naming the first field that fails.
    pub fn validate(&self) -> Result<(), Error> {
        for class in &self.class {
            if class.name.trim().is_empty() || class.images.is_empty() {
                return Err(Error::Invalid {
                    field: "class",
                    why: "a class needs a name and at least one image".into(),
                });
            }
            // The control plane lets only the runner use `ci-` images, so no person can
            // give a machine of theirs a class by choosing its image.
            if class.images.iter().any(|image| !image.starts_with("ci-")) {
                return Err(Error::Invalid {
                    field: "class",
                    why: format!("class {}: images must start with \"ci-\"", class.name),
                });
            }
            if class.max_tunnels == 0 || class.bytes_per_minute == 0 || class.dns_per_minute == 0 {
                return Err(Error::Invalid {
                    field: "class",
                    why: format!("class {} has a zero limit", class.name),
                });
            }
            Allowlist::parse(&class.allow).map_err(|err| Error::Invalid {
                field: "class",
                why: format!("class {}: {err}", class.name),
            })?;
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
        format!("[egress]\nallow = [{list}]\n")
    }

    #[test]
    fn minimal_config_parses_with_defaults() {
        let config = Config::parse(&document(&[])).expect("minimal config");
        assert_eq!(config.egress.max_tunnels, 64);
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
        assert!(Config::parse(&document(&[]).replace("allow", "allowed")).is_err());
        // Each of these is fixed now; setting one must not look like it worked.
        for retired in [
            "listeners = [\"172.30.0.5:3128\"]",
            "proxy_port = 8888",
            "state_dir = \"/srv/egress\"",
            "events = \"/run/other.sock\"",
        ] {
            let text = format!("{}{retired}\n", document(&[]));
            assert!(Config::parse(&text).is_err(), "{retired}");
        }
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
        let text = "[egress]\n\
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
    fn the_names_the_acceptance_script_lists_parse() {
        // scripts/smoke-egress.sh: the last three make the guard do the refusing.
        let config = Config::parse(&document(&[
            "crates.io",
            "localhost",
            "127.0.0.1",
            "169.254.169.254",
        ]))
        .expect("the acceptance script's allowlist");
        let allow = config.egress.allowlist().expect("allowlist");
        for name in ["localhost", "127.0.0.1", "169.254.169.254"] {
            assert!(allow.permits(name), "{name}");
        }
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

#[cfg(test)]
mod class_tests {
    use super::*;

    const CI: &str = r#"
        [egress]
        allow = ["crates.io"]
        [[egress.class]]
        name = "ci"
        images = ["ci-*", "ci-exact"]
        allow = ["github.com", "*.blob.core.windows.net"]
        bytes_per_minute = 1000
    "#;

    #[test]
    fn a_class_is_chosen_by_the_machines_image() {
        let config = Config::parse(CI).unwrap();
        let name = |image| config.egress.class_for(image).map(|c| c.name.as_str());
        assert_eq!(name(Some("ci-ubuntu")), Some("ci"));
        assert_eq!(name(Some("ci-exact")), Some("ci"));
        assert_eq!(name(Some("exact-image")), None);
        assert_eq!(name(Some("nixos")), None);
        assert_eq!(name(None), None, "no record means the ordinary lists");
    }

    #[test]
    fn a_class_that_would_cover_everything_or_nothing_is_refused() {
        for bad in [
            r#"[egress]
               [[egress.class]]
               name = "x"
               images = ["*"]
               allow = []"#,
            r#"[egress]
               [[egress.class]]
               name = "x"
               images = []
               allow = []"#,
            r#"[egress]
               [[egress.class]]
               name = "x"
               images = ["nixos"]
               allow = []"#,
            r#"[egress]
               [[egress.class]]
               name = "x"
               images = ["ci-x"]
               allow = ["not a name!"]"#,
            r#"[egress]
               [[egress.class]]
               name = "x"
               images = ["ci-x"]
               allow = []
               max_tunnels = 0"#,
        ] {
            assert!(Config::parse(bad).is_err(), "{bad}");
        }
    }
}
