#![cfg(target_os = "linux")]
use hearth_guest_session::{FilePin, RootConfig};
use std::path::PathBuf;
use uuid::Uuid;
fn config(state: &str, runtime: &str) -> RootConfig {
    let pin = FilePin {
        path: PathBuf::from("/usr/local/libexec/hearth-guest-launcher"),
        sha256: "ab".repeat(32),
    };
    RootConfig {
        machine: Uuid::from_u128(1),
        issuer_public_key: vec![0; 32],
        bootstrap: pin.clone(),
        systemd_run: pin.clone(),
        systemctl: pin.clone(),
        setpriv: pin,
        state_root: state.into(),
        runtime_root: runtime.into(),
        gateway_socket: PathBuf::from(runtime).join("gateway.sock"),
        artifacts: vec![],
    }
}
#[test]
fn canonical_protected_operator_pair_is_admitted() {
    config("/var/lib/hearth-provider", "/run/hearth-provider")
        .validate_layout()
        .expect("canonical root-owned daemon layout must be supported");
}
#[test]
fn matching_disposable_test_pair_is_preserved() {
    config(
        "/var/lib/hearth-provider-test-fixture",
        "/run/hearth-provider-test-fixture",
    )
    .validate_layout()
    .expect("unique test fixtures remain supported");
}
#[test]
fn cross_test_identity_is_refused() {
    assert!(
        config(
            "/var/lib/hearth-provider-test-a",
            "/run/hearth-provider-test-b"
        )
        .validate_layout()
        .is_err()
    );
}
#[test]
fn canonical_and_test_roots_cannot_be_mixed() {
    assert!(
        config("/var/lib/hearth-provider", "/run/hearth-provider-test-a")
            .validate_layout()
            .is_err()
    );
    assert!(
        config("/var/lib/hearth-provider-test-a", "/run/hearth-provider")
            .validate_layout()
            .is_err()
    );
}
#[test]
fn nested_test_prefix_is_not_an_authorized_layout() {
    assert!(
        config(
            "/var/lib/hearth-provider-test-a/nested",
            "/run/hearth-provider-test-a/nested"
        )
        .validate_layout()
        .is_err()
    );
}
#[test]
fn operator_pair_requires_exact_normalized_paths() {
    for (state, runtime) in [
        ("/var/lib/hearth-provider/", "/run/hearth-provider/"),
        ("/var/lib/hearth-provider/.", "/run/hearth-provider/."),
        ("/var/lib//hearth-provider", "/run//hearth-provider"),
        (
            "/var/lib/hearth-provider-test-",
            "/run/hearth-provider-test-",
        ),
    ] {
        assert!(
            config(state, runtime).validate_layout().is_err(),
            "{state} / {runtime}"
        );
    }
}
