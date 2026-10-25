//! Fleet commands exercise the public CLI and its authenticated HTTP requests.
mod common;
use common::{Config, call};
use serde_json::{Value, json};
const THREAD: &str = "11111111-1111-4111-8111-111111111111";
const FLEET: &str = "22222222-2222-4222-8222-222222222222";
fn view(state: &str) -> Value {
    json!({"id":FLEET,"coordinator":THREAD,"state":state,"repo":"/home/alice/repo","target_ref":"refs/heads/main","items":[{"task_id":7,"state":"uncertain","attempts":[{"epoch":1,"state":"uncertain","proposal_head":"aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa","environment":{"resource_id":"worker-1","state":"uncertain"},"integration":{"state":"preparing"},"error":"lost worker reply"}]}]})
}
fn out(output: &std::process::Output) -> String {
    String::from_utf8(output.stdout.clone()).unwrap()
}
#[test]
fn fleet_list_json_is_the_actual_api_projection() {
    let rows = json!([view("active")]);
    let (output, request) = call(&["fleet", "list", THREAD, "--json"], rows.clone());
    assert_eq!(
        request.line,
        format!("GET /api/v1/threads/{THREAD}/fleets HTTP/1.1")
    );
    assert_eq!(serde_json::from_str::<Value>(&out(&output)).unwrap(), rows);
}
#[test]
fn fleet_show_preserves_worker_and_uncertainty_states() {
    let (output, request) = call(&["fleet", "show", FLEET], view("active"));
    assert_eq!(request.line, format!("GET /api/v1/fleets/{FLEET} HTTP/1.1"));
    let text = out(&output);
    for wanted in [
        FLEET,
        "active",
        "#7",
        "uncertain",
        "worker-1",
        "lost worker reply",
    ] {
        assert!(text.contains(wanted), "missing {wanted}: {text}");
    }
}
#[test]
fn fleet_create_sends_explicit_checks_and_limits() {
    let (output, request) = call(
        &[
            "fleet",
            "create",
            THREAD,
            "--repo",
            "/home/alice/repo",
            "--target",
            "refs/heads/main",
            "--verify",
            "npm test",
            "--parallel",
            "3",
            "--attempts",
            "4",
            "--timeout",
            "90",
        ],
        view("active"),
    );
    assert_eq!(request.line, "POST /api/v1/fleets HTTP/1.1");
    assert_eq!(
        request.body,
        json!({"coordinator":THREAD,"repo":"/home/alice/repo","target_ref":"refs/heads/main","verify":["npm test"],"max_parallel":3,"max_attempts":4,"timeout_secs":90})
    );
    assert!(out(&output).contains(FLEET));
}
#[test]
fn fleet_enqueue_normalizes_and_deduplicates_declared_scope() {
    let (_, request) = call(
        &[
            "fleet",
            "enqueue",
            FLEET,
            "7",
            "--paths",
            "./src/a.rs,src/b.rs/,./src/a.rs",
        ],
        view("active"),
    );
    assert_eq!(
        request.line,
        format!("POST /api/v1/fleets/{FLEET}/items HTTP/1.1")
    );
    assert_eq!(
        request.body,
        json!({"task":7,"paths":["src/a.rs","src/b.rs"]})
    );
}
#[test]
fn cancellation_prints_the_returned_state_without_claiming_cleanup() {
    let (output, request) = call(&["fleet", "cancel", FLEET], view("cancelled"));
    assert_eq!(
        request.line,
        format!("POST /api/v1/fleets/{FLEET}/cancel HTTP/1.1")
    );
    let text = out(&output);
    assert!(text.contains("cancelled"), "{text}");
    assert!(text.contains("uncertain"), "{text}");
    assert!(!text.contains("cleanup complete"), "{text}");
}
#[test]
fn invalid_fleet_specifications_fail_before_network_dispatch() {
    let config = Config::new("http://127.0.0.1:1");
    let cases: Vec<(Vec<&str>, &str)> = vec![
        (
            vec![
                "fleet",
                "create",
                THREAD,
                "--repo",
                "relative",
                "--target",
                "refs/heads/main",
                "--verify",
                "true",
            ],
            "repository",
        ),
        (
            vec![
                "fleet", "create", THREAD, "--repo", "/repo", "--target", "main", "--verify",
                "true",
            ],
            "target",
        ),
        (
            vec![
                "fleet",
                "create",
                THREAD,
                "--repo",
                "/repo",
                "--target",
                "refs/heads/main",
                "--verify",
                "true",
                "--parallel",
                "5",
            ],
            "parallel",
        ),
        (
            vec!["fleet", "enqueue", FLEET, "0", "--paths", "src"],
            "task",
        ),
        (
            vec!["fleet", "enqueue", FLEET, "7", "--paths", "../private"],
            "scope",
        ),
        (vec!["fleet", "show", "not-a-uuid"], "UUID"),
    ];
    for (args, expected) in cases {
        let output = config.run(&args);
        assert!(!output.status.success(), "{args:?}");
        let error = String::from_utf8_lossy(&output.stderr);
        assert!(error.contains(expected), "{args:?}: {error}");
        assert!(
            !error.contains("127.0.0.1:1"),
            "must validate before networking: {error}"
        );
    }
}

