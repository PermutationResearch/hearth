//! An edit's `tool.result` in the journal carries the file it changed and
//! its SHA-256 before and after, as the machine read them. Before a thread's
//! verify command runs, those hashes are checked against the machine: the
//! check runs on the tree the turn wrote, or not at all. Real thread
//! runner, PostgreSQL and SSH tools; model replies are scripted.
use crate::common;

use std::time::Duration;

use common::agent::world;
use hearth_control::tools::sha256_hex;
use hearth_testmodel::Reply;
use serde_json::json;

#[tokio::test]
async fn an_edit_is_journaled_with_the_file_before_and_after() {
    let w = world(
        vec![
            Reply::tool(
                "edit-1",
                "edit_file",
                json!({"path": "plan.md", "old": "draft", "new": "final"}),
            ),
            Reply::text("edited"),
        ],
        Duration::from_secs(30),
    )
    .await;
    std::fs::write(w.sshd.work().join("plan.md"), "the draft plan\n").unwrap();
    let id = w.start("finish the plan", json!({"mode": "auto"})).await;
    w.settled(&id).await;
    let results = w.results(&id).await;
    assert_eq!(results.len(), 1, "{results:?}");
    assert_eq!(results[0]["is_error"], false, "{results:?}");
    assert_eq!(
        results[0]["changes"],
        json!([{
            "path": "plan.md",
            "before_sha256": sha256_hex(b"the draft plan\n"),
            "after_sha256": sha256_hex(b"the final plan\n"),
        }]),
        "the journal must say what the edit did"
    );
    assert_eq!(
        sha256_hex(&std::fs::read(w.sshd.work().join("plan.md")).unwrap()),
        results[0]["changes"][0]["after_sha256"].as_str().unwrap(),
        "the recorded after-hash is the file's"
    );
    assert!(w.kinds(&id).await.iter().any(|k| k == "turn.completed"));
}

fn editing_world_replies() -> Vec<Reply> {
    vec![
        Reply::tool(
            "edit-1",
            "edit_file",
            json!({"path": "plan.md", "old": "draft", "new": "final"}),
        ),
        // Slow, so a test can change the file before the turn's check.
        Reply::text("the plan is final, please check it ".repeat(8)).slow(100),
    ]
}

#[tokio::test]
async fn a_check_runs_on_the_tree_the_turn_wrote_and_says_so() {
    let w = world(editing_world_replies(), Duration::from_secs(30)).await;
    std::fs::write(w.sshd.work().join("plan.md"), "the draft plan\n").unwrap();
    let id = w
        .start(
            "finish the plan",
            json!({"mode": "auto", "verify": "touch verify-ran"}),
        )
        .await;
    w.settled(&id).await;
    assert!(w.sshd.work().join("verify-ran").exists(), "the check ran");
    let events = w.events(&id).await;
    let kinds: Vec<&str> = events.iter().map(|(k, _)| k.as_str()).collect();
    let tree = kinds
        .iter()
        .position(|k| *k == "verify.tree")
        .expect("the tree is journaled");
    let passed = kinds
        .iter()
        .position(|k| *k == "verify.passed")
        .expect("the check passed");
    assert!(
        tree < passed,
        "the tree is recorded before the check's result: {kinds:?}"
    );
    assert_eq!(
        events[tree].1["files"],
        json!([{"path": "plan.md", "sha256": sha256_hex(b"the final plan\n")}])
    );
    assert!(kinds.contains(&"turn.completed"), "{kinds:?}");
}

