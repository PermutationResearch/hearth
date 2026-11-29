//! A checkpoint at the start of every built-in turn when the operator keeps
//! them, and retention (docs/plans/turn-checkpoints.md). The host is the
//! in-process `hearth-host` behind `FakeRpc`.
use crate::common;

use axum::http::StatusCode;
use common::agent::{World, world, world_checkpointed};
use hearth_testmodel::Reply;
use serde_json::{Value, json};
use std::time::Duration;

const LEASE: Duration = Duration::from_secs(30);

/// The machine's id and its name on the host.
async fn dev(w: &World) -> (uuid::Uuid, String) {
    let row =
        w.h.db
            .connect()
            .await
            .query_one(
                "SELECT id, host_machine_name FROM machines WHERE name = 'dev'",
                &[],
            )
            .await
            .unwrap();
    (row.get(0), row.get(1))
}

/// Every checkpoint snapshot of `dev`'s disk on the host, oldest first.
async fn host_checkpoints(w: &World) -> Vec<String> {
    let (_, name) = dev(w).await;
    w.h.app
        .control
        .rpc()
        .host()
        .checkpoints(&name)
        .unwrap()
        .checkpoints
        .into_iter()
        .map(|c| c.snapshot)
        .collect()
}

/// `(seq, payload)` of each `kind` event in the thread, in order.
async fn journal(w: &World, id: &str, kind: &str) -> Vec<(i64, Value)> {
    w.h.db
        .connect()
        .await
        .query(
            "SELECT seq, payload FROM thread_events WHERE thread_id = $1::text::uuid AND kind = $2 ORDER BY seq",
            &[&id, &kind],
        )
        .await
        .unwrap()
        .iter()
        .map(|row| (row.get(0), row.get(1)))
        .collect()
}

async fn say(w: &World, id: &str, text: &str) {
    let (status, body) = w
        .call(
            &w.alice,
            "POST",
            &format!("/api/v1/threads/{id}/messages"),
            Some(json!({ "text": text })),
        )
        .await;
    assert!(status.is_success(), "{status} {body}");
    assert_eq!(w.settled(id).await["state"], "idle");
}

fn snapshot_of(published: &Value) -> String {
    published["snapshot"]["snapshot"]
        .as_str()
        .unwrap()
        .to_owned()
}

#[tokio::test]
async fn a_builtin_turn_checkpoints_its_machine_before_the_first_model_call() {
    let w = world_checkpointed(vec![Reply::text("done")], LEASE, 10).await;
    let id = w.start("say hi", json!({})).await;
    assert_eq!(w.settled(&id).await["state"], "idle");
    let kinds = w.kinds(&id).await;
    let started = kinds.iter().position(|k| k == "turn.started").unwrap();
    assert_eq!(
        kinds.get(started + 1).map(String::as_str),
        Some("provider.checkpoint.published"),
        "the checkpoint comes right after turn.started, before the model's reply: {kinds:?}"
    );
    let (machine, _) = dev(&w).await;
    let turn = journal(&w, &id, "turn.started").await;
    let published = journal(&w, &id, "provider.checkpoint.published").await;
    assert_eq!(published.len(), 1);
    let payload = &published[0].1;
    assert_eq!(payload["turn"], "builtin");
    assert_eq!(payload["turn_seq"], json!(turn[0].0));
    assert_eq!(payload["machine"], json!(machine));
    assert_eq!(
        payload["journal_seq"],
        json!(turn[0].0),
        "the watermark is the turn's start"
    );
    assert_eq!(host_checkpoints(&w).await, [snapshot_of(payload)]);
    assert!(
        kinds.iter().any(|k| k == "turn.completed"),
        "the turn answered: {kinds:?}"
    );
}

#[tokio::test]
async fn turns_take_no_checkpoint_unless_the_operator_keeps_them() {
    let w = world(vec![Reply::text("done")], LEASE).await;
    w.h.app.control.rpc().clear();
    let id = w.start("say hi", json!({})).await;
    assert_eq!(w.settled(&id).await["state"], "idle");
    let ops = w.h.app.control.rpc().ops();
    assert!(
        !ops.iter().any(|op| op.contains("checkpoint")),
        "no checkpoint was asked of the host: {ops:?}"
    );
    assert!(
        !w.kinds(&id)
            .await
            .iter()
            .any(|k| k.starts_with("provider.checkpoint")),
    );
}

#[tokio::test]
async fn a_turn_whose_checkpoint_fails_goes_on_and_says_so() {
    let w = world_checkpointed(vec![Reply::text("done")], LEASE, 10).await;
    w.h.app.control.rpc().host().sys().fail_next(
        "zfs snapshot",
        "cannot create snapshot: out of space",
        1,
    );
    let id = w.start("say hi", json!({})).await;
    assert_eq!(w.settled(&id).await["state"], "idle");
    let failed = journal(&w, &id, "provider.checkpoint.failed").await;
    assert_eq!(failed.len(), 1, "the missing checkpoint is journaled");
    assert_eq!(failed[0].1["reason"], "host");
    assert!(
        !failed[0].1.to_string().contains("out of space"),
        "host error text stays in the log: {}",
        failed[0].1
    );
    let kinds = w.kinds(&id).await;
    assert!(
        kinds.iter().any(|k| k == "turn.completed") && !kinds.iter().any(|k| k == "turn.failed"),
        "the turn went on and answered: {kinds:?}"
    );
    assert!(
        journal(&w, &id, "provider.checkpoint.published")
            .await
            .is_empty()
    );
}

