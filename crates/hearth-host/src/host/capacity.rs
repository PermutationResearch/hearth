//! What this host offers the control plane's placement: CPUs, memory and pool
//! space, as `{"op":"info"}` reports them. The control plane subtracts its own
//! reserve for the host itself and decides overcommit; this only measures.

use serde::Serialize;

use super::Host;
use crate::sys::Sys;
use crate::{Error, Result};

#[derive(Debug, Serialize, PartialEq, Eq)]
pub struct HostInfo {
    pub arch: &'static str,
    pub vcpus: u32,
    pub mem_mib: u64,
    /// Size of the pool's root dataset (used + available), in whole GiB.
    pub disk_gib: u64,
}

impl<S: Sys> Host<S> {
    pub fn info(&self) -> Result<HostInfo> {
        let vcpus = self
            .sh("nproc", &[])?
            .trim()
            .parse::<u32>()
            .ok()
            .filter(|n| *n > 0)
            .ok_or_else(|| Error::msg("nproc printed no CPU count"))?;
        let meminfo = self.sh("cat", &["/proc/meminfo"])?;
        let mem_kib = meminfo
            .lines()
            .find_map(|line| line.strip_prefix("MemTotal:"))
            .and_then(|v| v.trim().trim_end_matches("kB").trim().parse::<u64>().ok())
            .ok_or_else(|| Error::msg("/proc/meminfo has no MemTotal"))?;
        let space = self.sh(
            "zfs",
            &["list", "-H", "-p", "-o", "used,available", &self.cfg.pool],
        )?;
        let bytes: Vec<u64> = space
            .split_whitespace()
            .map(|v| v.parse::<u64>())
            .collect::<std::result::Result<_, _>>()
            .map_err(|_| Error::msg(format!("cannot read the size of pool {}", self.cfg.pool)))?;
        let [used, available] = bytes[..] else {
            return Err(Error::msg(format!(
                "cannot read the size of pool {}",
                self.cfg.pool
            )));
        };
        Ok(HostInfo {
            arch: std::env::consts::ARCH,
            vcpus,
            mem_mib: mem_kib / 1024,
            disk_gib: (used + available) >> 30,
        })
    }
}