#[tokio::test]
async fn a_check_never_runs_on_a_drifted_tree() {
    let w = world(editing_world_replies(), Duration::from_secs(30)).await;
    std::fs::write(w.sshd.work().join("plan.md"), "the draft plan\n").unwrap();
    let id = w
        .start(
            "finish the plan",
            json!({"mode": "auto", "verify": "touch verify-ran"}),
        )
        .await;
    w.wait_for(&id, "tool.result").await;
    // Someone else changes the file while the model is still answering.
    std::fs::write(w.sshd.work().join("plan.md"), "someone else's plan\n").unwrap();
    w.settled(&id).await;
    assert!(
        !w.sshd.work().join("verify-ran").exists(),
        "the check must not run on a drifted tree"
    );
    let events = w.events(&id).await;
    let drifted = events
        .iter()
        .find(|(k, _)| k == "verify.drifted")
        .map(|(_, p)| p.clone())
        .expect("the drift is journaled");
    assert_eq!(
        drifted["files"],
        json!([{
            "path": "plan.md",
            "expected": sha256_hex(b"the final plan\n"),
            "actual": sha256_hex(b"someone else's plan\n"),
        }])
    );
    let failed = events
        .iter()
        .find(|(k, _)| k == "turn.failed")
        .map(|(_, p)| p["error"].as_str().unwrap_or_default().to_owned())
        .expect("the turn fails closed");
    assert!(
        failed.contains("changed before the check") && failed.contains("plan.md"),
        "{failed}"
    );
    assert!(
        !events
            .iter()
            .any(|(k, _)| k == "verify.passed" || k == "turn.completed")
    );
}

#[tokio::test]
async fn a_file_a_command_wrote_is_checked_before_the_verify_command() {
    let w = world(
        vec![
            Reply::tool(
                "sh-1",
                "bash",
                json!({"command": "printf 'v1\\n' > report.txt"}),
            ),
            Reply::text("the report is written, please check it ".repeat(8)).slow(100),
        ],
        Duration::from_secs(30),
    )
    .await;
    let id = w
        .start(
            "write the report",
            json!({"mode": "auto", "verify": "touch verify-ran"}),
        )
        .await;
    w.wait_for(&id, "tool.result").await;
    assert_eq!(
        w.results(&id).await[0]["changes"],
        json!([{
            "path": "report.txt",
            "before_sha256": null,
            "after_sha256": sha256_hex(b"v1\n"),
            "by_command": true,
        }]),
        "the journal must say what the command wrote"
    );
    // Someone else changes it while the model is still answering.
    std::fs::write(w.sshd.work().join("report.txt"), "someone else's report\n").unwrap();
    w.settled(&id).await;
    assert!(
        !w.sshd.work().join("verify-ran").exists(),
        "the check must not run on a file changed after the command wrote it"
    );
    let events = w.events(&id).await;
    let drifted = events
        .iter()
        .find(|(k, _)| k == "verify.drifted")
        .map(|(_, p)| p.clone())
        .expect("the drift is journaled");
    assert_eq!(
        drifted["files"],
        json!([{
            "path": "report.txt",
            "expected": sha256_hex(b"v1\n"),
            "actual": sha256_hex(b"someone else's report\n"),
        }])
    );
}

#[tokio::test]
async fn a_command_that_changes_a_file_the_turn_edited_is_not_drift() {
    let w = world(
        vec![
            Reply::tool(
                "edit-1",
                "edit_file",
                json!({"path": "./plan.md", "old": "draft", "new": "final"}),
            ),
            Reply::tool(
                "sh-1",
                "bash",
                json!({"command": "printf 'signed\\n' >> plan.md"}),
            ),
            Reply::text("signed"),
        ],
        Duration::from_secs(30),
    )
    .await;
    std::fs::write(w.sshd.work().join("plan.md"), "the draft plan\n").unwrap();
    let id = w
        .start(
            "finish and sign the plan",
            json!({"mode": "auto", "verify": "touch verify-ran"}),
        )
        .await;
    w.settled(&id).await;
    assert!(
        w.sshd.work().join("verify-ran").exists(),
        "the turn's own command is not drift: {:?}",
        w.kinds(&id).await
    );
    let events = w.events(&id).await;
    let tree = events
        .iter()
        .find(|(k, _)| k == "verify.tree")
        .map(|(_, p)| p.clone())
        .expect("the tree is journaled");
    // `./plan.md` (the edit) and `plan.md` (the command) are one file, as
    // the command left it.
    assert_eq!(
        tree["files"],
        json!([{"path": "plan.md", "sha256": sha256_hex(b"the final plan\nsigned\n")}])
    );
}
