//! The side-effect seam. [`RealSys`] runs host commands; [`FakeSys`] records
//! them and simulates just enough (key files, process liveness, scripted
//! failures) to test lifecycle rules through [`crate::host::Host`].

mod fake;
mod real;

use std::net::SocketAddr;
use std::path::Path;
use std::time::Duration;

pub use fake::FakeSys;
pub use real::RealSys;

use crate::Result;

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

    /// True when `pid` is alive and its command line contains `marker`, which
    /// guards against a recycled pid being mistaken for our VMM.
    fn process_alive(&self, pid: u32, marker: &str) -> bool;

    fn wait_for_path(&self, path: &Path, timeout: Duration) -> Result<()>;

    fn wait_for_tcp(&self, addr: SocketAddr, timeout: Duration) -> Result<()>;

    fn sleep(&self, duration: Duration);

    /// `bytes` random bytes as lowercase hex.
    fn random_hex(&self, bytes: usize) -> Result<String>;
}
