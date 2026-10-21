mod common;

use std::cell::{Cell, RefCell};
use std::collections::HashSet;
use std::fs;
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::time::Duration;

use common::TempDir;
use hearth_host::filesystem::{FilesystemConfig, Reply, Request};
use hearth_host::host::{CreateRequest, Host, HostConfig, Resize, RootfsSource};
use hearth_host::sys::{FakeSys, Output, Sys};
use hearth_host::{Result, bail};

/// Model only external ZFS/device behavior; exercise the real Host lifecycle.
/// A clone's device does not become usable until the readiness gate completes.
#[derive(Default)]
struct StorageSys {
    other: FakeSys,
    datasets: RefCell<HashSet<String>>,
    ready: RefCell<HashSet<String>>,
    device_timeout: Cell<bool>,
    growth_fails: Cell<bool>,
    destroy_busy: Cell<u32>,
    destroy_denied: Cell<bool>,
    clone_collision: Cell<bool>,
    helper_active: Cell<bool>,
    workspaces: RefCell<Vec<PathBuf>>,
    helper_unavailable: Cell<bool>,
}

impl StorageSys {
    fn contains(&self, dataset: &str) -> bool {
        self.datasets.borrow().contains(dataset)
    }

    fn failure(code: i32, message: &str) -> Result<Output> {
        Ok(Output {
            code,
            stderr: message.into(),
            ..Output::default()
        })
    }
}

impl Sys for StorageSys {
    fn run(&self, program: &str, args: &[&str]) -> Result<Output> {
        if program == "zfs" {
            let dataset = *args.last().unwrap();
            match args[0] {
                "list" if args.contains(&"name") => {
                    return Ok(Output {
                        code: i32::from(!self.contains(dataset)),
                        ..Output::default()
                    });
                }
                "create" => {
                    self.datasets.borrow_mut().insert(dataset.into());
                }
                "clone" => {
                    if self.clone_collision.replace(false) {
                        self.datasets.borrow_mut().insert(dataset.into());
                        return Self::failure(
                            1,
                            "target already exists (created by another operator)",
                        );
                    }
                    if self.contains(dataset) {
                        return Self::failure(1, "target already exists");
                    }
                    self.datasets.borrow_mut().insert(dataset.into());
                    self.ready.borrow_mut().remove(dataset);
                }
                "set" => {
                    if self.growth_fails.get() {
                        return Self::failure(1, "scripted volume growth failure");
                    }
                    self.ready.borrow_mut().remove(dataset);
                }
                "destroy" => {
                    if self.helper_active.get() {
                        return Self::failure(
                            1,
                            "dataset is busy (isolated helper writer may remain)",
                        );
                    }
                    if self.destroy_denied.get() {
                        return Self::failure(1, "permission denied");
                    }
                    if self.destroy_busy.get() > 0 {
                        self.destroy_busy.set(self.destroy_busy.get() - 1);
                        return Self::failure(1, "dataset is busy");
                    }
                    self.datasets.borrow_mut().remove(dataset);
                }
                _ => {}
            }
        }
        self.other.run(program, args)
    }

    fn boot_id(&self) -> Result<String> {
        self.other.boot_id()
    }

    fn validate_filesystem(&self, config: Option<&FilesystemConfig>) -> Result<()> {
        if self.helper_unavailable.get() {
            bail!("scripted isolated helper validation failure");
        }
        self.other.validate_filesystem(config)
    }

    fn reconcile_filesystem(
        &self,
        config: Option<&FilesystemConfig>,
        request: &Request,
        workspace: &Path,
        fixture_root: &Path,
    ) -> Result<Reply> {
        if request.action() == "grow" {
            let dataset = request
                .device
                .to_str()
                .unwrap()
                .strip_prefix("/dev/zvol/")
                .unwrap();
            if !self.ready.borrow().contains(dataset) {
                bail!("device was not ready before isolated filesystem growth");
            }
        }
        self.workspaces.borrow_mut().push(workspace.to_path_buf());
        self.helper_active.set(true);
        let reply = self
            .other
            .reconcile_filesystem(config, request, workspace, fixture_root)?;
        self.helper_active.set(false);
        Ok(reply)
    }

