use std::path::PathBuf;
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::Duration;

use hearth_host::host::{CreateRequest, Host, HostConfig, Resize, StopOutcome};
use hearth_host::model::{Power, StopKind};
use hearth_host::names;
use hearth_host::sys::FakeSys;

static COUNTER: AtomicU32 = AtomicU32::new(0);

struct TempDir(PathBuf);

impl TempDir {
    fn new() -> Self {
        let n = COUNTER.fetch_add(1, Ordering::SeqCst);
        let path = std::env::temp_dir().join(format!("hearth-test-{}-{n}", std::process::id()));
        let _ = std::fs::remove_dir_all(&path);
        std::fs::create_dir_all(&path).unwrap();
        TempDir(path)
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// A host with one 2 GiB image named `ubuntu` already imported.
fn host_with_image(tmp: &TempDir) -> Host<FakeSys> {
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
    );
    let kernel = tmp.0.join("vmlinux");
    std::fs::write(&kernel, b"kernel").unwrap();
    host.image_import(
        "ubuntu",
        "ubuntu",
        &kernel,
        &tmp.0.join("rootfs.squashfs"),
        2,
    )
    .expect("image import");
    host
}

fn create(host: &Host<FakeSys>, name: &str) {
    // Each create probes the machine dataset (absent) before cloning.
    host.sys().fail_next(
        &format!("zfs list -H -o name tank/machines/{name}"),
        "does not exist",
        1,
    );
    host.create(&CreateRequest {
        name: name.into(),
        image: "ubuntu".into(),
        vcpus: 2,
        mem_mib: 512,
        disk_gib: None,
    })
    .unwrap_or_else(|e| panic!("create {name}: {e}"));
}

fn clone(
    host: &Host<FakeSys>,
    src: &str,
    dst: &str,
) -> hearth_host::Result<hearth_host::model::Machine> {
    host.sys().fail_next(
        &format!("zfs list -H -o name tank/machines/{dst}"),
        "does not exist",
        1,
    );
    host.clone_machine(src, dst)
}

#[test]
fn machines_get_distinct_addresses_that_survive_stop_and_start() {
    let tmp = TempDir::new();
    let host = host_with_image(&tmp);
    create(&host, "alpha");
    create(&host, "beta");
    let alpha = host.show("alpha").unwrap();
    let beta = host.show("beta").unwrap();
    assert_ne!(
        alpha.slot, beta.slot,
        "two machines must not share an address"
    );

    host.start("alpha").unwrap();
    assert_eq!(host.stop("alpha").unwrap(), StopOutcome::Clean);
    host.start("alpha").unwrap();
    assert_eq!(
        host.show("alpha").unwrap().slot,
        alpha.slot,
        "address changed across restart"
    );
}

#[test]
fn duplicate_machine_name_is_refused() {
    let tmp = TempDir::new();
    let host = host_with_image(&tmp);
    create(&host, "alpha");
    let err = host
        .create(&CreateRequest {
            name: "alpha".into(),
            image: "ubuntu".into(),
            vcpus: 1,
            mem_mib: 256,
            disk_gib: None,
        })
        .unwrap_err();
    assert!(err.message().contains("already exists"), "got: {err}");
}

#[test]
fn resize_is_refused_while_running() {
    let tmp = TempDir::new();
    let host = host_with_image(&tmp);
    create(&host, "alpha");
    host.start("alpha").unwrap();
    let err = host
        .resize(
            "alpha",
            &Resize {
                vcpus: Some(4),
                ..Resize::default()
            },
        )
        .unwrap_err();
    assert!(
        err.message().contains("stop it before resizing"),
        "got: {err}"
    );
    assert_eq!(
        host.show("alpha").unwrap().vcpus,
        2,
        "a refused resize must not change the record"
    );
}

#[test]
fn disk_shrink_is_refused_and_growth_resizes_the_filesystem() {
    let tmp = TempDir::new();
    let host = host_with_image(&tmp);
    create(&host, "alpha");
    host.resize(
        "alpha",
        &Resize {
            disk_gib: Some(4),
            ..Resize::default()
        },
    )
    .unwrap();
    let calls = host.sys().calls();
    assert!(
        calls
            .iter()
            .any(|c| c == "zfs set volsize=4G tank/machines/alpha"),
        "{calls:#?}"
    );
    assert!(
        calls
            .iter()
            .any(|c| c == "resize2fs /dev/zvol/tank/machines/alpha"),
        "{calls:#?}"
    );

    let err = host
        .resize(
            "alpha",
            &Resize {
                disk_gib: Some(3),
                ..Resize::default()
            },
        )
        .unwrap_err();
    assert!(err.message().contains("can only grow"), "got: {err}");
    assert_eq!(host.show("alpha").unwrap().disk_gib, 4);
}

#[test]
fn clone_of_a_running_machine_is_refused() {
    let tmp = TempDir::new();
    let host = host_with_image(&tmp);
    create(&host, "alpha");
    host.start("alpha").unwrap();
    let err = clone(&host, "alpha", "beta").unwrap_err();
    assert!(
        err.message().contains("stop it before cloning"),
        "got: {err}"
    );
    assert!(host.show("beta").is_err(), "no record may be left behind");
}

#[test]
fn clone_gets_its_own_identity_and_address() {
    let tmp = TempDir::new();
    let host = host_with_image(&tmp);
    create(&host, "alpha");
    let beta = clone(&host, "alpha", "beta").unwrap();
    let alpha = host.show("alpha").unwrap();

    assert_eq!(beta.cloned_from.as_deref(), Some("alpha"));
    assert_ne!(beta.slot, alpha.slot);
    let calls = host.sys().calls();
    assert!(
        calls
            .iter()
            .any(|c| c == "zfs clone tank/machines/alpha@clone-beta tank/machines/beta"),
        "{calls:#?}"
    );

    let layout = host.layout();
    let alpha_key = std::fs::read_to_string(layout.known_hosts("alpha")).unwrap();
    let beta_key = std::fs::read_to_string(layout.known_hosts("beta")).unwrap();
    assert!(
        beta_key.starts_with(&format!("{} ", beta.slot.guest_ip())),
        "{beta_key}"
    );
    assert_ne!(
        alpha_key.split_whitespace().nth(2),
        beta_key.split_whitespace().nth(2),
        "a clone must not reuse its source's SSH host key"
    );
}

#[test]
fn stop_kills_a_guest_that_ignores_poweroff() {
    let tmp = TempDir::new();
    let host = host_with_image(&tmp);
    create(&host, "alpha");
    host.start("alpha").unwrap();
    host.sys().set_guest_ignores_poweroff(true);
    assert_eq!(host.stop("alpha").unwrap(), StopOutcome::Forced);
    assert_eq!(
        host.show("alpha").unwrap().power,
        Power::Stopped {
            last_stop: Some(StopKind::Forced)
        }
    );
    assert!(
        host.sys()
            .calls()
            .iter()
            .any(|c| c.starts_with("kill -KILL"))
    );
}

#[test]
fn a_vanished_vmm_is_reconciled_as_crashed() {
    let tmp = TempDir::new();
    let host = host_with_image(&tmp);
    create(&host, "alpha");
    let Power::Running { pid } = host.start("alpha").unwrap().power else {
        panic!("start must record a running pid");
    };
    host.sys().kill_process(pid);
    assert_eq!(
        host.show("alpha").unwrap().power,
        Power::Stopped {
            last_stop: Some(StopKind::Crashed)
        }
    );
    host.start("alpha")
        .expect("a crashed machine must be startable again");
}

#[test]
fn failed_boot_kills_the_vmm_and_reports_stopped() {
    let tmp = TempDir::new();
    let host = host_with_image(&tmp);
    create(&host, "alpha");
    host.sys().set_boot_fails(true);
    let err = host.start("alpha").unwrap_err();
    assert!(err.message().contains("did not come up"), "got: {err}");
    assert_eq!(
        host.show("alpha").unwrap().power,
        Power::Stopped {
            last_stop: Some(StopKind::Forced)
        }
    );
    assert!(
        host.sys()
            .calls()
            .iter()
            .any(|c| c.starts_with("kill -KILL"))
    );
}

#[test]
fn deleting_a_running_machine_is_refused() {
    let tmp = TempDir::new();
    let host = host_with_image(&tmp);
    create(&host, "alpha");
    host.start("alpha").unwrap();
    let err = host.delete("alpha").unwrap_err();
    assert!(
        err.message().contains("stop it before deleting"),
        "got: {err}"
    );
    assert!(host.show("alpha").is_ok());
}

#[test]
fn deleting_a_clone_source_promotes_its_clones_first() {
    let tmp = TempDir::new();
    let host = host_with_image(&tmp);
    create(&host, "alpha");
    clone(&host, "alpha", "beta").unwrap();
    host.sys().fail_next(
        "zfs destroy -r tank/machines/alpha",
        "cannot destroy 'tank/machines/alpha': volume has dependent clones",
        1,
    );
    host.sys().set_output(
        "zfs list -H -t volume -o name,origin",
        "tank/images/ubuntu\t-\ntank/machines/alpha\ttank/images/ubuntu@base\ntank/machines/beta\ttank/machines/alpha@clone-beta\n",
    );
    host.delete("alpha").unwrap();

    let calls = host.sys().calls();
    let promote = calls
        .iter()
        .position(|c| c == "zfs promote tank/machines/beta");
    let destroys: Vec<usize> = calls
        .iter()
        .enumerate()
        .filter(|(_, c)| *c == "zfs destroy -r tank/machines/alpha")
        .map(|(i, _)| i)
        .collect();
    assert!(promote.is_some(), "{calls:#?}");
    assert_eq!(
        destroys.len(),
        2,
        "destroy is retried once after promotion: {calls:#?}"
    );
    assert!(promote.unwrap() < destroys[1]);
    assert!(host.show("alpha").is_err());
    assert!(
        host.show("beta").is_ok(),
        "the clone must survive its source's deletion"
    );
}

#[test]
fn names_follow_dns_label_rules() {
    for ok in ["a", "dev", "pr-1234", "a1-b2"] {
        assert!(
            names::validate("machine", ok).is_ok(),
            "{ok} should be valid"
        );
    }
    for bad in [
        "",
        "Dev",
        "1dev",
        "dev-",
        "dev_1",
        "dev.box",
        &"a".repeat(41),
    ] {
        assert!(
            names::validate("machine", bad).is_err(),
            "{bad:?} should be invalid"
        );
    }
}
