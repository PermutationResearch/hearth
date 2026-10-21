//! The side-effect seam. [`RealSys`] runs host commands; [`FakeSys`] records
//! them and simulates just enough (key files, process liveness, scripted
//! failures) to test lifecycle rules through [`crate::host::Host`].

mod fake;
mod filesystem;
mod jail;
mod real;

use std::net::SocketAddr;
use std::path::Path;
use std::time::Duration;

pub use fake::FakeSys;
pub use real::RealSys;

use crate::Result;
use crate::jail::{JailConfig, JailedLaunch};

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Output {
    pub code: i32,
    pub stdout: String,
    pub stderr: String,
}

impl Output {
    pub fn success(&self) -> bool {
        self.code == 0
    }
}

pub trait Sys {
    /// An uncertain appliance writer is reconciled only after a real reboot.
    fn boot_id(&self) -> Result<String> {
        crate::bail!("host boot identity unavailable")
    }

    fn validate_filesystem(
        &self,
        _config: Option<&crate::filesystem::FilesystemConfig>,
    ) -> Result<()> {
        crate::bail!("isolated filesystem backend unavailable; no host-mount fallback")
    }

    fn reconcile_filesystem(
        &self,
        _config: Option<&crate::filesystem::FilesystemConfig>,
        _request: &crate::filesystem::Request,
        _workspace: &Path,
        _fixture_root: &Path,
    ) -> Result<crate::filesystem::Reply> {
        crate::bail!("isolated filesystem backend unavailable; no host-mount fallback")
    }

    /// Run a program to completion. `Err` only when it could not be started;
    /// a non-zero exit is reported in [`Output::code`].
    fn run(&self, program: &str, args: &[&str]) -> Result<Output>;

    /// Start Firecracker detached from this process, stdout/stderr to `log`.
    fn spawn_firecracker(
        &self,
        bin: &Path,
        api_socket: &Path,
        config: &Path,
        log: &Path,
    ) -> Result<u32>;

    fn validate_jailer(&self, _config: &JailConfig, _firecracker: &Path) -> Result<()> {
        crate::bail!("jailer environment validation is unsupported by this host adapter")
    }

    fn jail_quiescent(&self, _config: &JailConfig, _firecracker: &Path, _id: &str) -> Result<()> {
        crate::bail!("jail process/mount reconciliation is unsupported by this host adapter")
    }

    fn stage_block_device(
        &self,
        _source: &Path,
        _target: &Path,
        _uid: u32,
        _gid: u32,
    ) -> Result<()> {
        crate::bail!("jailed block-device staging is unsupported by this host adapter")
    }

    fn cleanup_jail_cgroup(&self, _config: &JailConfig, _id: &str) -> Result<()> {
        crate::bail!("jail cgroup cleanup is unsupported by this host adapter")
    }

    fn spawn_jailed(&self, _launch: &JailedLaunch, _log: &Path) -> Result<u32> {
        crate::bail!("jailed launch is unsupported by this host adapter; no unjailed fallback")
    }

    /// True when `pid` is alive and its command line contains `marker`, which
    /// guards against a recycled pid being mistaken for our VMM.
    fn process_alive(&self, pid: u32, marker: &str) -> bool;

    /// Inventory all VMM processes with this exact API socket argument.
    /// Errors must fail closed: absence may only be returned after inspection.
    fn matching_processes(&self, marker: &str) -> Result<Vec<u32>>;

    /// Run a command with an overall wall-clock limit, including connection
    /// and authenticated execution. No output is retained by this seam.
    fn run_bounded(&self, program: &str, args: &[&str], timeout: Duration) -> Result<Output>;

    fn wait_for_path(&self, path: &Path, timeout: Duration) -> Result<()>;

    fn wait_for_tcp(&self, addr: SocketAddr, timeout: Duration) -> Result<()>;

    fn sleep(&self, duration: Duration);

    /// `bytes` random bytes as lowercase hex.
    fn random_hex(&self, bytes: usize) -> Result<String>;

    /// Change the owner of `path` without following a link (`lchown`).
    fn chown(&self, path: &Path, uid: u32, gid: u32) -> Result<()>;

    /// The system this host boots guests for, as Nix names it.
    fn system(&self) -> String {
        format!("{}-linux", std::env::consts::ARCH)
    }

    /// A durable step of a multi-step operation is done. A real host does
    /// nothing here; the fake can stop at a step, as a crash would, so tests
    /// can check what recovery finds.
    fn checkpoint(&self, _step: &str) {}
}