#[tokio::test]
async fn retention_keeps_the_newest_and_restore_refuses_a_retired_checkpoint() {
    let w = world_checkpointed(
        vec![Reply::text("one"), Reply::text("two"), Reply::text("three")],
        LEASE,
        2,
    )
    .await;
    let id = w.start("first", json!({})).await;
    assert_eq!(w.settled(&id).await["state"], "idle");
    say(&w, &id, "second").await;
    say(&w, &id, "third").await;
    let published = journal(&w, &id, "provider.checkpoint.published").await;
    assert_eq!(published.len(), 3);
    let retired = journal(&w, &id, "provider.checkpoint.retired").await;
    assert_eq!(retired.len(), 1, "only the oldest is retired");
    assert_eq!(retired[0].1["checkpoint"], published[0].1["checkpoint"]);
    assert_eq!(retired[0].1["keep"], 2);
    assert_eq!(
        host_checkpoints(&w).await,
        [snapshot_of(&published[1].1), snapshot_of(&published[2].1)],
        "the retired checkpoint's snapshot is gone"
    );
    w.h.app.control.rpc().clear();
    let (status, body) = w
        .call(
            &w.alice,
            "POST",
            "/api/v1/teams/acme/machines/dev/restore",
            Some(json!({ "checkpoint": published[0].1["checkpoint"] })),
        )
        .await;
    assert_eq!(status, StatusCode::CONFLICT, "{body}");
    assert!(body.to_string().contains("retired"), "{body}");
    assert!(
        !w.h.app.control.rpc().ops().iter().any(|op| op == "stop"),
        "a refused restore stops nothing"
    );
}

#[tokio::test]
async fn a_snapshot_the_host_failed_to_release_is_released_by_the_next_pass() {
    let w = world_checkpointed(
        vec![Reply::text("one"), Reply::text("two"), Reply::text("three")],
        LEASE,
        1,
    )
    .await;
    let id = w.start("first", json!({})).await;
    assert_eq!(w.settled(&id).await["state"], "idle");
    w.h.app.control.rpc().host().sys().fail_next(
        "zfs destroy",
        "cannot destroy snapshot: dataset is busy",
        1,
    );
    say(&w, &id, "second").await;
    let published = journal(&w, &id, "provider.checkpoint.published").await;
    let retired = journal(&w, &id, "provider.checkpoint.retired").await;
    assert_eq!(retired.len(), 1);
    assert_eq!(retired[0].1["checkpoint"], published[0].1["checkpoint"]);
    assert_eq!(
        host_checkpoints(&w).await,
        [snapshot_of(&published[0].1), snapshot_of(&published[1].1)],
        "the busy snapshot stays, retired"
    );
    say(&w, &id, "third").await;
    let published = journal(&w, &id, "provider.checkpoint.published").await;
    let retired = journal(&w, &id, "provider.checkpoint.retired").await;
    assert_eq!(
        retired
            .iter()
            .map(|(_, p)| p["checkpoint"].clone())
            .collect::<Vec<_>>(),
        [
            published[0].1["checkpoint"].clone(),
            published[1].1["checkpoint"].clone()
        ],
        "each is retired once"
    );
    assert_eq!(
        host_checkpoints(&w).await,
        [snapshot_of(&published[2].1)],
        "the next pass released the snapshot the host had kept"
    );
}

