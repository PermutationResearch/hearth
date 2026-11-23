mod common;

use std::net::SocketAddr;
use std::path::Path;
use std::time::{Duration, Instant};

use common::TempDir;
use hearth_host::Result;
use hearth_host::firecracker::GuestShutdown;
use hearth_host::host::{CreateRequest, Host, HostConfig, RootfsSource, StopOutcome};
use hearth_host::sys::{FakeSys, Output, RealSys, Sys};

/// A responsive VMM with a guest SSH command that never answers. Only that
/// external command uses wall time; all storage/network fixtures stay local.
struct HangingSsh(FakeSys);

impl Sys for HangingSsh {
    fn boot_id(&self) -> Result<String> {
        self.0.boot_id()
    }
    fn validate_filesystem(
        &self,
        config: Option<&hearth_host::filesystem::FilesystemConfig>,
    ) -> Result<()> {
        self.0.validate_filesystem(config)
    }
    fn reconcile_filesystem(
        &self,
        config: Option<&hearth_host::filesystem::FilesystemConfig>,
        request: &hearth_host::filesystem::Request,
        workspace: &Path,
        fixture_root: &Path,
    ) -> Result<hearth_host::filesystem::Reply> {
        self.0
            .reconcile_filesystem(config, request, workspace, fixture_root)
    }
    fn run(&self, program: &str, args: &[&str]) -> Result<Output> {
        if program == "ssh" {
            return RealSys.run_bounded("sh", &["-c", "sleep 1"], Duration::from_secs(2));
        }
        self.0.run(program, args)
    }
    fn run_bounded(&self, program: &str, args: &[&str], timeout: Duration) -> Result<Output> {
        if program == "ssh" {
            return RealSys.run_bounded("sh", &["-c", "sleep 1"], timeout);
        }
        self.0.run_bounded(program, args, timeout)
    }
    fn spawn_firecracker(&self, bin: &Path, api: &Path, config: &Path, log: &Path) -> Result<u32> {
        self.0.spawn_firecracker(bin, api, config, log)
    }
    fn process_alive(&self, pid: u32, marker: &str) -> bool {
        self.0.process_alive(pid, marker)
    }
    fn matching_processes(&self, marker: &str) -> Result<Vec<u32>> {
        self.0.matching_processes(marker)
    }
    fn wait_for_path(&self, path: &Path, timeout: Duration) -> Result<()> {
        self.0.wait_for_path(path, timeout)
    }
    fn wait_for_tcp(&self, addr: SocketAddr, timeout: Duration) -> Result<()> {
        self.0.wait_for_tcp(addr, timeout)
    }
    fn sleep(&self, duration: Duration) {
        self.0.sleep(duration);
    }
    fn random_hex(&self, bytes: usize) -> Result<String> {
        self.0.random_hex(bytes)
    }
    fn chown(&self, path: &Path, uid: u32, gid: u32) -> Result<()> {
        self.0.chown(path, uid, gid)
    }
}

#[test]
fn stop_deadline_includes_the_authenticated_guest_command() {
    let tmp = TempDir::new();
    let sys = HangingSsh(FakeSys::new());
    sys.0.fail_next("zfs list -H -o name", "absent", 2);
    let host = Host::new(
        HostConfig {
            root: tmp.0.join("state"),
            pool: "tank".into(),
            firecracker: "unused".into(),
            boot_timeout: Duration::from_secs(1),
            stop_timeout: Duration::from_millis(30),
        },
        sys,
    )
    .unsafe_direct_development()
    // This test is about the SSH request; pin it on every architecture.
    .with_guest_shutdown(GuestShutdown::Poweroff);
    let kernel = tmp.0.join("kernel");
    std::fs::write(&kernel, "fixture").unwrap();
    host.image_import(
        "ubuntu",
        "ubuntu",
        &kernel,
        &RootfsSource::Squashfs(tmp.0.join("fixture")),
        2,
    )
    .unwrap();
    host.sys()
        .0
        .fail_next("zfs list -H -o name tank/machines/alpha", "absent", 1);
    host.create(&CreateRequest {
        name: "alpha".into(),
        image: "ubuntu".into(),
        vcpus: 1,
        mem_mib: 128,
        disk_gib: None,
        cert_access: None,
        artifact: None,
    })
    .unwrap();
    host.start("alpha").unwrap();
    let started = Instant::now();
    assert_eq!(host.stop("alpha").unwrap(), StopOutcome::Forced);
    assert!(
        started.elapsed() < Duration::from_millis(500),
        "authenticated SSH consumed the host stop deadline before VMM cleanup"
    );
    assert!(
        !host.show("alpha").unwrap().is_running(),
        "forced VMM cleanup must finish before reporting stopped"
    );
}