    fn wait_for_path(&self, path: &Path, _timeout: Duration) -> Result<()> {
        let dataset = path.to_str().unwrap().strip_prefix("/dev/zvol/").unwrap();
        if self.device_timeout.get() && dataset.starts_with("tank/machines/") {
            bail!("{} did not appear within 10s", path.display());
        }
        self.ready.borrow_mut().insert(dataset.into());
        Ok(())
    }

    fn spawn_firecracker(&self, bin: &Path, api: &Path, config: &Path, log: &Path) -> Result<u32> {
        self.other.spawn_firecracker(bin, api, config, log)
    }
    fn process_alive(&self, pid: u32, marker: &str) -> bool {
        self.other.process_alive(pid, marker)
    }
    fn matching_processes(&self, marker: &str) -> Result<Vec<u32>> {
        self.other.matching_processes(marker)
    }
    fn run_bounded(&self, program: &str, args: &[&str], timeout: Duration) -> Result<Output> {
        self.other.run_bounded(program, args, timeout)
    }
    fn wait_for_tcp(&self, addr: SocketAddr, timeout: Duration) -> Result<()> {
        self.other.wait_for_tcp(addr, timeout)
    }
    fn sleep(&self, _duration: Duration) {}
    fn random_hex(&self, bytes: usize) -> Result<String> {
        self.other.random_hex(bytes)
    }
    fn chown(&self, path: &Path, uid: u32, gid: u32) -> Result<()> {
        self.other.chown(path, uid, gid)
    }
}

fn setup(tmp: &TempDir) -> Host<StorageSys> {
    let host = Host::new(
        HostConfig {
            root: tmp.0.join("state"),
            pool: "tank".into(),
            firecracker: "unused".into(),
            boot_timeout: Duration::from_secs(5),
            stop_timeout: Duration::from_secs(2),
        },
        StorageSys::default(),
    )
    .unsafe_direct_development();
    let kernel = tmp.0.join("kernel");
    fs::write(&kernel, b"kernel").unwrap();
    host.image_import(
        "ubuntu",
        "ubuntu",
        &kernel,
        &RootfsSource::Squashfs(tmp.0.join("rootfs")),
        2,
    )
    .unwrap();
    host
}

fn request(disk_gib: Option<u32>) -> CreateRequest {
    CreateRequest {
        name: "alpha".into(),
        image: "ubuntu".into(),
        vcpus: 1,
        mem_mib: 256,
        disk_gib,
        cert_access: None,
        artifact: None,
    }
}

#[test]
fn create_with_growth_waits_for_the_cloned_device() {
    let tmp = TempDir::new();
    let host = setup(&tmp);
    let machine = host
        .create(&request(Some(4)))
        .expect("grow must wait for the cloned zvol");
    assert_eq!(machine.disk_gib, 4);
    assert_eq!(host.show("alpha").unwrap().disk_gib, 4);
}

#[test]
fn stopped_resize_waits_for_the_device_before_isolated_growth() {
    let tmp = TempDir::new();
    let host = setup(&tmp);
    host.create(&request(None)).unwrap();
    host.resize(
        "alpha",
        &Resize {
            disk_gib: Some(4),
            ..Resize::default()
        },
    )
    .expect("resize must wait for the zvol");
    assert_eq!(host.show("alpha").unwrap().disk_gib, 4);
}

#[test]
fn failed_create_retries_busy_rollback_and_can_reuse_the_name() {
    let tmp = TempDir::new();
    let host = setup(&tmp);
    host.sys().growth_fails.set(true);
    host.sys().destroy_busy.set(1);
    assert!(host.create(&request(Some(4))).is_err());
    assert!(
        !host.sys().contains("tank/machines/alpha"),
        "failed create left an orphan zvol"
    );
    assert!(!host.layout().machine_dir("alpha").exists());
    assert!(host.list().unwrap().is_empty());
    assert!(
        host.sys().contains("tank/images/ubuntu"),
        "source image must survive rollback"
    );
    host.sys().growth_fails.set(false);
    host.create(&request(Some(4)))
        .expect("rolled-back name must be reusable");
}

