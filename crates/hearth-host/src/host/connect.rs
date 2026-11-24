//! Connections into a running guest over its vsock channel ([`crate::vsock`]).

use std::fs;
use std::os::unix::net::UnixStream;
use std::path::PathBuf;

use super::Host;
use crate::jail::LaunchMode;
use crate::model::{Machine, Power};
use crate::sys::Sys;
use crate::{Result, bail};

impl<S: Sys> Host<S> {
    /// Where this machine's vsock socket is on the host: in its state
    /// directory, or the same path inside its jail root.
    pub fn vsock_socket(&self, name: &str) -> Result<PathBuf> {
        crate::names::validate("machine", name)?;
        self.on_host(name, self.layout.vsock_socket(name))
    }

    /// Where this machine's Firecracker API socket is on the host, as for
    /// [`Self::vsock_socket`].
    pub(super) fn api_socket_on_host(&self, name: &str) -> Result<PathBuf> {
        crate::names::validate("machine", name)?;
        self.on_host(name, self.layout.api_socket(name))
    }

    /// `path`, a socket Firecracker makes in `name`'s state directory, as the
    /// host sees it: unchanged, or the same path inside the machine's jail root.
    fn on_host(&self, name: &str, path: PathBuf) -> Result<PathBuf> {
        match &self.launch {
            LaunchMode::Jailed(config) => {
                let relative = path
                    .strip_prefix("/")
                    .map_err(|_| crate::Error::msg("machine state root must be absolute"))?;
                Ok(config
                    .entry(&self.cfg.firecracker, name)?
                    .join("root")
                    .join(relative))
            }
            _ => Ok(path),
        }
    }

    /// A connection to `port` in the running guest `name`.
    pub fn connect(&self, name: &str, port: u32) -> Result<UnixStream> {
        // Lifecycle operations hold the host lock across slow filesystem/boot
        // work. A connection reads the atomically replaced record instead;
        // migration, adoption and crash recovery remain locked operations.
        crate::names::validate("machine", name)?;
        let path = self.layout.machine_json(name);
        let metadata = match fs::symlink_metadata(&path) {
            Ok(metadata) => metadata,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                bail!("no machine named {name}");
            }
            Err(error) => return Err(error.into()),
        };
        if !metadata.is_file() || metadata.file_type().is_symlink() {
            bail!("machine record {} is not a regular file", path.display());
        }
        // Typed decoding deliberately refuses legacy certificate principals;
        // calling load here would migrate them without the lifecycle lock.
        let machine: Machine = serde_json::from_slice(&fs::read(&path)?)?;
        if machine.name != name {
            bail!("machine record name does not match {name}");
        }
        let Power::Running { pid } = machine.power else {
            bail!("machine {name} is not running");
        };
        let marker = self.marker(name);
        let pids = self.sys.matching_processes(&marker)?;
        if pids.len() > 1 {
            bail!("machine {name} has multiple VMM writers; reconciliation required");
        }
        if pids.as_slice() != [pid] || !self.sys.process_alive(pid, &marker) {
            bail!("machine {name} is not running with its recorded VMM; reconciliation required");
        }
        crate::vsock::connect(&self.vsock_socket(name)?, port)
    }
}
