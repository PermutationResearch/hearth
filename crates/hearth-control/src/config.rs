use std::path::{Path, PathBuf};
use std::time::Duration;

use serde::Deserialize;

use crate::{Error, Result};

/// `/etc/hearth/control.toml`:
///
/// ```toml
/// state_dir = "/var/lib/hearth-control"
/// database_url = "host=/var/run/postgresql dbname=hearth"
/// hearth_host_bin = "/usr/local/bin/hearth-host"   # path on enrolled hosts
/// rpc_timeout_secs = 180
/// ```
#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Config {
    pub state_dir: PathBuf,
    pub database_url: String,
    #[serde(default = "default_hearth_host_bin")]
    pub hearth_host_bin: String,
    #[serde(default = "default_rpc_timeout")]
    pub rpc_timeout_secs: u64,
}

fn default_hearth_host_bin() -> String {
    "/usr/local/bin/hearth-host".into()
}

fn default_rpc_timeout() -> u64 {
    180
}

impl Config {
    pub fn load(path: &Path) -> Result<Config> {
        let text = std::fs::read_to_string(path)
            .map_err(|e| Error::Invalid(format!("cannot read {}: {e}", path.display())))?;
        toml::from_str(&text).map_err(|e| Error::Invalid(format!("{}: {e}", path.display())))
    }

    /// The control plane's SSH key for host RPC. Kept outside the database.
    pub fn control_key(&self) -> PathBuf {
        self.state_dir.join("control_ed25519")
    }

    pub fn known_hosts_dir(&self) -> PathBuf {
        self.state_dir.join("hosts")
    }

    pub fn rpc_timeout(&self) -> Duration {
        Duration::from_secs(self.rpc_timeout_secs)
    }
}
