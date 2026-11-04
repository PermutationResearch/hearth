mod common;

use std::fs;
use std::path::PathBuf;
use std::time::Duration;

use common::{TempDir, create, host_with_image};
use hearth_host::host::{Host, HostConfig, Resize, StopOutcome};
use hearth_host::jail::JailConfig;
use hearth_host::model::Power;
use hearth_host::sys::{FakeSys, Sys};

fn config(tmp: &TempDir) -> HostConfig {
    HostConfig {
        root: tmp.0.join("state"),
        pool: "tank".into(),
        firecracker: "/usr/bin/firecracker".into(),
        boot_timeout: Duration::from_secs(1),
        stop_timeout: Duration::from_millis(30),
    }
}

fn jail(tmp: &TempDir) -> JailConfig {
    JailConfig {
        jailer: "/usr/bin/jailer".into(),
        base: tmp.0.join("jails"),
        uid_base: 100_000,
        gid_base: 200_000,
        cgroup_parent: "hearth".into(),
        memory_overhead_mib: 256,
        pids_max: 128,
    }
}

fn setup(tmp: &TempDir) -> Host<FakeSys> {
    let initial = host_with_image(tmp);
    create(&initial, "alpha");
    Host::new(config(tmp), FakeSys::new()).with_jailer(jail(tmp))
}

#[test]
fn default_launch_requires_explicit_reserved_jailer_identities() {
    let tmp = TempDir::new();
    let initial = host_with_image(&tmp);
    create(&initial, "alpha");
    let host = Host::new(config(&tmp), FakeSys::new());
    assert!(
        host.start("alpha").is_err(),
        "default launch must not run a root VMM without configured jailer identities"
    );
    assert!(!host.show("alpha").unwrap().is_running());
}

#[test]
fn invalid_jailer_environment_never_falls_back_to_unjailed_launch() {
    let tmp = TempDir::new();
    let host = setup(&tmp);
    host.sys().fail_next(
        "jail-validate",
        "mismatched binaries or missing delegation",
        1,
    );
    assert!(host.start("alpha").is_err());
    assert!(!host.show("alpha").unwrap().is_running());
    assert!(
        !jail(&tmp)
            .entry(&PathBuf::from("/usr/bin/firecracker"), "alpha")
            .unwrap()
            .exists()
    );
}

#[test]
fn jailed_launch_stages_only_local_resources_and_drops_to_its_slot_identity() {
    let tmp = TempDir::new();
    let host = setup(&tmp);
    let machine = host.start("alpha").unwrap();
    let cfg = jail(&tmp);
    let entry = cfg
        .entry(&PathBuf::from("/usr/bin/firecracker"), "alpha")
        .unwrap();
    let root = entry.join("root");
    let vm: serde_json::Value =
        serde_json::from_slice(&fs::read(root.join("vm.json")).unwrap()).unwrap();
    assert_eq!(vm["boot-source"]["kernel_image_path"], "/kernel");
    assert_eq!(vm["drives"][0]["path_on_host"], "/rootfs");
    // Discard is off unless the host turns it on, and virtio-rng is always on.
    assert!(vm["drives"][0].get("discard").is_none(), "{vm}");
    assert_eq!(vm["entropy"], serde_json::json!({}));
    assert_eq!(fs::read(root.join("kernel")).unwrap(), b"kernel");
    assert!(root.join("rootfs").is_file());
    let calls = host.sys().calls();
    let launch = calls
        .iter()
        .find(|line| line.starts_with("jailer --id alpha "))
        .expect("jailed exec");
    let (uid, gid) = cfg.identity(machine.slot).unwrap();
    assert!(launch.contains(&format!("--uid {uid} --gid {gid}")));
    assert!(launch.contains("--cgroup-version 2 --parent-cgroup hearth"));
    assert!(launch.contains(
        "--cgroup memory.max=805306368 --cgroup memory.swap.max=0 --cgroup pids.max=128"
    ));
    assert!(
        !launch.contains("--daemonize") && !launch.contains("--new-pid-ns"),
        "PID ownership must survive exec"
    );
    assert!(launch.contains(&format!(
        "--api-sock {}",
        host.layout().api_socket("alpha").display()
    )));
    assert!(
        calls.iter().any(|line| line
            == &format!(
                "ip tuntap add dev {} mode tap user {uid}",
                machine.slot.tap()
            )),
        "TAP must be owned by jailed UID"
    );
    assert_eq!(host.stop("alpha").unwrap(), StopOutcome::Clean);
    assert!(
        !entry.exists(),
        "confirmed stop must remove owned jail resources"
    );
}

