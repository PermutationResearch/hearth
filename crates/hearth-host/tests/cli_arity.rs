use std::fs;
use std::process::Command;
use std::sync::atomic::{AtomicUsize, Ordering};

static NEXT: AtomicUsize = AtomicUsize::new(0);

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
