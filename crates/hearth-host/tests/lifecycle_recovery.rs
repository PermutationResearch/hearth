mod common;

use std::fs;
use std::path::Path;
use std::time::{Duration, Instant};

use common::{TempDir, clone, create, host_with_image};
use hearth_host::host::{Resize, StopOutcome};
use hearth_host::model::Power;
use hearth_host::sys::{RealSys, Sys};

#[test]
fn unrecorded_vmm_is_adopted_before_another_writer_can_start() {
    let tmp = TempDir::new();
    let host = host_with_image(&tmp);
    create(&host, "alpha");
    let pid = host
        .sys()
        .spawn_firecracker(
            Path::new("firecracker"),
            &host.layout().api_socket("alpha"),
            &host.layout().vm_config("alpha"),
            &host.layout().serial_log("alpha"),
        )
        .unwrap();
    assert!(
        host.start("alpha").is_err(),
        "an orphan VMM must prevent a second launch"
    );
    assert_eq!(host.show("alpha").unwrap().power, Power::Running { pid });
    assert_eq!(host.stop("alpha").unwrap(), StopOutcome::Clean);
}

#[test]
fn multiple_unrecorded_vmm_writers_require_explicit_reconciliation() {
    let tmp = TempDir::new();
    let host = host_with_image(&tmp);
    create(&host, "alpha");
    for _ in 0..2 {
        host.sys()
            .spawn_firecracker(
                Path::new("firecracker"),
                &host.layout().api_socket("alpha"),
                &host.layout().vm_config("alpha"),
                &host.layout().serial_log("alpha"),
            )
            .unwrap();
    }
    assert!(
        host.show("alpha").is_err(),
        "duplicate writers must never be reported as stopped"
    );
    assert!(host.delete("alpha").is_err());
}

#[test]
fn incomplete_launch_without_observed_pid_does_not_authorize_disk_access() {
    let tmp = TempDir::new();
    let host = host_with_image(&tmp);
    create(&host, "alpha");
    fs::write(
        host.layout().machine_dir("alpha").join("launch-incomplete"),
        b"launch pending\n",
    )
    .unwrap();
    assert!(
        host.resize(
            "alpha",
            &Resize {
                disk_gib: Some(4),
                ..Resize::default()
            }
        )
        .is_err()
    );
    assert!(clone(&host, "alpha", "beta").is_err());
    assert!(host.delete("alpha").is_err());
    assert!(
        host.start("alpha")
            .expect("start proves quiescence")
            .is_running()
    );
}

#[test]
fn leftover_host_mount_blocks_boot_resize_clone_and_delete() {
    let tmp = TempDir::new();
    let host = host_with_image(&tmp);
    create(&host, "alpha");
    host.sys().set_output(
        "findmnt --noheadings --output TARGET --source /dev/zvol/tank/machines/alpha",
        "/other/mount\n",
    );
    assert!(
        host.start("alpha").is_err(),
        "host and guest may not mount the same disk"
    );
    assert!(
        host.resize(
            "alpha",
            &Resize {
                disk_gib: Some(4),
                ..Resize::default()
            }
        )
        .is_err()
    );
    assert!(clone(&host, "alpha", "beta").is_err());
    assert!(host.delete("alpha").is_err());
    assert_eq!(host.show("alpha").unwrap().disk_gib, 2);
}

#[test]
fn interrupted_growth_never_shrinks_the_actual_volume_from_stale_metadata() {
    let tmp = TempDir::new();
    let host = host_with_image(&tmp);
    create(&host, "alpha");
    host.sys().set_output(
        "zfs get -H -p -o value volsize tank/machines/alpha",
        "8589934592\n",
    );
    assert!(
        host.resize(
            "alpha",
            &Resize {
                disk_gib: Some(4),
                ..Resize::default()
            }
        )
        .is_err(),
        "a stale 2 GiB record must not allow reducing an actual 8 GiB volume"
    );
    assert_eq!(host.show("alpha").unwrap().disk_gib, 2);
    host.resize(
        "alpha",
        &Resize {
            disk_gib: Some(8),
            ..Resize::default()
        },
    )
    .unwrap();
    assert_eq!(
        host.show("alpha").unwrap().disk_gib,
        8,
        "matching-size retry must finish filesystem recovery"
    );
}

#[test]
fn clone_refuses_and_preserves_an_unrecorded_target_state_directory() {
    let tmp = TempDir::new();
    let host = host_with_image(&tmp);
    create(&host, "alpha");
    let target = host.layout().machine_dir("beta");
    fs::create_dir_all(&target).unwrap();
    fs::write(target.join("keep"), b"existing state").unwrap();
    assert!(
        clone(&host, "alpha", "beta").is_err(),
        "clone must exclusively reserve its state"
    );
    assert_eq!(fs::read(target.join("keep")).unwrap(), b"existing state");
}

#[test]
fn authenticated_command_cannot_outlive_its_overall_deadline() {
    let started = Instant::now();
    let result = RealSys.run_bounded("sh", &["-c", "sleep 1"], Duration::from_millis(30));
    assert!(
        result.is_err(),
        "a connected but unresponsive command must time out"
    );
    assert!(
        started.elapsed() < Duration::from_millis(500),
        "deadline only bounded connection, not execution"
    );
}

#[test]
fn interrupted_filesystem_growth_blocks_boot_until_repaired_at_actual_size() {
    let tmp = TempDir::new();
    let host = host_with_image(&tmp);
    create(&host, "alpha");
    host.sys()
        .fail_next("guestfs grow ", "scripted interrupted filesystem growth", 1);
    let resize = Resize {
        disk_gib: Some(8),
        ..Resize::default()
    };
    assert!(host.resize("alpha", &resize).is_err());
    assert!(
        host.start("alpha").is_err(),
        "an unfinished filesystem resize must not boot"
    );
    assert!(clone(&host, "alpha", "beta").is_err());
    assert!(host.layout().filesystem_incomplete().exists());
    assert!(
        host.layout()
            .machine_dir("alpha")
            .join("growth-incomplete")
            .exists()
    );
    assert!(
        host.resize("alpha", &resize).is_err(),
        "same-boot retry cannot assume the helper is gone"
    );
    assert!(
        host.reconcile_filesystem().is_err(),
        "same-boot reconciliation cannot establish writer absence"
    );
    host.sys().simulate_reboot();
    host.reconcile_filesystem()
        .expect("a new boot establishes helper absence");
    assert!(
        host.layout()
            .machine_dir("alpha")
            .join("growth-incomplete")
            .exists(),
        "reboot reconciliation must not pretend growth completed"
    );
    host.resize("alpha", &resize)
        .expect("retry same actual size must complete filesystem repair");
    host.start("alpha")
        .expect("repaired filesystem must be startable");
}

#[test]
fn failed_running_record_save_does_not_leave_an_unrecorded_live_writer() {
    let tmp = TempDir::new();
    let host = host_with_image(&tmp);
    create(&host, "alpha");
    let blocked = host.layout().machine_dir("alpha").join(".machine.json.tmp");
    fs::create_dir(&blocked).unwrap();
    assert!(host.start("alpha").is_err());
    fs::remove_dir(blocked).unwrap();
    let marker = host.layout().api_socket("alpha").display().to_string();
    assert!(
        !host.sys().process_alive(1001, &marker),
        "failed persistence must kill the newly spawned VMM"
    );
    host.stop("alpha")
        .expect("stop reconciles a quiescent interrupted launch");
    assert!(
        !host
            .layout()
            .machine_dir("alpha")
            .join("launch-incomplete")
            .exists()
    );
    assert!(host.start("alpha").unwrap().is_running());
}