#[test]
fn staging_failure_is_retryable_without_any_unjailed_execution() {
    let tmp = TempDir::new();
    let host = setup(&tmp);
    host.sys()
        .fail_next("jail-device", "scripted device staging denial", 1);
    assert!(host.start("alpha").is_err());
    assert!(!host.show("alpha").unwrap().is_running());
    host.start("alpha")
        .expect("owned partial staging must be safely replaceable");
}

#[test]
fn failed_jailed_exec_has_no_direct_fallback_and_cleans_owned_staging() {
    let tmp = TempDir::new();
    let host = setup(&tmp);
    host.sys()
        .fail_next("jailer --id", "scripted exec denial", 1);
    assert!(
        host.start("alpha").is_err(),
        "jailer failure must not invoke direct Firecracker"
    );
    assert!(!host.show("alpha").unwrap().is_running());
    assert!(
        !jail(&tmp)
            .entry(&PathBuf::from("/usr/bin/firecracker"), "alpha")
            .unwrap()
            .exists()
    );
    host.start("alpha")
        .expect("retry proves launch quiescence before starting");
}

#[test]
fn descendants_or_mount_uncertainty_prevent_recursive_jail_cleanup() {
    let tmp = TempDir::new();
    let host = setup(&tmp);
    let Power::Running { pid } = host.start("alpha").unwrap().power else {
        panic!("VMM expected");
    };
    host.sys().kill_process(pid);
    host.sys().fail_next(
        "jail-quiescent",
        "remaining cgroup processes or host mount",
        1,
    );
    assert!(
        host.show("alpha").is_err(),
        "VMM disappearance does not prove jail descendants stopped"
    );
    let entry = jail(&tmp)
        .entry(&PathBuf::from("/usr/bin/firecracker"), "alpha")
        .unwrap();
    assert!(entry.exists());
    assert!(host.show("alpha").unwrap().power != Power::Running { pid });
    assert!(!entry.exists());
}

#[test]
fn unknown_existing_jail_is_preserved_instead_of_adopted_or_removed() {
    let tmp = TempDir::new();
    let host = setup(&tmp);
    let entry = jail(&tmp)
        .entry(&PathBuf::from("/usr/bin/firecracker"), "alpha")
        .unwrap();
    fs::create_dir_all(&entry).unwrap();
    fs::write(entry.join("keep"), b"unowned state").unwrap();
    assert!(host.start("alpha").is_err());
    assert_eq!(fs::read(entry.join("keep")).unwrap(), b"unowned state");
    assert!(
        host.resize("alpha", &Resize::default()).is_ok(),
        "an unused root directory must not imply an active writer"
    );
}

#[test]
fn jail_configuration_rejects_root_ranges_traversal_overflow_and_unbounded_limits() {
    let tmp = TempDir::new();
    let firecracker = PathBuf::from("/usr/bin/firecracker");
    let valid = jail(&tmp);
    assert!(valid.validate(&firecracker).is_ok());
    for field in ["uid", "gid", "overflow", "parent", "base", "pids", "memory"] {
        let mut bad = valid.clone();
        match field {
            "uid" => bad.uid_base = 0,
            "gid" => bad.gid_base = 0,
            "overflow" => bad.uid_base = u32::MAX,
            "parent" => bad.cgroup_parent = "../outside".into(),
            "base" => bad.base = "/safe/../outside".into(),
            "pids" => bad.pids_max = 0,
            "memory" => bad.memory_overhead_mib = 0,
            _ => unreachable!(),
        }
        assert!(
            bad.validate(&firecracker).is_err(),
            "invalid {field} was accepted"
        );
    }
}

#[test]
fn production_jailer_discards_guest_serial_output_and_exposes_joinable_completion() {
    use hearth_host::jail::JailedLaunch;
    use hearth_host::sys::RealSys;
    use std::os::unix::fs::PermissionsExt;

    let tmp = TempDir::new();
    // Owned, finite executable fixture; no jailer privileges or VM involved.
    let binary = tmp.0.join("jailer-fixture");
    fs::write(
        &binary,
        "#!/bin/sh\nprintf 'guest serial output'\nprintf 'guest serial error' >&2\n",
    )
    .unwrap();
    fs::set_permissions(&binary, fs::Permissions::from_mode(0o700)).unwrap();
    let mut cfg = jail(&tmp);
    cfg.jailer = binary;
    let launch = JailedLaunch {
        jail: cfg,
        firecracker: "/usr/bin/firecracker".into(),
        id: "alpha".into(),
        uid: 100_001,
        gid: 200_001,
        memory_bytes: 805_306_368,
        api_socket: tmp.0.join("api.sock"),
    };
    let legacy_log = tmp.0.join("serial.log");
    let child = RealSys.spawn_jailed_owned(&launch, &legacy_log).unwrap();
    let output = child.wait_with_output().unwrap();
    assert!(output.status.success());
    assert!(
        !legacy_log.exists(),
        "jailed launch must not open the unbounded legacy serial log"
    );
    assert!(
        output.stdout.is_empty() && output.stderr.is_empty(),
        "guest-controlled serial output must be discarded before it can grow host storage"
    );
}

