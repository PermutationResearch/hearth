//! Native command evidence remains intact across the fleet's public transport seam.
use hearth_control::fleet::transport::{HeartboxIoConfig, command_output};
use hearth_control::sshexec::Output;
fn complete() -> Output {
    Output {
        status: Some(0),
        stdout: vec![0, 255, b'\n'],
        stderr: b"worker evidence".to_vec(),
        group_started: true,
        cleanup_confirmed: true,
        ..Output::default()
    }
}
#[test]
fn completed_native_command_preserves_binary_output_and_authenticated_group_evidence() {
    let output = command_output(complete(), false, false);
    assert_eq!(output.status, Some(0));
    assert_eq!(output.stdout, vec![0, 255, b'\n']);
    assert!(output.group_started);
    assert!(output.cleanup_confirmed);
    assert!(!output.completion_uncertain());
}
#[test]
fn uncertain_native_completion_cannot_become_success() {
    let output = command_output(
        Output {
            status: None,
            ..complete()
        },
        false,
        false,
    );
    assert_eq!(output.status, None);
    assert!(output.completion_uncertain());
}
#[test]
fn truncated_evidence_cannot_commit_success() {
    let output = command_output(
        Output {
            dropped: 1,
            ..complete()
        },
        false,
        false,
    );
    assert_eq!(output.status, None);
    assert!(output.completion_uncertain());
}
#[test]
fn cancellation_and_timeout_remain_visible_after_zero_exit() {
    let output = command_output(complete(), true, true);
    assert_eq!(output.status, None);
    assert!(output.cancelled && output.timed_out);
}
#[test]
fn native_ssh_connection_failure_remains_uncertain() {
    let output = command_output(
        Output {
            status: Some(255),
            group_started: false,
            cleanup_confirmed: false,
            ..Output::default()
        },
        false,
        false,
    );
    assert!(output.completion_uncertain());
    assert!(!output.cleanup_confirmed);
}
#[test]
fn worker_execution_refuses_root_identity_and_unbounded_io() {
    let mut config = HeartboxIoConfig {
        login: "alice".into(),
        expected_uid: 2000,
        worker_home: "/home/alice".into(),
        workdir: "/home/alice/work".into(),
        timeout_secs: 120,
        max_output_bytes: 4 * 1024 * 1024,
    };
    assert!(config.validate().is_ok());
    config.expected_uid = 0;
    assert!(config.validate().is_err());
    config.expected_uid = 2000;
    config.max_output_bytes = usize::MAX;
    assert!(config.validate().is_err());
}
