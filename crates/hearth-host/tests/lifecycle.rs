mod common;

use common::{TempDir, clone, create, first_start, host_with_image};
use hearth_host::firecracker::{BlockDiscard, GuestShutdown};
use hearth_host::host::{CreateRequest, Resize, RootfsSource, StopOutcome};
use hearth_host::model::{Power, StopKind};
use hearth_host::names;
use hearth_host::sys::Sys;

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
            cert_access: None,
            artifact: None,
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
            .any(|c| c == "guestfs grow /dev/zvol/tank/machines/alpha"),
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
        calls.iter().any(|c| c
            == "zfs clone -o volmode=dev -o compression=lz4 \
                    tank/machines/alpha@clone-beta tank/machines/beta"),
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
fn every_volume_hides_its_partitions_from_the_host() {
    let tmp = TempDir::new();
    let host = host_with_image(&tmp);
    create(&host, "alpha");
    clone(&host, "alpha", "beta").unwrap();
    let calls = host.sys().calls();
    let creates: Vec<&String> = calls
        .iter()
        .filter(|c| c.starts_with("zfs create -s -V"))
        .collect();
    let clones: Vec<&String> = calls
        .iter()
        .filter(|c| c.starts_with("zfs clone"))
        .collect();
    // The image, then a machine from it and a clone of that machine.
    assert_eq!((creates.len(), clones.len()), (1, 2), "{calls:#?}");
    for call in creates.iter().chain(&clones) {
        assert!(
            call.contains(" -o volmode=dev ") && call.contains(" -o compression=lz4 "),
            "a volume the host scans for partitions: {call}"
        );
    }
    assert!(
        creates[0].contains(" -o volblocksize=16K "),
        "{}",
        creates[0]
    );
}

#[test]
fn a_volume_made_before_the_options_catches_up_before_it_boots() {
    let tmp = TempDir::new();
    let host = host_with_image(&tmp);
    create(&host, "alpha");
    // ZFS's defaults, as on a volume created before the options existed.
    host.sys()
        .run(
            "zfs",
            &[
                "set",
                "volmode=default",
                "compression=off",
                "tank/machines/alpha",
            ],
        )
        .unwrap();
    host.sys().clear_calls();
    host.start("alpha").unwrap();
    let calls = host.sys().calls();
    let set = calls
        .iter()
        .position(|c| c == "zfs set volmode=dev compression=lz4 tank/machines/alpha");
    let boot = calls
        .iter()
        .position(|c| c.starts_with("spawn firecracker"));
    assert!(
        matches!((set, boot), (Some(set), Some(boot)) if set < boot),
        "an old volume must get the options before it boots: {calls:#?}"
    );

    // Once caught up, a start changes nothing.
    host.stop("alpha").unwrap();
    host.sys().clear_calls();
    host.start("alpha").unwrap();
    let calls = host.sys().calls();
    assert!(
        !calls.iter().any(|c| c.starts_with("zfs set")),
        "{calls:#?}"
    );
}

#[test]
fn the_written_vm_config_follows_the_hosts_discard_setting() {
    for discard in [BlockDiscard::Off, BlockDiscard::On] {
        let tmp = TempDir::new();
        let host = host_with_image(&tmp).with_block_discard(discard);
        create(&host, "alpha");
        host.start("alpha").unwrap();
        let vm: serde_json::Value =
            serde_json::from_slice(&std::fs::read(host.layout().vm_config("alpha")).unwrap())
                .unwrap();
        assert_eq!(
            vm["drives"][0].get("discard").cloned(),
            (discard == BlockDiscard::On).then_some(serde_json::Value::Bool(true)),
            "{discard:?}: {vm}"
        );
        assert_eq!(vm["entropy"], serde_json::json!({}));
    }
}

