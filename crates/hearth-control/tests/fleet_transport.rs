//! Transport outcomes preserve remote uncertainty across Hearth's public seam.
use hearth_control::fleet::agentbox_io::WorkerOutput;
use hearth_control::fleet::transport::command_output;

fn worker(status: Option<i32>, uncertain: bool, truncated: bool) -> WorkerOutput {
    WorkerOutput {
        exit_code: status,
        stdout: vec![0, 255, b'\n'],
        stderr: b"worker evidence".to_vec(),
        uncertain,
        truncated,
    }
}
#[test]
fn a_completed_command_preserves_binary_output_without_claiming_cleanup() {
    let output = command_output(worker(Some(0), false, false), false, false);
    assert_eq!(output.status, Some(0));
    assert_eq!(output.stdout, vec![0, 255, b'\n']);
    assert!(!output.completion_uncertain());
    assert!(!output.cleanup_confirmed);
    assert!(
        !output.group_started,
        "CLI transport supplies no authenticated process-group evidence"
    );
}
#[test]
fn an_uncertain_worker_cannot_become_a_successful_machine_call() {
    let output = command_output(worker(Some(0), true, false), false, false);
    assert_eq!(output.status, None);
    assert!(output.completion_uncertain());
    assert!(!output.cleanup_confirmed);
}
#[test]
fn truncated_evidence_cannot_commit_success() {
    let output = command_output(worker(Some(0), false, true), false, false);
    assert_eq!(output.status, None);
    assert!(output.dropped > 0);
    assert!(output.completion_uncertain());
}
#[test]
fn cancellation_and_timeout_remain_visible_even_after_a_zero_exit() {
    let output = command_output(worker(Some(0), false, false), true, true);
    assert_eq!(output.status, None);
    assert!(output.cancelled);
    assert!(output.timed_out);
    assert!(output.completion_uncertain());
    assert!(!output.cleanup_confirmed);
}
#[test]
fn a_connection_failure_exit_is_uncertain_without_process_group_evidence() {
    let output = command_output(worker(Some(255), false, false), false, false);
    assert_eq!(output.status, None);
    assert!(output.completion_uncertain());
}
