//! Helpers shared by the integration tests: a temporary state root and a host
//! backed by `FakeSys` with one image imported.
#![allow(dead_code)]

use std::path::PathBuf;
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::Duration;

use hearth_host::cert::CertAccess;
use hearth_host::host::{CreateRequest, Host, HostConfig, RootfsSource};
use hearth_host::model::Machine;
use hearth_host::sys::FakeSys;

static COUNTER: AtomicU32 = AtomicU32::new(0);

pub struct TempDir(pub PathBuf);

impl TempDir {
    pub fn new() -> Self {
        loop {
            let n = COUNTER.fetch_add(1, Ordering::SeqCst);
            let path = std::env::temp_dir().join(format!("hearth-test-{}-{n}", std::process::id()));
            match std::fs::create_dir(&path) {
                Ok(()) => return TempDir(path),
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
                Err(e) => panic!("reserve test fixture: {e}"),
            }
        }
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// A host with one 2 GiB image named `ubuntu` already imported.
pub fn host_with_image(tmp: &TempDir) -> Host<FakeSys> {
    let fake = FakeSys::new();
    // No dataset exists until the code creates it.
    fake.fail_next("zfs list -H -o name", "dataset does not exist", 2);
    let host = Host::new(
        HostConfig {
            root: tmp.0.join("state"),
            pool: "tank".into(),
            firecracker: "firecracker".into(),
            boot_timeout: Duration::from_secs(5),
            stop_timeout: Duration::from_secs(2),
        },
        fake,
    )
    .unsafe_direct_development();
    let kernel = tmp.0.join("vmlinux");
    std::fs::write(&kernel, b"kernel").unwrap();
    host.image_import(
        "ubuntu",
        "ubuntu",
        &kernel,
        &RootfsSource::Squashfs(tmp.0.join("rootfs.squashfs")),
        2,
    )
    .expect("image import");
    host
}

/// The next probe for this machine's dataset reports it absent, as on a
/// host where it does not exist yet.
pub fn dataset_absent(host: &Host<FakeSys>, name: &str) {
    host.sys().fail_next(
        &format!("zfs list -H -o name tank/machines/{name}"),
        "does not exist",
        1,
    );
}

pub fn create_with(
    host: &Host<FakeSys>,
    name: &str,
    cert_access: Option<CertAccess>,
) -> hearth_host::Result<Machine> {
    dataset_absent(host, name);
    host.create(&CreateRequest {
        name: name.into(),
        image: "ubuntu".into(),
        vcpus: 2,
        mem_mib: 512,
        disk_gib: None,
        cert_access,
        artifact: None,
    })
}

pub fn create(host: &Host<FakeSys>, name: &str) {
    create_with(host, name, None).unwrap_or_else(|e| panic!("create {name}: {e}"));
}

pub fn clone_with(
    host: &Host<FakeSys>,
    src: &str,
    dst: &str,
    cert_access: Option<CertAccess>,
) -> hearth_host::Result<Machine> {
    dataset_absent(host, dst);
    host.clone_machine(src, dst, cert_access)
}

pub fn clone(host: &Host<FakeSys>, src: &str, dst: &str) -> hearth_host::Result<Machine> {
    clone_with(host, src, dst, None)
}

/// Start `name` for the first time: a new or cloned disk gets its identity
/// written then, before the VM boots, not at create or clone.
pub fn first_start(host: &Host<FakeSys>, name: &str) {
    host.start(name)
        .unwrap_or_else(|e| panic!("first start {name}: {e}"));
}

pub fn access() -> CertAccess {
    CertAccess {
        user_ca:
            "ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIFakeCaKeyForTestsOnly0123456789 hearth-user-ca"
                .into(),
    }
}
