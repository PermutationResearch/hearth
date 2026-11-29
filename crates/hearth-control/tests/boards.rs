//! Boards, phase 1 (docs/plans/boards-and-goal-waves.md): one lock gives
//! concurrent posts consecutive numbers, a board holds at most 100 posts, the
//! posts form a hash chain `integrity::verify` recomputes, a recorded
//! redaction keeps every link, and a board keeps what it was created with.
//! Real PostgreSQL; no model is called.
use crate::common;

use std::time::Duration;

use axum::http::StatusCode;
use common::agent::{World, world};
use futures_util::future::join_all;
use hearth_control::integrity;
use serde_json::{Value, json};

const BOARDS: &str = "/api/v1/teams/acme/machines/dev/boards";

async fn new_board(w: &World) -> String {
    let (status, b) = w
        .call(
            &w.alice,
            "POST",
            BOARDS,
            Some(json!({"name": "release", "token_budget": 500000})),
        )
        .await;
    assert_eq!(status, StatusCode::CREATED, "{b}");
    b["id"].as_str().unwrap().to_owned()
}

async fn post(w: &World, token: &str, board: &str, text: &str) -> (StatusCode, Value) {
    w.call(
        token,
        "POST",
        &format!("{BOARDS}/{board}/posts"),
        Some(json!({ "text": text })),
    )
    .await
}

async fn board(w: &World, board: &str) -> Value {
    let (status, b) = w
        .call(&w.alice, "GET", &format!("{BOARDS}/{board}"), None)
        .await;
    assert_eq!(status, StatusCode::OK, "{b}");
    b
}

async fn verify(w: &World) -> integrity::Report {
    integrity::verify(&w.h.db.connect().await, None)
        .await
        .unwrap()
}

#[tokio::test]
async fn concurrent_posts_wait_their_turn_and_get_consecutive_numbers() {
    let w = world(vec![], Duration::from_secs(30)).await;
    let id = new_board(&w).await;
    let texts: Vec<String> = (0..20).map(|i| format!("note {i}")).collect();
    let results = join_all(texts.iter().map(|t| post(&w, &w.alice, &id, t))).await;
    for (status, body) in &results {
        assert_eq!(*status, StatusCode::CREATED, "every post lands: {body}");
    }
    let b = board(&w, &id).await;
    let numbers: Vec<i64> = b["posts"]
        .as_array()
        .unwrap()
        .iter()
        .map(|p| p["seq"].as_i64().unwrap())
        .collect();
    assert_eq!(numbers, (1..=20).collect::<Vec<_>>(), "no gap, no repeat");
    assert_eq!(b["posts_count"], 20);
    let report = verify(&w).await;
    assert!(report.ok(), "{:?}", report.problems);
    assert_eq!((report.boards, report.board_posts), (1, 20));
}

#[tokio::test]
async fn a_board_holds_at_most_100_posts_of_2048_characters() {
    let w = world(vec![], Duration::from_secs(30)).await;
    let id = new_board(&w).await;
    let (status, body) = post(&w, &w.alice, &id, &"x".repeat(2049)).await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    let (status, _) = post(&w, &w.alice, &id, &"é".repeat(2048)).await;
    assert_eq!(status, StatusCode::CREATED, "characters, not bytes");
    let (status, _) = post(&w, &w.alice, &id, "   ").await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "an empty post");
    for i in 2..=100 {
        let (status, body) = post(&w, &w.alice, &id, &format!("note {i}")).await;
        assert_eq!(status, StatusCode::CREATED, "post {i}: {body}");
    }
    let (status, body) = post(&w, &w.alice, &id, "one too many").await;
    assert_eq!(status, StatusCode::CONFLICT, "{body}");
    assert!(body.to_string().contains("full"), "{body}");
    // The database refuses it too, whoever inserts.
    let err =
        w.h.db
            .connect()
            .await
            .execute(
                "INSERT INTO board_posts (board_id, seq, author_kind, author_user, kind, text,
                                      text_sha256, prev_hash, hash)
             SELECT $1::uuid, 0, 'user', created_by, 'note', 'past the cap', '', '', ''
               FROM boards WHERE id = $1::uuid",
                &[&id.parse::<uuid::Uuid>().unwrap()],
            )
            .await
            .unwrap_err();
    let refused = err.as_db_error().map(|e| e.message().to_owned());
    assert!(
        refused.as_deref().is_some_and(|m| m.contains("full")),
        "{refused:?}"
    );
    assert_eq!(board(&w, &id).await["posts_count"], 100);
}

