//! Passage-index compatibility and large journal-result regression.
mod common;

use serde_json::{Value, json};

#[tokio::test]
async fn indexed_passages_match_reference_and_handle_large_tool_results() {
    let db = common::TestDb::new().await;
    let client = db.connect().await;
    client
        .batch_execute("SET statement_timeout = '15s'")
        .await
        .unwrap();
    for value in [
        json!(""),
        json!("a"),
        json!("x".repeat(383)),
        json!("x".repeat(384)),
        json!("x".repeat(385)),
        json!("x".repeat(512)),
        json!("x".repeat(513)),
        json!("é😀\nquotes\"slash/".repeat(150)),
    ] {
        let actual = client.query(
            "SELECT start_char, passage FROM history_search_event_passages('fixture', $1) ORDER BY start_char",
            &[&value],
        ).await.unwrap();
        let expected = client.query(
            "SELECT i, substring($1::jsonb::text FROM i FOR 512) FROM generate_series(1, char_length($1::jsonb::text), 384) i ORDER BY i",
            &[&value],
        ).await.unwrap();
        let unpack = |rows: Vec<tokio_postgres::Row>| -> Vec<(i32, String)> {
            rows.into_iter()
                .map(|row| (row.get(0), row.get(1)))
                .collect()
        };
        assert_eq!(unpack(actual), unpack(expected), "input {value:?}");
    }
    let payload: Value =
        json!({"tool":"mcp__issues__resolve", "output":"x".repeat(7 * 1024 * 1024)});
    let row = client.query_one(
        "SELECT count(*), sum(octet_length(passage)) FROM history_search_event_passages('tool.result', $1)",
        &[&payload],
    ).await.expect("a 7 MiB tool result must be indexed within the statement timeout");
    assert!(row.get::<_, i64>(0) > 19_000);
    assert!(row.get::<_, i64>(1) > 7 * 1024 * 1024);
}

#[tokio::test]
async fn upgrade_preserves_existing_passages_and_search_results() {
    use hearth_control::db::{MIGRATIONS, migrate_with};
    let boundary = MIGRATIONS
        .iter()
        .position(|migration| migration.version == 97)
        .unwrap();
    let db = common::TestDb::with_migrations(&MIGRATIONS[..boundary]).await;
    let mut client = db.connect().await;
    let id = uuid::Uuid::new_v4();
    client.execute("INSERT INTO history_search_passages (thread_id,seq,kind,at,start_char,text,original,normalized) VALUES ($1,1,'fixture',clock_timestamp(),1,'old passage',to_tsvector('simple','old passage'),to_tsvector('simple','old passage'))", &[&id]).await.unwrap();
    let value = json!({"text":"é😀\nword ".repeat(130),"metadata":"preserved"});
    let before = client.query("SELECT start_char, passage, original::text, normalized::text FROM history_search_event_passages('user.message', $1) ORDER BY start_char", &[&value]).await.unwrap();
    let unpack = |rows: Vec<tokio_postgres::Row>| -> Vec<(i32, String, String, String)> {
        rows.into_iter()
            .map(|row| (row.get(0), row.get(1), row.get(2), row.get(3)))
            .collect()
    };
    let before = unpack(before);
    assert_eq!(
        migrate_with(&mut client, MIGRATIONS).await.unwrap(),
        vec![97, 98, 99, 100, 101, 102]
    );
    let after = client.query("SELECT start_char, passage, original::text, normalized::text FROM history_search_event_passages('user.message', $1) ORDER BY start_char", &[&value]).await.unwrap();
    assert_eq!(unpack(after), before);
    let existing: String = client
        .query_one(
            "SELECT text FROM history_search_passages WHERE thread_id=$1 AND seq=1",
            &[&id],
        )
        .await
        .unwrap()
        .get(0);
    assert_eq!(existing, "old passage");
}