#[tokio::test]
async fn a_restore_says_what_it_cannot_undo_and_can_itself_be_undone() {
    let w = world_checkpointed(
        vec![
            Reply::text("one"),
            Reply::tool("c1", "bash", json!({"command": "touch released.txt"})).and_tool(
                "c2",
                "write_file",
                json!({"path": "notes.txt", "content": "draft"}),
            ),
            Reply::text("done"),
        ],
        LEASE,
        10,
    )
    .await;
    let id = w.start("first", json!({})).await;
    assert_eq!(w.settled(&id).await["state"], "idle");
    say(&w, &id, "release it").await;
    let published = journal(&w, &id, "provider.checkpoint.published").await;
    assert_eq!(published.len(), 2);
    let first = published[0].1["checkpoint"].as_str().unwrap().to_owned();

    let (status, listed) = w
        .call(
            &w.alice,
            "GET",
            "/api/v1/teams/acme/machines/dev/checkpoints",
            None,
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{listed}");
    let listed = listed.as_array().unwrap();
    assert_eq!(listed.len(), 2, "{listed:?}");
    assert_eq!(listed[1]["id"], first, "newest first");
    assert_eq!(listed[1]["kind"], "builtin");
    assert_eq!(listed[1]["message"], "first");
    assert_eq!(listed[1]["standing"], "live");
    assert_eq!(listed[0]["message"], "release it");

    let preview_path =
        format!("/api/v1/teams/acme/machines/dev/checkpoints/{first}/restore-preview");
    let (status, preview) = w.call(&w.alice, "GET", &preview_path, None).await;
    assert_eq!(status, StatusCode::OK, "{preview}");
    let outside = preview["outside_effects"].as_array().unwrap();
    assert_eq!(
        outside.len(),
        1,
        "a command can reach anything; a file write is undone: {preview}"
    );
    assert_eq!(outside[0]["tool"], "bash");
    assert_eq!(outside[0]["call_id"], "c1");
    assert_eq!(outside[0]["summary"], "touch released.txt");
    assert_eq!(preview["undone_calls"], 1);
    let (status, refused) = w.call(&w.bob, "GET", &preview_path, None).await;
    assert_eq!(
        status,
        StatusCode::FORBIDDEN,
        "a viewer sees no preview: {refused}"
    );

    let (status, restored) = w
        .call(
            &w.alice,
            "POST",
            "/api/v1/teams/acme/machines/dev/restore",
            Some(json!({ "checkpoint": first })),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{restored}");
    let restored = &restored["restored"];
    assert_eq!(restored["outside_effects"], preview["outside_effects"]);
    assert_eq!(restored["undone_calls"], 1);
    let journaled = journal(&w, &id, "provider.checkpoint.restored").await;
    assert_eq!(
        journaled[0].1["outside_effects"],
        preview["outside_effects"]
    );

    let (status, undone) = w
        .call(
            &w.alice,
            "POST",
            "/api/v1/teams/acme/machines/dev/restore",
            Some(json!({ "checkpoint": restored["before"] })),
        )
        .await;
    assert_eq!(
        status,
        StatusCode::OK,
        "restoring the replaced head undoes it: {undone}"
    );
    assert_eq!(
        undone["restored"]["outside_effects"],
        json!([]),
        "nothing ran after the head the first restore replaced"
    );
    let (_, listed) = w
        .call(
            &w.alice,
            "GET",
            "/api/v1/teams/acme/machines/dev/checkpoints",
            None,
        )
        .await;
    let kinds: Vec<_> = listed
        .as_array()
        .unwrap()
        .iter()
        .map(|c| c["kind"].as_str().unwrap().to_owned())
        .collect();
    assert_eq!(kinds, ["pre_restore", "pre_restore", "builtin", "builtin"]);
    assert_eq!(listed[1]["restore"], restored["restore"]);
}

#[tokio::test]
async fn restore_reports_total_outside_effects_when_the_list_is_capped() {
    let w = world_checkpointed(vec![Reply::text("done")], LEASE, 10).await;
    let id = w.start("start", json!({})).await;
    w.settled(&id).await;
    let checkpoint = journal(&w, &id, "provider.checkpoint.published").await[0].1["checkpoint"]
        .as_str()
        .unwrap()
        .to_owned();
    let mut owner = w.h.db.connect().await;
    let tx = owner.transaction().await.unwrap();
    for index in 0..101 {
        let counter = tx.query_one("UPDATE machine_event_counters SET seq = seq + 1 WHERE machine_id = (SELECT machine_id FROM threads WHERE id = $1::text::uuid) RETURNING machine_id, seq", &[&id]).await.unwrap();
        let payload = json!({"call_id": format!("outside-{index}"), "tool": "bash", "arguments": {"command": format!("touch file-{index}")}});
        tx.execute("INSERT INTO thread_events (thread_id, seq, machine_id, machine_seq, actor_kind, kind, payload) SELECT id, (SELECT max(seq) + 1 FROM thread_events WHERE thread_id = t.id), $2, $3, 'system', 'tool.started', $4 FROM threads t WHERE id = $1::text::uuid", &[&id, &counter.get::<_, uuid::Uuid>(0), &counter.get::<_, i64>(1), &payload]).await.unwrap();
    }
    tx.commit().await.unwrap();
    let path = format!("/api/v1/teams/acme/machines/dev/checkpoints/{checkpoint}/restore-preview");
    let (status, preview) = w.call(&w.alice, "GET", &path, None).await;
    assert_eq!(status, StatusCode::OK, "{preview}");
    assert_eq!(preview["outside_effects"].as_array().unwrap().len(), 100);
    assert_eq!(
        preview["outside_effects_total"], 101,
        "preview must reveal omitted effects"
    );
    let (status, response) = w
        .call(
            &w.alice,
            "POST",
            "/api/v1/teams/acme/machines/dev/restore",
            Some(json!({"checkpoint": checkpoint})),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{response}");
    assert_eq!(response["restored"]["outside_effects_total"], 101);
    assert_eq!(
        response["restored"]["outside_effects"]
            .as_array()
            .unwrap()
            .len(),
        100
    );
    let events = journal(&w, &id, "provider.checkpoint.restored").await;
    assert_eq!(events[0].1["outside_effects_total"], 101);
}
