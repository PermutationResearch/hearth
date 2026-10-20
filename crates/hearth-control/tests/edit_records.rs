//! An edit's `tool.result` in the journal carries the file it changed and
//! its SHA-256 before and after, as the machine read them, so a later step
//! (or an audit) can check the tree it works on. Real thread runner,
//! PostgreSQL and SSH tools; model replies are scripted.
mod common;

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
        results[0]["change"],
        json!({
            "path": "plan.md",
            "before_sha256": sha256_hex(b"the draft plan\n"),
            "after_sha256": sha256_hex(b"the final plan\n"),
        }),
        "the journal must say what the edit did"
    );
    assert_eq!(
        sha256_hex(&std::fs::read(w.sshd.work().join("plan.md")).unwrap()),
        results[0]["change"]["after_sha256"].as_str().unwrap(),
        "the recorded after-hash is the file's"
    );
    assert!(w.kinds(&id).await.iter().any(|k| k == "turn.completed"));
}
