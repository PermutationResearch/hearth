//! The app CLI sends an explicitly scoped creation request.
mod common;
use common::{Config, call};
use serde_json::json;

#[test]
fn app_new_sends_the_name_team_and_journal_thread() {
    let (out, request) = call(
        &[
            "app", "new", "coffee", "--team", "acme", "--thread", "thread-1",
        ],
        json!({"id":"app-1","token":"fixture-token"}),
    );
    assert!(out.status.success());
    assert_eq!(request.line, "POST /api/v1/teams/acme/apps HTTP/1.1");
    assert_eq!(
        request.body,
        json!({"name":"coffee", "thread_id":"thread-1"})
    );
    assert!(
        String::from_utf8(out.stdout)
            .unwrap()
            .contains("fixture-token")
    );
}

#[test]
fn app_new_requires_an_explicit_thread() {
    let config = Config::new("http://127.0.0.1:1");
    let out = config.run(&["app", "new", "coffee", "--team", "acme"]);
    assert!(!out.status.success());
    assert!(String::from_utf8(out.stderr).unwrap().contains("--thread"));
}
