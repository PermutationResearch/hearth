use hearth_ci_gate::{Refusal, decide};
use proptest::prelude::*;
use serde_json::json;

const REPO: i64 = 100;

fn event(extra: serde_json::Value) -> Vec<u8> {
    let mut base = json!({"repository": {"id": REPO, "private": true}});
    base.as_object_mut()
        .unwrap()
        .extend(extra.as_object().unwrap().clone());
    serde_json::to_vec(&base).unwrap()
}

fn pull_request(head: serde_json::Value) -> Vec<u8> {
    event(json!({"pull_request": {"head": {"repo": head}, "base": {"repo": {"id": REPO}}}}))
}

#[test]
fn allowed_events_from_this_private_repository_run() {
    for name in [
        "push",
        "workflow_dispatch",
        "schedule",
        "merge_group",
        "release",
    ] {
        assert_eq!(decide(name, &event(json!({})), REPO), Ok(()), "{name}");
    }
}

#[test]
fn a_same_repository_pull_request_runs() {
    let bytes = pull_request(json!({"id": REPO, "full_name": "acme/app"}));
    assert_eq!(decide("pull_request", &bytes, REPO), Ok(()));
}

#[test]
fn a_fork_pull_request_is_refused_and_named() {
    let bytes = pull_request(json!({"id": 200, "full_name": "mallory/app"}));
    assert_eq!(
        decide("pull_request", &bytes, REPO),
        Err(Refusal::ForkPullRequest("mallory/app".into()))
    );
}

#[test]
fn a_deleted_fork_is_refused() {
    let bytes = pull_request(serde_json::Value::Null);
    assert_eq!(
        decide("pull_request", &bytes, REPO),
        Err(Refusal::ForkPullRequest("a deleted fork".into()))
    );
}

#[test]
fn events_off_the_list_are_refused() {
    for name in [
        "pull_request_target",
        "pull_request_review",
        "issue_comment",
        "workflow_run",
        "",
    ] {
        assert_eq!(
            decide(name, &event(json!({})), REPO),
            Err(Refusal::EventNotAllowed(name.into())),
            "{name:?}"
        );
    }
}

#[test]
fn another_repository_is_refused() {
    assert_eq!(
        decide("push", &event(json!({})), 101),
        Err(Refusal::WrongRepository {
            expected: 101,
            found: Some(REPO)
        })
    );
}

#[test]
fn a_public_repository_or_an_unstated_one_is_refused() {
    for repository in [
        json!({"id": REPO, "private": false}),
        json!({"id": REPO}),
        json!({"id": REPO, "private": "true"}),
    ] {
        let bytes = serde_json::to_vec(&json!({"repository": repository})).unwrap();
        assert_eq!(decide("push", &bytes, REPO), Err(Refusal::NotPrivate));
    }
}

#[test]
fn an_event_file_that_is_not_one_object_is_refused() {
    let two = br#"{"repository":{"id":100,"private":true}}{"a":1}"#;
    let empty: &[u8] = b"";
    let array: &[u8] = b"[]";
    let garbage: &[u8] = b"garbage";
    for bytes in [two.as_slice(), empty, array, garbage] {
        assert_eq!(decide("push", bytes, REPO), Err(Refusal::UnreadableEvent));
    }
}

proptest! {
    #[test]
    fn any_bytes_are_answered_without_panicking(
        bytes in proptest::collection::vec(any::<u8>(), 0..512),
        name in ".{0,32}",
    ) {
        let _ = decide(&name, &bytes, REPO);
    }

    /// Whatever the head repository is, only this repository's own id runs.
    #[test]
    fn only_a_head_of_this_repository_runs(head in any::<i64>()) {
        let bytes = pull_request(json!({"id": head}));
        prop_assert_eq!(decide("pull_request", &bytes, REPO).is_ok(), head == REPO);
    }
}