#[test]
fn fleet_completion_requests_server_sealing_and_prints_the_returned_state() {
    let (output, request) = call(&["fleet", "complete", FLEET], view("completed"));
    assert_eq!(
        request.line,
        format!("POST /api/v1/fleets/{FLEET}/complete HTTP/1.1")
    );
    assert!(out(&output).contains("completed"));
}

const ATTEMPT: &str = "33333333-3333-4333-8333-333333333333";
#[test]
fn retention_authorization_requires_explicit_discard_acknowledgement_before_network() {
    let config = Config::new("http://127.0.0.1:1");
    let output = config.run(&[
        "fleet",
        "retain",
        FLEET,
        ATTEMPT,
        "--resource",
        "worker-1",
        "--hours",
        "24",
    ]);
    let error = String::from_utf8_lossy(&output.stderr);
    assert!(!output.status.success());
    assert!(error.contains("--discard-uncollected-changes"), "{error}");
    assert!(
        !error.contains("127.0.0.1:1"),
        "validate before networking: {error}"
    );
}
#[test]
fn retention_authorization_validates_identity_and_hour_bounds_before_network() {
    let config = Config::new("http://127.0.0.1:1");
    for (attempt, resource, hours, expected) in [
        (ATTEMPT, "worker-1", "0", "hours"),
        (ATTEMPT, "worker-1", "169", "hours"),
        ("not-an-attempt", "worker-1", "24", "UUID"),
        (ATTEMPT, "bad/worker", "24", "resource"),
    ] {
        let output = config.run(&[
            "fleet",
            "retain",
            FLEET,
            attempt,
            "--resource",
            resource,
            "--hours",
            hours,
            "--discard-uncollected-changes",
        ]);
        let error = String::from_utf8_lossy(&output.stderr);
        assert!(!output.status.success());
        assert!(error.contains(expected), "{error}");
        assert!(
            !error.contains("127.0.0.1:1"),
            "validate before networking: {error}"
        );
    }
}
#[test]
fn retention_authorization_sends_exact_owner_acknowledgement_and_prints_server_evidence() {
    let mut projected = view("cancelled");
    projected["items"][0]["attempts"][0]["retention"] = json!({"operation_id":"retire-1","delete_after":"2026-10-26T12:00:00Z","retain_hours":36,"receipt":null});
    let (output, request) = call(
        &[
            "fleet",
            "retain",
            FLEET,
            ATTEMPT,
            "--resource",
            "worker-1",
            "--hours",
            "36",
            "--discard-uncollected-changes",
        ],
        projected,
    );
    assert_eq!(
        request.line,
        format!("POST /api/v1/fleets/{FLEET}/attempts/{ATTEMPT}/retention HTTP/1.1")
    );
    assert_eq!(
        request.body,
        json!({"resource":"worker-1","retain_hours":36,"acknowledge_discard":true})
    );
    let text = out(&output);
    assert!(text.contains("retire-1"), "{text}");
    assert!(text.contains("2026-10-26T12:00:00Z"), "{text}");
    assert!(text.contains("retirement pending"), "{text}");
}