#[tokio::test]
async fn the_chain_finds_a_rewritten_post_and_a_moved_head() {
    let w = world(vec![], Duration::from_secs(30)).await;
    let id = new_board(&w).await;
    for text in ["first", "second", "third"] {
        post(&w, &w.alice, &id, text).await;
    }
    assert!(verify(&w).await.ok());
    let client = w.h.db.connect().await;
    // What someone with the owner's rights could do: switch the guard off
    // and edit a post in place.
    client
        .batch_execute(&format!(
            "ALTER TABLE board_posts DISABLE TRIGGER board_posts_append_only_update;
             ALTER TABLE board_posts DISABLE TRIGGER board_posts_record_redaction;
             UPDATE board_posts SET text = 'rewritten' WHERE board_id = '{id}' AND seq = 2;
             ALTER TABLE board_posts ENABLE TRIGGER board_posts_record_redaction;
             ALTER TABLE board_posts ENABLE TRIGGER board_posts_append_only_update;"
        ))
        .await
        .unwrap();
    let report = verify(&w).await;
    assert!(
        report
            .problems
            .iter()
            .any(|p| p.contains("post 2 was changed")),
        "{:?}",
        report.problems
    );
    // A head moved back, as if the last post had never been.
    client
        .batch_execute(&format!(
            "ALTER TABLE boards DISABLE TRIGGER boards_rules;
             UPDATE boards SET seq = 2 WHERE id = '{id}';
             ALTER TABLE boards ENABLE TRIGGER boards_rules;"
        ))
        .await
        .unwrap();
    assert!(
        verify(&w)
            .await
            .problems
            .iter()
            .any(|p| p.contains("recorded head does not match"))
    );
}

#[tokio::test]
async fn a_recorded_redaction_keeps_every_link() {
    let w = world(vec![], Duration::from_secs(30)).await;
    let id = new_board(&w).await;
    post(&w, &w.alice, &id, "the key is sk-live-123").await;
    post(&w, &w.alice, &id, "after it").await;
    // The redaction path: the table owner, with the store named.
    w.h.db
        .connect()
        .await
        .batch_execute(&format!(
            "BEGIN; SELECT set_config('hearth.redacting', 'board_posts', true);
             UPDATE board_posts SET text = 'the key is [REDACTED]'
              WHERE board_id = '{id}' AND seq = 1;
             COMMIT;"
        ))
        .await
        .unwrap();
    let report = verify(&w).await;
    assert!(report.ok(), "{:?}", report.problems);
    assert_eq!(
        board(&w, &id).await["posts"][0]["text"],
        "the key is [REDACTED]"
    );
    let recorded: i64 =
        w.h.db
            .connect()
            .await
            .query_one("SELECT count(*) FROM board_post_redactions", &[])
            .await
            .unwrap()
            .get(0);
    assert_eq!(recorded, 1, "the replacement is recorded");
    // Anything else in a post never changes, redaction or not.
    let err =
        w.h.db
            .connect()
            .await
            .batch_execute(&format!(
                "BEGIN; SELECT set_config('hearth.redacting', 'board_posts', true);
                 UPDATE board_posts SET kind = 'goal' WHERE board_id = '{id}' AND seq = 1;
                 COMMIT;"
            ))
            .await;
    assert!(err.is_err(), "a redaction changes text only");
}

