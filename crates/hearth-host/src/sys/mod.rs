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

/// What `/proc` says about a process: its CPU time (user and system), its
/// resident memory, and when it started, so a restarted VMM is never read as
/// the same process.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ProcessUsage {
    pub cpu_ns: u64,
    pub started_ticks: u64,
    pub rss_bytes: u64,
}

/// Clock ticks per second in `/proc/<pid>/stat`: `USER_HZ`, which Linux
/// fixes at 100 for user space on x86_64 and aarch64.
const USER_HZ: u64 = 100;

/// Read [`ProcessUsage`] from the text of `/proc/<pid>/stat` and
/// `/proc/<pid>/status`.
pub fn parse_process_usage(stat: &str, status: &str) -> Result<ProcessUsage> {
    // The command name, field 2, is in parentheses and may hold spaces or
    // parentheses itself: the fields that follow start after the last ')'.
    let after = stat
        .rsplit_once(')')
        .map(|(_, rest)| rest)
        .ok_or_else(|| crate::Error::msg("/proc stat has no command name"))?;
    let fields: Vec<&str> = after.split_whitespace().collect();
    // `after` starts at field 3 (state): utime is field 14, stime 15,
    // starttime 22.
    let field = |n: usize| -> Result<u64> {
        fields
            .get(n - 3)
            .and_then(|v| v.parse().ok())
            .ok_or_else(|| crate::Error::msg(format!("/proc stat has no field {n}")))
    };
    let ticks = field(14)? + field(15)?;
    let rss_kib = status
        .lines()
        .find_map(|line| line.strip_prefix("VmRSS:"))
        .and_then(|v| v.trim().trim_end_matches("kB").trim().parse::<u64>().ok())
        .ok_or_else(|| crate::Error::msg("/proc status has no VmRSS"))?;
    Ok(ProcessUsage {
        cpu_ns: ticks * (1_000_000_000 / USER_HZ),
        started_ticks: field(22)?,
        rss_bytes: rss_kib * 1024,
    })
}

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

    /// A process's CPU time, memory and start ([`ProcessUsage`]).
    fn process_usage(&self, _pid: u32) -> Result<ProcessUsage> {
        crate::bail!("process usage is unavailable on this host adapter")
    }

    /// Inventory all VMM processes with this exact API socket argument.
    /// Errors must fail closed: absence may only be returned after inspection.
    fn matching_processes(&self, marker: &str) -> Result<Vec<u32>>;

    /// Run a command with an overall wall-clock limit, including connection
    /// and authenticated execution. No output is retained by this seam.
    fn run_bounded(&self, program: &str, args: &[&str], timeout: Duration) -> Result<Output>;

    /// Send Firecracker's `SendCtrlAltDel` action to the VMM whose API socket
    /// is `api_socket`, writing the request and reading the answer within
    /// `timeout` in all.
    ///
    /// # Errors
    ///
    /// The socket cannot be reached, or Firecracker does not accept the action.
    fn send_ctrl_alt_del(&self, _api_socket: &Path, _timeout: Duration) -> Result<()> {
        crate::bail!("Firecracker API actions are unsupported by this host adapter")
    }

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
