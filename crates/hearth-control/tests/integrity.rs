//! Tamper evidence (migration 27): the audit log and the thread journal are
//! hash chains that `integrity::verify` recomputes independently. Edits by the
//! database owner, who can disable the append-only triggers, are found; a
//! rewrite that recomputes every later hash is found by an anchor kept outside
//! the database or, for a thread, by an audit checkpoint. Real PostgreSQL.
use crate::common;

use std::time::Duration;

use common::agent::{World, world};
use hearth_control::integrity::{self, Anchor};
use hearth_testmodel::Reply;
use serde_json::json;

async fn busy_world() -> (World, String) {
    let w = world(
        vec![
            Reply::text("first"),
            Reply::text("second"),
            Reply::text("third"),
        ],
        Duration::from_secs(30),
    )
    .await;
    let a = w.start("one", json!({})).await;
    w.settled(&a).await;
    let b = w.start("two", json!({})).await;
    w.settled(&b).await;
    w.grant("bob", "editor").await;
    (w, a)
}

async fn verify(w: &World, anchor: Option<Anchor>) -> integrity::Report {
    let client = w.h.db.connect().await;
    integrity::verify(&client, anchor).await.unwrap()
}

/// As the table owner: switch the append-only trigger off, run `sql`, switch
/// it back on. Exactly what an attacker with owner rights could do.
async fn as_owner(w: &World, table: &str, trigger: &str, sql: &str) {
    let client = w.h.db.connect().await;
    client
        .batch_execute(&format!(
            "ALTER TABLE {table} DISABLE TRIGGER {trigger}; {sql}; ALTER TABLE {table} ENABLE TRIGGER {trigger};"
        ))
        .await
        .unwrap();
}

#[tokio::test]
async fn fresh_chains_verify_including_concurrent_audit_writers() {
    let (w, _) = busy_world().await;
    let mut writers = tokio::task::JoinSet::new();
    for i in 0..16 {
        let pool = w.h.db.pool.clone();
        writers.spawn(async move {
            let client = pool.get().await.unwrap();
            client
                .execute(
                    "INSERT INTO audit_events (actor_kind, action, outcome, detail)
                     VALUES ('system', 'test.concurrent', 'ok', $1)",
                    &[&json!({"writer": i})],
                )
                .await
                .unwrap();
        });
    }
    while writers.join_next().await.is_some() {}
    let report = verify(&w, None).await;
    assert!(report.ok(), "{:?}", report.problems);
    assert!(report.audit_rows >= 20, "{report:?}");
    assert!(
        report.threads >= 2 && report.thread_events >= 8,
        "{report:?}"
    );
    // The client cannot pick its own place or hash in the chain.
    let client = w.h.db.connect().await;
    client
        .execute(
            "INSERT INTO audit_events (actor_kind, action, outcome, chain_seq, prev_hash, hash)
             VALUES ('system', 'test.forged', 'ok', 1, '\\x00', '\\x00')",
            &[],
        )
        .await
        .unwrap();
    assert!(
        verify(&w, None).await.ok(),
        "forged chain values are overwritten"
    );
}

#[tokio::test]
async fn an_audit_row_edited_in_place_is_found() {
    let (w, _) = busy_world().await;
    as_owner(
        &w,
        "audit_events",
        "audit_events_no_update_or_delete",
        "UPDATE audit_events SET detail = '{\"role\": \"owner\"}' WHERE chain_seq = 3",
    )
    .await;
    let report = verify(&w, None).await;
    assert!(
        report
            .problems
            .iter()
            .any(|p| p == "audit: row 3 was changed after it was written"),
        "{:?}",
        report.problems
    );
}

#[tokio::test]
async fn a_rewritten_audit_chain_is_caught_by_an_anchor_kept_outside() {
    let (w, _) = busy_world().await;
    let anchor = integrity::head(&w.h.db.connect().await).await.unwrap();
    // Edit row 2, then recompute every later hash and the head, with the
    // database's own functions: the chain is consistent again.
    as_owner(
        &w,
        "audit_events",
        "audit_events_no_update_or_delete",
        "UPDATE audit_events SET detail = '{\"rewritten\": true}' WHERE chain_seq = 2;
         DO $$
         DECLARE r audit_events; previous bytea;
         BEGIN
           SELECT hash INTO previous FROM audit_events WHERE chain_seq = 1;
           FOR r IN SELECT * FROM audit_events WHERE chain_seq >= 2 ORDER BY chain_seq LOOP
             UPDATE audit_events
                SET prev_hash = previous,
                    hash = sha256(previous || audit_event_bytes(r.chain_seq, r))
              WHERE chain_seq = r.chain_seq
              RETURNING hash INTO previous;
           END LOOP;
           UPDATE audit_chain_head SET hash = previous;
         END $$",
    )
    .await;
    let alone = verify(&w, None).await;
    assert!(
        alone.ok(),
        "a full rewrite is self-consistent: {:?}",
        alone.problems
    );
    let anchored = verify(&w, Some(anchor)).await;
    assert!(
        anchored
            .problems
            .iter()
            .any(|p| p.contains("differs from the anchor")),
        "{:?}",
        anchored.problems
    );
    assert_eq!(anchor.to_string().parse::<Anchor>().unwrap(), anchor);
}

#[tokio::test]
async fn a_journal_edit_is_found_and_a_full_rewrite_is_caught_by_a_checkpoint() {
    let (w, thread) = busy_world().await;
    let client = w.h.db.connect().await;
    integrity::checkpoint(&client).await.unwrap();
    // In place: the event's own hash no longer matches.
    as_owner(
        &w,
        "thread_events",
        "thread_events_append_only",
        &format!(
            "UPDATE thread_events SET payload = '{{\"text\": \"never said\"}}'
              WHERE thread_id = '{thread}' AND seq = 2"
        ),
    )
    .await;
    let report = verify(&w, None).await;
    assert!(
        report
            .problems
            .iter()
            .any(|p| p == &format!("thread {thread}: event 2 was changed after it was written")),
        "{:?}",
        report.problems
    );
    // Rewritten with its digest and every later hash recomputed (a link
    // covers the payload's digest, migration 34): only the checkpoint knows.
    as_owner(
        &w,
        "thread_events",
        "thread_events_append_only",
        &format!(
            "UPDATE thread_events SET payload_sha256 = sha256(convert_to(payload::text, 'UTF8'))
              WHERE thread_id = '{thread}' AND seq = 2;
             DO $$
             DECLARE t thread_events; previous bytea;
             BEGIN
               SELECT hash INTO previous FROM thread_events WHERE thread_id = '{thread}' AND seq = 1;
               FOR t IN SELECT * FROM thread_events WHERE thread_id = '{thread}' AND seq >= 2 ORDER BY seq LOOP
                 UPDATE thread_events
                    SET prev_hash = previous, hash = sha256(previous || thread_event_bytes(t))
                  WHERE thread_id = t.thread_id AND seq = t.seq
                  RETURNING hash INTO previous;
               END LOOP;
             END $$"
        ),
    )
    .await;
    let report = verify(&w, None).await;
    assert_eq!(report.checkpoints, 1);
    assert!(
        report
            .problems
            .iter()
            .any(|p| p.starts_with(&format!("thread {thread}: event ")) && p.contains("checkpoint")),
        "{:?}",
        report.problems
    );
}