#[test]
fn a_jailed_machine_has_its_vsock_socket_inside_its_jail_root() {
    let tmp = TempDir::new();
    let host = setup(&tmp);
    host.start("alpha").unwrap();
    let entry = jail(&tmp)
        .entry(&PathBuf::from("/usr/bin/firecracker"), "alpha")
        .unwrap();
    let inside = host.layout().vsock_socket("alpha");
    // Firecracker, chrooted, opens the same absolute path inside the root.
    let vm: serde_json::Value =
        serde_json::from_str(&fs::read_to_string(entry.join("root/vm.json")).unwrap()).unwrap();
    assert_eq!(vm["vsock"]["uds_path"], inside.display().to_string());
    assert_eq!(
        host.vsock_socket("alpha").unwrap(),
        entry.join("root").join(inside.strip_prefix("/").unwrap())
    );
}

#[test]
fn interrupted_launch_reconciles_only_after_every_writer_is_quiescent() {
    use std::panic::{AssertUnwindSafe, catch_unwind};
    for step in ["launch-intent", "launch-network-ready", "launch-spawned"] {
        let tmp = TempDir::new();
        let host = setup(&tmp);
        host.sys().crash_at(step);
        assert!(catch_unwind(AssertUnwindSafe(|| host.start("alpha"))).is_err());
        let marker = host.layout().machine_dir("alpha").join("launch-incomplete");
        assert!(marker.exists());
        if step == "launch-spawned" {
            assert!(host.start("alpha").is_err());
            assert!(host.reconcile_launch("alpha").is_err());
            assert!(marker.exists(), "a live writer keeps launch intent");
            host.sys().kill_process(1001);
        }
        assert!(host.start("alpha").unwrap().is_running());
        assert!(!marker.exists());
    }
}

#[test]
fn launch_reconcile_refuses_mount_cgroup_network_and_duplicate_writer_uncertainty() {
    for obstruction in ["mount", "cgroup", "network", "duplicate"] {
        let tmp = TempDir::new();
        let host = setup(&tmp);
        let marker = host.layout().machine_dir("alpha").join("launch-incomplete");
        fs::write(&marker, b"interrupted launch\n").unwrap();
        match obstruction {
            "mount" => host
                .sys()
                .set_output("findmnt --noheadings --output TARGET --source", "/active\n"),
            "cgroup" => host
                .sys()
                .fail_next("jail-quiescent", "populated cgroup", 1),
            "network" => host
                .sys()
                .fail_next("ip -j link show", "cannot inventory network", 1),
            "duplicate" => {
                for _ in 0..2 {
                    host.sys()
                        .spawn_firecracker(
                            &PathBuf::from("firecracker"),
                            &host.layout().api_socket("alpha"),
                            &host.layout().vm_config("alpha"),
                            &host.layout().serial_log("alpha"),
                        )
                        .unwrap();
                }
            }
            _ => unreachable!(),
        }
        assert!(host.reconcile_launch("alpha").is_err(), "{obstruction}");
        assert!(marker.exists());
        if obstruction == "mount" {
            assert!(
                host.stop("alpha").is_err(),
                "stop must not bypass a mounted disk"
            );
            assert!(marker.exists());
        }
        if matches!(obstruction, "mount" | "duplicate") {
            assert!(host.start("alpha").is_err());
            assert!(marker.exists());
        }
    }
}

#[test]
fn rpc_can_reconcile_a_quiescent_interrupted_launch_after_reboot() {
    use std::panic::{AssertUnwindSafe, catch_unwind};
    let tmp = TempDir::new();
    let host = setup(&tmp);
    host.sys().crash_at("launch-spawned");
    assert!(catch_unwind(AssertUnwindSafe(|| host.start("alpha"))).is_err());
    host.sys().kill_process(1001);
    host.sys().simulate_reboot();
    let reply: serde_json::Value = serde_json::from_str(&hearth_host::rpc::handle_json(
        &host,
        r#"{"op":"reconcile_launch","name":"alpha"}"#,
    ))
    .unwrap();
    assert_eq!(reply["ok"], true);
    assert!(
        !host
            .layout()
            .machine_dir("alpha")
            .join("launch-incomplete")
            .exists()
    );
    assert!(host.start("alpha").unwrap().is_running());
}
