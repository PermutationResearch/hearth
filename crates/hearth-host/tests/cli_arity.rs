use std::fs;
use std::io::Write;
use std::process::Command;
use std::process::Stdio;
use std::sync::atomic::{AtomicUsize, Ordering};

static NEXT: AtomicUsize = AtomicUsize::new(0);

#[test]
fn fenced_snapshot_removal_requires_explicit_host_configuration() {
    let call = |enabled: bool| {
        let mut command = Command::new(env!("CARGO_BIN_EXE_hearth-host"));
        command.env("HEARTH_SCRIPT_SNAPSHOTS", "1").env(
            "HEARTH_SCRIPT_SNAPSHOT_REMOVAL",
            if enabled { "1" } else { "0" },
        );
        let mut child = command
            .arg("rpc")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        child.stdin.take().unwrap().write_all(br#"{"op":"script_snapshot_remove_fenced","sha256":"aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa","generation":0}"#).unwrap();
        let output = child.wait_with_output().unwrap();
        serde_json::from_slice::<serde_json::Value>(&output.stdout).unwrap()
    };
    assert!(
        call(false)["error"]
            .as_str()
            .unwrap()
            .contains("not enabled")
    );
    assert!(
        call(true)["error"]
            .as_str()
            .unwrap()
            .contains("generation must be positive")
    );
    let output = Command::new(env!("CARGO_BIN_EXE_hearth-host"))
        .env("HEARTH_SCRIPT_SNAPSHOTS", "0")
        .env("HEARTH_SCRIPT_SNAPSHOT_REMOVAL", "1")
        .arg("rpc")
        .output()
        .unwrap();
    assert!(!output.status.success());
    assert!(String::from_utf8_lossy(&output.stderr).contains("requires the snapshot store"));
}

#[test]
fn extra_positional_arguments_are_rejected_before_host_operations() {
    for args in [
        vec!["machine", "delete", "alpha", "beta"],
        vec!["machine", "clone", "alpha", "beta", "gamma"],
        vec!["image", "list", "extra"],
    ] {
        let root = std::env::temp_dir().join(format!(
            "hearth-cli-arity-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        let output = Command::new(env!("CARGO_BIN_EXE_hearth-host"))
            .arg("--root")
            .arg(&root)
            .args(&args)
            .output()
            .unwrap();
        assert!(!output.status.success(), "{args:?}");
        assert!(
            String::from_utf8_lossy(&output.stderr).contains("unexpected positional argument"),
            "{args:?}: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        assert!(!root.exists(), "{args:?} must not create host state");
        let _ = fs::remove_dir_all(root);
    }
}

#[test]
fn command_with_expected_arity_is_accepted() {
    let root = std::env::temp_dir().join(format!(
        "hearth-cli-arity-{}-{}",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::Relaxed)
    ));
    let output = Command::new(env!("CARGO_BIN_EXE_hearth-host"))
        .arg("--root")
        .arg(&root)
        .args(["image", "list"])
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let _ = fs::remove_dir_all(root);
}