#[tokio::test]
async fn a_board_keeps_what_it_was_created_with_and_its_head_moves_only_with_a_post() {
    let w = world(vec![], Duration::from_secs(30)).await;
    let id = new_board(&w).await;
    post(&w, &w.alice, &id, "one").await;
    let client = w.h.db.connect().await;
    for change in ["tokens_budget = 1", "workdir = '/tmp'", "name = 'renamed'"] {
        let err = client
            .execute(
                &format!("UPDATE boards SET {change} WHERE id = '{id}'"),
                &[],
            )
            .await;
        assert!(err.is_err(), "{change}");
    }
    // The head, by anyone but the chain: refused, even by the owner.
    let err = client
        .execute(
            &format!("UPDATE boards SET seq = seq + 1 WHERE id = '{id}'"),
            &[],
        )
        .await
        .unwrap_err();
    let refused = err.as_db_error().map(|e| e.message().to_owned());
    assert!(
        refused
            .as_deref()
            .is_some_and(|m| m.contains("only with a post")),
        "{refused:?}"
    );
    // The serving role cannot either, even naming the board as the chain does.
    let err = client
        .batch_execute(&format!(
            "BEGIN; SET LOCAL ROLE hearth_app;
             SELECT set_config('hearth.board_chain', '{id}', true);
             UPDATE boards SET seq = seq + 1 WHERE id = '{id}';
             COMMIT;"
        ))
        .await
        .unwrap_err();
    let refused = err.as_db_error().map(|e| e.message().to_owned());
    assert!(
        refused
            .as_deref()
            .is_some_and(|m| m.contains("only with a post")),
        "{refused:?}"
    );
    client.batch_execute("ROLLBACK").await.unwrap();
    assert!(
        client
            .execute(&format!("DELETE FROM boards WHERE id = '{id}'"), &[])
            .await
            .is_err()
    );
    assert!(
        client
            .execute(
                &format!("DELETE FROM board_posts WHERE board_id = '{id}'"),
                &[]
            )
            .await
            .is_err()
    );
}

#[tokio::test]
async fn viewers_read_editors_post_and_outsiders_see_nothing() {
    let w = world(vec![], Duration::from_secs(30)).await;
    let id = new_board(&w).await;
    post(&w, &w.alice, &id, "from alice").await;
    // Bob holds a viewer grant: he reads, he may not post or create.
    let (status, b) = w.call(&w.bob, "GET", &format!("{BOARDS}/{id}"), None).await;
    assert_eq!(status, StatusCode::OK, "{b}");
    assert_eq!(b["posts"][0]["author"]["user"], "alice");
    assert_eq!(b["posts"][0]["author"]["kind"], "user");
    let (status, _) = post(&w, &w.bob, &id, "from bob").await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    let (status, _) = w
        .call(
            &w.bob,
            "POST",
            BOARDS,
            Some(json!({"name": "his", "token_budget": 1000})),
        )
        .await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    // An editor posts.
    w.grant("bob", "editor").await;
    let (status, b) = post(&w, &w.bob, &id, "from bob").await;
    assert_eq!(status, StatusCode::CREATED, "{b}");
    assert_eq!(b["posts"][1]["text"], "from bob");
    // Listing shows boards without their posts.
    let (status, list) = w.call(&w.bob, "GET", BOARDS, None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(list[0]["posts_count"], 2);
    assert!(list[0].get("posts").is_none(), "{list}");
    // Creating and posting are audited.
    let actions: Vec<String> =
        w.h.db
            .connect()
            .await
            .query(
                "SELECT action FROM audit_events WHERE action LIKE 'board.%' ORDER BY id",
                &[],
            )
            .await
            .unwrap()
            .iter()
            .map(|r| r.get(0))
            .collect();
    assert_eq!(actions, ["board.create", "board.post", "board.post"]);
}