#[test]
fn rollback_failure_reports_the_orphan_and_original_error() {
    let tmp = TempDir::new();
    let host = setup(&tmp);
    host.sys().growth_fails.set(true);
    host.sys().destroy_denied.set(true);
    let err = host.create(&request(Some(4))).unwrap_err();
    assert!(
        err.message().contains("volume growth failure"),
        "original failure lost: {err}"
    );
    assert!(
        err.message().contains("permission denied"),
        "rollback error hidden: {err}"
    );
    assert!(
        err.message().contains("tank/machines/alpha"),
        "orphan not identified: {err}"
    );
    assert!(host.sys().contains("tank/machines/alpha"));
    assert!(host.list().unwrap().is_empty());
}

#[test]
fn clone_failure_does_not_destroy_a_target_it_did_not_create() {
    let tmp = TempDir::new();
    let host = setup(&tmp);
    host.sys().clone_collision.set(true);
    let err = host.create(&request(None)).unwrap_err();
    assert!(err.message().contains("target already exists"), "{err}");
    assert!(
        host.sys().contains("tank/machines/alpha"),
        "rollback deleted another operator's dataset"
    );
}

#[test]
fn create_refuses_unowned_state_directory_without_removing_it() {
    let tmp = TempDir::new();
    let host = setup(&tmp);
    let path = host.layout().machine_dir("alpha");
    fs::create_dir_all(&path).unwrap();
    fs::write(path.join("keep"), b"existing state").unwrap();
    assert!(
        host.create(&request(None)).is_err(),
        "unrecorded state directory must not be adopted"
    );
    assert_eq!(fs::read(path.join("keep")).unwrap(), b"existing state");
    assert!(!host.sys().contains("tank/machines/alpha"));
}

#[test]
fn device_timeout_rolls_back_without_committing_a_machine() {
    let tmp = TempDir::new();
    let host = setup(&tmp);
    host.sys().device_timeout.set(true);
    let err = host.create(&request(Some(4))).unwrap_err();
    assert!(
        err.message().contains("did not appear"),
        "must surface readiness timeout: {err}"
    );
    assert!(!host.sys().contains("tank/machines/alpha"));
    assert!(host.list().unwrap().is_empty());
    host.sys().device_timeout.set(false);
    host.create(&request(Some(4)))
        .expect("timeout rollback must release the name");
}

#[test]
fn identity_helper_failure_retains_the_dataset_and_owned_state() {
    let tmp = TempDir::new();
    let host = setup(&tmp);
    host.sys().other.clear_calls();
    host.sys().other.fail_next(
        "guestfs personalize ",
        "scripted identity helper failure",
        1,
    );
    let err = host.create(&request(None)).unwrap_err();
    assert!(err.message().contains("identity helper failure"), "{err}");
    assert!(host.sys().contains("tank/machines/alpha"));
    assert!(host.layout().machine_dir("alpha").exists());
    assert!(host.layout().filesystem_incomplete().exists());
    assert!(
        !host
            .sys()
            .other
            .calls()
            .iter()
            .any(|call| call.starts_with("zfs destroy ")),
        "an uncertain helper must prevent rollback destroy"
    );
    assert!(
        host.create(&request(None)).is_err(),
        "uncertainty must not release the name"
    );
}

