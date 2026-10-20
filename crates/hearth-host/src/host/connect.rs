//! Connections into a running guest over its vsock channel ([`crate::vsock`]).

use std::os::unix::net::UnixStream;
use std::path::PathBuf;

use super::Host;
use crate::jail::LaunchMode;
use crate::sys::Sys;
use crate::{Result, bail};

impl<S: Sys> Host<S> {
    /// Where this machine's vsock socket is on the host: in its state
    /// directory, or the same path inside its jail root.
    pub fn vsock_socket(&self, name: &str) -> Result<PathBuf> {
        crate::names::validate("machine", name)?;
        let path = self.layout.vsock_socket(name);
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
        let machine = self.show(name)?;
        if !machine.is_running() {
            bail!("machine {name} is not running");
        }
        crate::vsock::connect(&self.vsock_socket(name)?, port)
    }
}