#[test]
fn stop_kills_a_guest_that_ignores_the_shutdown_request() {
    let tmp = TempDir::new();
    let host = host_with_image(&tmp);
    create(&host, "alpha");
    host.start("alpha").unwrap();
    host.sys().set_guest_ignores_shutdown(true);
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
fn ctrl_alt_del_stops_a_guest_whose_poweroff_leaves_the_vmm_running() {
    // Firecracker on x86_64: a guest poweroff halts the vCPUs and the VMM
    // runs on; the guest's ctrl-alt-del reboot resets the CPU and ends it.
    let tmp = TempDir::new();
    let host = host_with_image(&tmp).with_guest_shutdown(GuestShutdown::CtrlAltDel);
    create(&host, "alpha");
    host.start("alpha").unwrap();
    host.sys().set_vmm_exits_only_on(GuestShutdown::CtrlAltDel);
    host.sys().clear_calls();
    let outcome = host.stop("alpha").unwrap();
    let calls = host.sys().calls();
    assert_eq!(outcome, StopOutcome::Clean, "calls: {calls:?}");
    assert!(
        calls
            .iter()
            .any(|c| c.starts_with("firecracker-action SendCtrlAltDel ")
                && c.ends_with("/machines/alpha/api.sock")),
        "the action goes to alpha's API socket: {calls:?}"
    );
    assert!(
        !calls.iter().any(|c| c.starts_with("kill")),
        "a clean stop sends no signal: {calls:?}"
    );
}

#[test]
fn a_default_host_stops_its_own_architectures_guest_cleanly() {
    // The request that ends Firecracker on each architecture, as measured.
    let exits_on = if cfg!(target_arch = "x86_64") {
        GuestShutdown::CtrlAltDel
    } else {
        GuestShutdown::Poweroff
    };
    let tmp = TempDir::new();
    let host = host_with_image(&tmp);
    create(&host, "alpha");
    host.start("alpha").unwrap();
    host.sys().set_vmm_exits_only_on(exits_on);
    let outcome = host.stop("alpha").unwrap();
    assert_eq!(
        outcome,
        StopOutcome::Clean,
        "calls: {:?}",
        host.sys().calls()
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
fn deleting_waits_out_a_disk_briefly_held_by_a_replication_send() {
    let tmp = TempDir::new();
    let host = host_with_image(&tmp);
    create(&host, "alpha");
    host.sys().fail_next(
        "zfs destroy -r tank/machines/alpha",
        "cannot destroy snapshot tank/machines/alpha@hearth-repl-1: dataset is busy",
        3,
    );
    host.delete("alpha").unwrap();
    assert!(host.show("alpha").is_err());

    create(&host, "beta");
    host.sys().fail_next(
        "zfs destroy -r tank/machines/beta",
        "cannot destroy snapshot tank/machines/beta@hearth-repl-1: dataset is busy",
        u32::MAX,
    );
    let err = host.delete("beta").unwrap_err();
    assert!(
        err.message()
            .contains("replication may be reading its disk"),
        "got: {err}"
    );
    assert!(
        host.show("beta").is_ok(),
        "a refused delete keeps the machine"
    );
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

#[test]
fn identity_writes_never_follow_symlinks_out_of_the_guest_disk() {
    let tmp = TempDir::new();
    let host = host_with_image(&tmp);
    // A guest-controlled disk can hold absolute symlinks that point at the
    // the appliance; the trusted fixture worker must not follow them.
    let outside = tmp.0.join("host-side");
    std::fs::create_dir_all(outside.join("ssh")).unwrap();
    std::fs::write(outside.join("hosts"), "host file\n").unwrap();
    std::fs::write(outside.join("ssh/ssh_host_ed25519_key"), "host key\n").unwrap();
    let mnt = host.layout().mount_point("alpha");
    std::fs::create_dir_all(mnt.join("etc")).unwrap();
    std::fs::create_dir_all(mnt.join("root")).unwrap();
    std::os::unix::fs::symlink(outside.join("hosts"), mnt.join("etc/hosts")).unwrap();
    std::os::unix::fs::symlink(outside.join("ssh"), mnt.join("etc/ssh")).unwrap();
    std::os::unix::fs::symlink(&outside, mnt.join("root/.ssh")).unwrap();

    create(&host, "alpha");
    first_start(&host, "alpha");

    assert_eq!(
        std::fs::read_to_string(outside.join("hosts")).unwrap(),
        "host file\n"
    );
    assert_eq!(
        std::fs::read_to_string(outside.join("ssh/ssh_host_ed25519_key")).unwrap(),
        "host key\n",
        "a host key outside the disk was removed or replaced"
    );
    assert!(
        !outside.join("authorized_keys").exists(),
        "operator key was written outside the disk"
    );
    assert!(!outside.join("ssh/ssh_host_ed25519_key.pub").exists());
    let hosts = mnt.join("etc/hosts");
    assert!(
        !std::fs::symlink_metadata(&hosts)
            .unwrap()
            .file_type()
            .is_symlink()
    );
    assert!(std::fs::read_to_string(&hosts).unwrap().contains("alpha"));
    assert!(
        std::fs::read_to_string(mnt.join("root/.ssh/authorized_keys"))
            .unwrap()
            .contains("hearth")
    );
}

#[test]
fn identity_disk_updates_complete_in_the_isolated_helper_before_the_first_boot() {
    let tmp = TempDir::new();
    let host = host_with_image(&tmp);
    create(&host, "alpha");
    first_start(&host, "alpha");
    let calls = host.sys().calls();
    let apply = calls
        .iter()
        .position(|c| c == "guestfs personalize /dev/zvol/tank/machines/alpha")
        .expect("identity helper started");
    let complete = calls
        .iter()
        .position(|c| c == "guestfs complete /dev/zvol/tank/machines/alpha")
        .expect("identity helper finished");
    let spawn = calls
        .iter()
        .position(|c| c.starts_with("spawn firecracker"))
        .expect("booted");
    assert!(apply < complete && complete < spawn, "{calls:?}");
    assert!(
        !calls.iter().any(
            |c| ["mount ", "umount ", "e2fsck ", "resize2fs ", "unsquashfs "]
                .iter()
                .any(|prefix| c.starts_with(prefix))
        ),
        "no host interpretation of guest filesystems: {calls:?}"
    );
}

#[test]
fn ext4_import_copies_sparsely_and_grows_to_the_image_size() {
    let tmp = TempDir::new();
    let host = host_with_image(&tmp);
    let image = tmp.0.join("nixos.ext4");
    std::fs::write(&image, vec![0u8; 4096]).unwrap();
    host.sys()
        .fail_next("zfs list -H -o name tank/images/nixos", "does not exist", 1);
    host.sys().clear_calls();
    host.image_import(
        "nixos",
        "nixos",
        &tmp.0.join("vmlinux"),
        &RootfsSource::Ext4(image),
        4,
    )
    .unwrap();
    let calls = host.sys().calls();
    let dd = calls
        .iter()
        .position(|c| c.starts_with("dd "))
        .expect("dd ran");
    assert!(
        calls[dd].contains("of=/dev/zvol/tank/images/nixos") && calls[dd].contains("conv=sparse"),
        "{}",
        calls[dd]
    );
    let resize = calls
        .iter()
        .position(|c| c == "guestfs complete /dev/zvol/tank/images/nixos")
        .expect("filesystem grown");
    let snap = calls
        .iter()
        .position(|c| c == "zfs snapshot tank/images/nixos@base")
        .expect("snapshot");
    assert!(dd < resize && resize < snap, "{calls:#?}");
    assert!(!calls.iter().any(|c| c.starts_with("unsquashfs")));
}

#[test]
fn ext4_image_larger_than_the_volume_is_refused() {
    let tmp = TempDir::new();
    let host = host_with_image(&tmp);
    let image = tmp.0.join("big.ext4");
    let file = std::fs::File::create(&image).unwrap();
    file.set_len((1u64 << 30) + 1).unwrap(); // sparse, 1 GiB + 1 byte
    host.sys()
        .fail_next("zfs list -H -o name tank/images/big", "does not exist", 1);
    let err = host
        .image_import(
            "big",
            "nixos",
            &tmp.0.join("vmlinux"),
            &RootfsSource::Ext4(image),
            1,
        )
        .unwrap_err();
    assert!(err.message().contains("larger than"), "got: {err}");
    assert!(host.images().unwrap().iter().all(|i| i.name != "big"));
}
