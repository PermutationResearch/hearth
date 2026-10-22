//! `hearth eval`: each command's request, and what a run prints. A held-out
//! case is never printed: the server never sends one.
mod common;

use common::{call, call_status};
use serde_json::{Value, json};

fn file(name: &str, value: &Value) -> String {
    let path = std::env::temp_dir().join(format!("hearth-eval-{}-{name}", std::process::id()));
    std::fs::write(&path, value.to_string()).unwrap();
    path.to_string_lossy().into_owned()
}

#[test]
fn a_case_file_is_sent_as_written() {
    let case = json!({"name": "asks first", "thread": "00000000-0000-0000-0000-000000000001",
                      "turn": 7, "step": 0, "grader": {"next_action": "answer"},
                      "replies": {"pass": [], "fail": []}});
    let path = file("case.json", &case);
    let (output, request) = call(
        &["eval", "add", "acme", "core", &path],
        json!({"name": "core", "version": 2, "dev_cases": 1, "held_out_cases": 0}),
    );
    assert_eq!(
        request.line,
        "POST /api/v1/teams/acme/evals/core/cases HTTP/1.1"
    );
    assert_eq!(request.body, case);
    assert!(String::from_utf8_lossy(&output.stdout).contains("version 2"));
}

#[test]
fn a_run_names_its_mode_budget_candidate_model_and_repeats() {
    let candidate = json!({"system": "Be careful.", "tools": {"zoom": "Open a line."}});
    let path = file("candidate.json", &candidate);
    let (_, request) = call(
        &[
            "eval",
            "run",
            "acme",
            "core",
            "--mode",
            "improve",
            "--budget",
            "50000",
            "--candidate",
            &path,
            "--model",
            "judge",
            "--repeats",
            "2",
        ],
        json!({"id": "r1", "estimate_tokens": 900, "budget_tokens": 50000}),
    );
    assert_eq!(
        request.line,
        "POST /api/v1/teams/acme/evals/core/runs HTTP/1.1"
    );
    assert_eq!(
        request.body,
        json!({"mode": "improve", "budget_tokens": 50000, "candidate": candidate,
               "model": "judge", "repeats": 2})
    );
}

#[test]
fn a_run_without_a_mode_or_budget_is_refused_before_any_request() {
    let output = common::Config::new("http://127.0.0.1:9")
        .run(&["eval", "run", "acme", "core", "--budget", "5"]);
    assert!(!output.status.success());
    assert!(String::from_utf8_lossy(&output.stderr).contains("--mode"));
}

#[test]
fn a_verdict_query_escapes_its_digest_and_shows_the_counts() {
    let (output, request) = call(
        &[
            "eval",
            "verdict",
            "acme",
            "core",
            "--candidate",
            "sha256:ab&c",
            "--model",
            "judge",
        ],
        json!({"id": "r1", "state": "passed", "done": 12, "total": 12, "mode": "improve",
               "model": "judge", "candidate": "sha256:ab", "baseline": "sha256:cd", "dev": [],
               "verdict": {"pass": true, "reason": null, "mode": "improve", "held_out_cases": 2,
                           "baseline": 0, "replica": 0, "candidate": 4, "floor": 0,
                           "p_value": null, "must_pass_failures": 0}}),
    );
    assert_eq!(
        request.line,
        "GET /api/v1/teams/acme/evals/core/verdict?candidate=sha256%3Aab%26c&model=judge HTTP/1.1"
    );
    let printed = String::from_utf8_lossy(&output.stdout);
    assert!(
        printed.contains(
            "verdict: pass  held out 2 case(s): baseline 0, replica 0, candidate 4, floor 0"
        ),
        "{printed}"
    );
}

#[test]
fn no_verdict_that_holds_is_an_error() {
    let (output, _) = call_status(
        &[
            "eval",
            "verdict",
            "acme",
            "core",
            "--candidate",
            "sha256:x",
            "--model",
            "judge",
        ],
        404,
        json!({"error": "no verdict of suite core holds for that configuration and model"}),
    );
    assert!(!output.status.success());
}

#[test]
fn a_run_shows_dev_cases_and_reason_codes_without_terminal_controls() {
    let (output, request) = call(
        &["eval", "show", "acme", "core", "r1"],
        json!({"id": "r1", "state": "failed", "done": 3, "total": 3, "mode": "hold",
               "model": "judge", "candidate": "sha256:ab", "baseline": "sha256:ab",
               "dev": [{"case": "asks\u{1b}[2J first", "baseline": 1, "replica": 1, "candidate": 0,
                        "reasons": ["never.called:deploy"]}],
               "verdict": {"pass": false, "reason": "no_held_out_cases", "mode": "hold",
                           "held_out_cases": 0, "baseline": 0, "replica": 0, "candidate": 0,
                           "floor": 0, "p_value": null, "must_pass_failures": 0}}),
    );
    assert_eq!(
        request.line,
        "GET /api/v1/teams/acme/evals/core/runs/r1 HTTP/1.1"
    );
    let printed = String::from_utf8_lossy(&output.stdout);
    assert!(printed.contains("never.called:deploy"), "{printed}");
    assert!(
        printed.contains("verdict: fail (no_held_out_cases)"),
        "{printed}"
    );
    assert!(
        !printed.contains('\u{1b}'),
        "a case name cannot drive the terminal: {printed:?}"
    );
}

#[test]
fn a_verdict_is_saved_as_the_record_a_prompt_change_commits() {
    let path = std::env::temp_dir().join(format!("hearth-eval-{}-saved.json", std::process::id()));
    let shown = json!({"id": "r1", "state": "passed", "done": 3, "total": 3, "mode": "improve",
                       "model": "judge", "candidate": "sha256:bb", "baseline": "sha256:aa", "dev": [],
                       "verdict": {"pass": true, "reason": null, "mode": "improve", "held_out_cases": 1,
                                   "baseline": 0, "replica": 0, "candidate": 1, "floor": 0,
                                   "p_value": null, "must_pass_failures": 0}});
    let (output, _) = call(
        &[
            "eval",
            "verdict",
            "acme",
            "core",
            "--candidate",
            "sha256:bb",
            "--model",
            "judge",
            "--save",
            path.to_str().unwrap(),
        ],
        shown.clone(),
    );
    assert!(String::from_utf8_lossy(&output.stdout).contains("saved"));
    let saved: Value = serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
    assert_eq!(
        saved, shown,
        "the record is the run as the server reported it"
    );
    let _ = std::fs::remove_file(&path);
}
