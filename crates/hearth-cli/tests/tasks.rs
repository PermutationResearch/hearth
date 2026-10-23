//! `hearth task …` (docs/plans/tasks-surface.md TS-D7): each command's request
//! to the control plane and what it prints.
mod common;

use common::{Config, call};
use serde_json::{Value, json};

fn stdout(output: &std::process::Output) -> String {
    String::from_utf8(output.stdout.clone()).unwrap()
}

fn row(id: i64, state: &str, title: &str) -> Value {
    json!({"id": id, "state": state, "status": "open", "title": title, "unblocks": 0, "machine": "dev"})
}

#[test]
fn a_machines_list_can_keep_only_ready_tasks() {
    let (output, request) = call(
        &["task", "list", "acme/dev", "--ready"],
        json!([row(1, "ready", "build"), row(2, "blocked", "ship")]),
    );
    assert_eq!(
        request.line,
        "GET /api/v1/teams/acme/machines/dev/tasks HTTP/1.1"
    );
    let out = stdout(&output);
    assert!(out.contains("#1") && out.contains("build"), "{out}");
    assert!(!out.contains("ship"), "only ready tasks: {out}");
}

#[test]
fn a_teams_list_names_machines_and_says_when_it_was_cut() {
    let (output, request) = call(
        &["task", "list", "acme", "--ready"],
        json!({"tasks": [row(1, "ready", "build")], "truncated": true}),
    );
    assert_eq!(
        request.line,
        "GET /api/v1/teams/acme/tasks?state=ready HTTP/1.1"
    );
    let out = stdout(&output);
    assert!(out.contains("MACHINE") && out.contains("dev"), "{out}");
    let err = String::from_utf8(output.stderr).unwrap();
    assert!(err.contains("only the first 500"), "{err}");
}

#[test]
fn json_output_is_the_apis_rows() {
    let rows = json!([row(1, "ready", "build")]);
    let (output, _) = call(
        &["task", "list", "acme/dev", "--all", "--json"],
        rows.clone(),
    );
    let printed: Value = serde_json::from_str(&stdout(&output)).unwrap();
    assert_eq!(printed, rows);
}

#[test]
fn show_prints_the_history_with_names() {
    let (output, request) = call(
        &["task", "show", "acme/dev", "#7"],
        json!({
            "id": 7, "state": "done", "status": "done", "title": "rotate the key", "detail": "",
            "parent": null, "blocked_by": [{"id": 3, "status": "done"}], "unblocks": 0,
            "claimed_by": null, "claim_stale": false, "note": "rotated on ci",
            "events": [
                {"kind": "created", "at_unix": 1_800_000_000, "thread": null, "user": "u1", "user_name": "Alice", "detail": {}},
                {"kind": "closed", "at_unix": 1_800_000_060, "thread": null, "user": "u2", "user_name": "Bob", "detail": {"outcome": "done"}}
            ]
        }),
    );
    assert_eq!(
        request.line,
        "GET /api/v1/teams/acme/machines/dev/tasks/7 HTTP/1.1"
    );
    let out = stdout(&output);
    assert!(out.contains("#7 [done] rotate the key"), "{out}");
    assert!(out.contains("waits on: #3 (done)"), "{out}");
    assert!(
        out.contains("added by Alice") && out.contains("closed as done by Bob"),
        "{out}"
    );
}

#[test]
fn add_sends_what_the_task_waits_on_and_its_parent() {
    let (output, request) = call(
        &[
            "task",
            "add",
            "acme/dev",
            "deploy",
            "--detail",
            "to prod",
            "--blocked-by",
            "3, 4",
            "--parent",
            "2",
        ],
        json!({"id": 9, "state": "blocked"}),
    );
    assert_eq!(
        request.line,
        "POST /api/v1/teams/acme/machines/dev/tasks HTTP/1.1"
    );
    assert_eq!(
        request.body,
        json!({"title": "deploy", "detail": "to prod", "blocked_by": [3, 4], "parent": 2})
    );
    assert_eq!(stdout(&output), "#9\n");
}

#[test]
fn close_needs_done_or_dropped_and_sends_the_note() {
    let (_, request) = call(
        &[
            "task",
            "close",
            "acme/dev",
            "5",
            "dropped",
            "superseded by #6",
        ],
        Value::Null,
    );
    assert_eq!(
        request.line,
        "POST /api/v1/teams/acme/machines/dev/tasks/5/close HTTP/1.1"
    );
    assert_eq!(
        request.body,
        json!({"outcome": "dropped", "note": "superseded by #6"})
    );
    let refused =
        Config::new("http://127.0.0.1:9").run(&["task", "close", "acme/dev", "5", "maybe", "x"]);
    assert!(!refused.status.success());
    let err = String::from_utf8(refused.stderr).unwrap();
    assert!(
        err.contains("is not done or dropped"),
        "refused before any request: {err}"
    );
}

#[test]
fn release_and_start_name_the_tasks_machine() {
    let (output, request) = call(&["task", "release", "acme/dev", "2"], Value::Null);
    assert_eq!(
        request.line,
        "POST /api/v1/teams/acme/machines/dev/tasks/2/release HTTP/1.1"
    );
    assert_eq!(stdout(&output), "released #2\n");

    let (output, request) = call(
        &[
            "task",
            "start",
            "acme/ci",
            "1",
            "--mode",
            "auto",
            "--message",
            "go",
        ],
        json!({"id": "th9"}),
    );
    assert_eq!(
        request.line,
        "POST /api/v1/teams/acme/machines/ci/tasks/1/start HTTP/1.1"
    );
    assert_eq!(request.body, json!({"mode": "auto", "message": "go"}));
    assert_eq!(stdout(&output), "th9\n", "prints the thread id");
}

#[test]
fn a_hostile_title_is_shown_not_obeyed() {
    let (output, _) = call(
        &["task", "list", "acme/dev"],
        json!([row(1, "ready", "café\u{1b}]52;c;x\u{7}\u{9b}2J")]),
    );
    let out = stdout(&output);
    assert!(
        out.chars()
            .all(|c| !c.is_control() || matches!(c, '\n' | '\t')),
        "no active terminal control: {out:?}"
    );
    assert!(out.contains("café") && out.contains("\\u{1b}"), "{out:?}");
}
