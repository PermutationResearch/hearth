mod common;
use common::*;
use hearth_host::host::{Resize, RootfsSource};
use hearth_host::sys::{RealSys, Sys};

#[test]
fn unconfigured_real_backend_fails_closed_even_with_unsafe_vmm_mode() {
    let tmp = TempDir::new();
    let host = hearth_host::host::Host::new(
        hearth_host::host::HostConfig {
            root: tmp.0.join("state"),
            pool: "never-access-zfs".into(),
            firecracker: "unused".into(),
            boot_timeout: std::time::Duration::from_secs(1),
            stop_timeout: std::time::Duration::from_secs(1),
        },
        RealSys,
    )
    .unsafe_direct_development();
    let err = host
        .image_import(
            "image",
            "ubuntu",
            &tmp.0.join("missing-kernel"),
            &RootfsSource::Squashfs(tmp.0.join("missing-source")),
            2,
        )
        .unwrap_err();
    assert!(
        err.to_string()
            .contains("isolated filesystem backend unconfigured"),
        "{err}"
    );
    assert!(!host.layout().images_dir().exists());
    assert!(RealSys.validate_filesystem(None).is_err());
}

#[test]
fn uncertain_helper_blocks_every_disk_writer_and_retains_evidence_after_reboot() {
    let tmp = TempDir::new();
    let host = host_with_image(&tmp);
    create(&host, "alpha");
    create(&host, "beta");
    host.sys().fail_next("guestfs grow", "uncertain helper", 1);
    assert!(
        host.resize(
            "alpha",
            &Resize {
                disk_gib: Some(4),
                ..Default::default()
            }
        )
        .is_err()
    );
    let marker = host.layout().filesystem_incomplete();
    let intent: serde_json::Value =
        serde_json::from_slice(&std::fs::read(&marker).unwrap()).unwrap();
    let workspace = std::path::PathBuf::from(intent["workspace"].as_str().unwrap());
    assert!(workspace.is_dir());
    host.sys().clear_calls();
    assert!(host.start("beta").is_err());
    assert!(host.delete("beta").is_err());
    assert!(
        host.resize(
            "beta",
            &Resize {
                disk_gib: Some(4),
                ..Default::default()
            }
        )
        .is_err()
    );
    assert!(clone(&host, "beta", "gamma").is_err());
    assert!(create_with(&host, "gamma", None).is_err());
    assert!(
        host.image_import(
            "new",
            "ubuntu",
            &tmp.0.join("kernel"),
            &RootfsSource::Squashfs(tmp.0.join("image")),
            2
        )
        .is_err()
    );
    assert!(
        !host
            .sys()
            .calls()
            .iter()
            .any(|c| c.starts_with("zfs destroy")
                || c.starts_with("zfs set")
                || c.starts_with("zfs clone")
                || c.starts_with("guestfs ")
                || c.starts_with("spawn "))
    );
    assert!(host.reconcile_filesystem().is_err());
    host.sys().simulate_reboot();
    host.reconcile_filesystem().unwrap();
    assert!(!marker.exists());
    assert!(
        workspace.is_dir(),
        "failed scratch remains evidence after recovery"
    );
    assert!(
        host.layout()
            .machine_dir("alpha")
            .join("growth-incomplete")
            .exists()
    );
    host.resize(
        "alpha",
        &Resize {
            disk_gib: Some(4),
            ..Default::default()
        },
    )
    .unwrap();
    assert!(
        !host
            .layout()
            .machine_dir("alpha")
            .join("growth-incomplete")
            .exists()
    );
}