#[test]
fn identity_helper_completion_failure_requires_reboot_before_cleanup() {
    let tmp = TempDir::new();
    let host = setup(&tmp);
    host.sys().other.clear_calls();
    host.sys()
        .other
        .fail_next("guestfs complete ", "scripted helper completion failure", 1);
    let err = host.create(&request(None)).unwrap_err();
    assert!(err.message().contains("helper completion failure"), "{err}");
    assert!(host.sys().contains("tank/machines/alpha"));
    assert!(host.layout().filesystem_incomplete().exists());
    assert!(
        !host
            .sys()
            .other
            .calls()
            .iter()
            .any(|call| call.starts_with("zfs destroy "))
    );
    let workspace = host.sys().workspaces.borrow().last().unwrap().clone();
    assert!(workspace.is_dir(), "failed helper workspace retained");
    assert!(
        host.reconcile_filesystem().is_err(),
        "same boot cannot prove the old writer is absent"
    );
    host.sys().other.simulate_reboot();
    host.sys().helper_active.set(false);
    host.reconcile_filesystem()
        .expect("reboot establishes old helper absence");
    assert!(!host.layout().filesystem_incomplete().exists());
    assert!(
        workspace.is_dir(),
        "reboot reconciliation keeps helper evidence"
    );
    assert!(
        host.sys().contains("tank/machines/alpha"),
        "reconciliation must not destroy unrecorded guest data"
    );
    assert!(host.layout().machine_dir("alpha").exists());
    assert!(
        host.create(&request(None)).is_err(),
        "unrecorded owned state still needs explicit operator cleanup"
    );
}

#[test]
fn uncertain_helper_teardown_preserves_the_guest_files_and_source_image() {
    let tmp = TempDir::new();
    let host = setup(&tmp);
    host.sys().other.clear_calls();
    host.sys()
        .other
        .fail_next("guestfs complete ", "scripted helper teardown denied", 1);
    let err = host.create(&request(None)).unwrap_err();
    assert!(err.message().contains("helper teardown denied"), "{err}");
    assert!(host.sys().contains("tank/machines/alpha"));
    assert!(host.sys().contains("tank/images/ubuntu"));
    assert_eq!(
        fs::read_to_string(host.layout().mount_point("alpha").join("etc/hostname")).unwrap(),
        "alpha\n"
    );
    let calls = host.sys().other.calls();
    assert!(
        !calls
            .iter()
            .any(|call| ["zfs destroy ", "mount ", "umount "]
                .iter()
                .any(|prefix| call.starts_with(prefix))),
        "uncertain teardown must not trigger host filesystem cleanup: {calls:?}"
    );
    assert!(host.layout().filesystem_incomplete().exists());
}

#[test]
fn persistently_busy_rollback_stops_and_reports_the_remaining_dataset() {
    let tmp = TempDir::new();
    let host = setup(&tmp);
    host.sys().growth_fails.set(true);
    host.sys().destroy_busy.set(u32::MAX);
    let err = host.create(&request(Some(4))).unwrap_err();
    assert!(err.message().contains("volume growth failure"), "{err}");
    assert!(
        err.message().contains("dataset is busy"),
        "busy rollback error hidden: {err}"
    );
    assert!(err.message().contains("tank/machines/alpha"), "{err}");
    assert!(host.sys().contains("tank/machines/alpha"));
}

#[test]
fn helper_validation_failure_prevents_any_new_dataset_or_state() {
    let tmp = TempDir::new();
    let host = setup(&tmp);
    host.sys().helper_unavailable.set(true);
    host.sys().other.clear_calls();
    let err = host.create(&request(None)).unwrap_err();
    assert!(err.message().contains("helper validation failure"), "{err}");
    assert!(!host.sys().contains("tank/machines/alpha"));
    assert!(!host.layout().machine_dir("alpha").exists());
    assert!(!host.layout().mount_point("alpha").exists());
    assert!(
        !host
            .sys()
            .other
            .calls()
            .iter()
            .any(|call| call.starts_with("guestfs "))
    );
}

#[test]
fn machine_clone_does_not_destroy_a_colliding_target_dataset() {
    let tmp = TempDir::new();
    let host = setup(&tmp);
    host.create(&request(None)).unwrap();
    host.sys().clone_collision.set(true);
    let err = host.clone_machine("alpha", "beta", None).unwrap_err();
    assert!(err.message().contains("target already exists"), "{err}");
    assert!(
        host.sys().contains("tank/machines/beta"),
        "clone rollback deleted another operator's dataset"
    );
    assert!(host.show("beta").is_err());
}
