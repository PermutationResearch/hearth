//! Selective original-journal retrieval through the built-in agent tool.
use crate::common;

use std::time::Duration;

use axum::http::StatusCode;
use common::agent::{World, world};
use hearth_control::principal::Principal;
use hearth_control::redaction::profiles;
use hearth_control::redaction::rules::{RuleSet, install};
use hearth_control::redaction::scan;
use hearth_testmodel::Reply;
use serde_json::{Value, json};
use uuid::Uuid;

const LEASE: Duration = Duration::from_secs(30);
const JOURNAL_SEARCH: &str = include_str!("../src/threads/history_search.sql");
const INDEXED_SEARCH: &str = include_str!("../src/threads/history_search_indexed.sql");

type SearchRow = (Uuid, i64, String, i64, i32, String);

/// Run one history search query directly over a whole thread.
async fn search_rows(
    client: &impl hearth_control::db::GenericClient,
    sql: &str,
    thread: Uuid,
    query: &str,
) -> Vec<SearchRow> {
    let ids = vec![thread];
    let through = vec![i64::MAX];
    let limit = 20_i64;
    client
        .query(sql, &[&ids, &through, &query, &limit])
        .await
        .unwrap()
        .into_iter()
        .map(|r| (r.get(0), r.get(1), r.get(2), r.get(3), r.get(4), r.get(5)))
        .collect()
}

#[tokio::test]
async fn history_scope_finds_the_complete_journal_and_excludes_other_threads_and_current_turn() {
    let w = common::agent::world_windowed(
        vec![
            Reply::text("recorded"),
            Reply::text("other recorded"),
            Reply::tool(
                "history-1",
                "thread_search",
                json!({"query": "boathousefix73", "scope": "history"}),
            ),
            Reply::text("found it"),
        ],
        LEASE,
        128_000,
    )
    .await;
    let original = format!(
        "{} The repair reference is boathousefix73.",
        "padding ".repeat(12_600)
    );
    let id = w.start(&original, json!({})).await;
    w.settled(&id).await;
    let other = w.start("boathousefix73 OTHER_THREAD_ONLY", json!({})).await;
    w.settled(&other).await;
    let (status, body) = w
        .call(
            &w.alice,
            "POST",
            &format!("/api/v1/threads/{id}/messages"),
            Some(json!({"text": "Find boathousefix73 CURRENT_TURN_ONLY"})),
        )
        .await;
    assert_eq!(status, StatusCode::ACCEPTED, "{body}");
    w.settled(&id).await;
    let results = w.results(&id).await;
    assert!(
        !results.is_empty(),
        "no tool result; thread={:?}, events={:?}",
        w.thread(&id).await,
        w.events(&id).await
    );
    let output = results.last().unwrap()["output"].as_str().unwrap();
    assert!(
        output.contains("The repair reference is boathousefix73"),
        "{output}"
    );
    assert!(!output.contains("OTHER_THREAD_ONLY"), "{output}");
    assert!(!output.contains("CURRENT_TURN_ONLY"), "{output}");
}

#[tokio::test]
async fn history_scope_finds_tool_output_absent_from_the_optchat_projection() {
    // Emulate a recorded tool result: macOS cannot run the Linux-only setpriv
    // wrapper used by Hearth's SSH fixture, while the real journal and search
    // are still exercised through the model's tool call.
    let w = world(
        vec![
            Reply::text("recorded"),
            Reply::tool(
                "history-1",
                "thread_search",
                json!({"query": "koalafix73", "scope": "history"}),
            ),
            Reply::text("found it"),
        ],
        LEASE,
    )
    .await;
    let id = w.start("Run the diagnostic.", json!({})).await;
    w.settled(&id).await;
    let client = w.h.db.connect().await;
    let output = format!(
        "{} koalafix73 {}",
        "filler ".repeat(800),
        " filler".repeat(800)
    );
    let payload = json!({"tool":"bash", "call_id":"fixture", "state":"done", "is_error":false, "output":output});
    client.execute(
        "WITH counter AS (UPDATE machine_event_counters SET seq = seq + 1 WHERE machine_id = (SELECT machine_id FROM threads WHERE id = $1::text::uuid) RETURNING machine_id, seq)
         INSERT INTO thread_events (thread_id, seq, machine_id, machine_seq, actor_kind, kind, payload)
         SELECT $1::text::uuid, (SELECT coalesce(max(seq), 0) + 1 FROM thread_events WHERE thread_id = $1::text::uuid), counter.machine_id, counter.seq, 'system', 'tool.result', $2 FROM counter",
        &[&id, &payload],
    ).await.unwrap();
    let memory: String = client.query_one(
        "SELECT string_agg(text, E'\\n') FROM thread_memory_log WHERE thread_id = $1::text::uuid",
        &[&id],
    ).await.unwrap().get(0);
    assert!(
        !memory.contains("koalafix73"),
        "the marker must be outside the memory projection"
    );
    let (status, body) = w
        .call(
            &w.alice,
            "POST",
            &format!("/api/v1/threads/{id}/messages"),
            Some(json!({"text": "Find the diagnostic marker."})),
        )
        .await;
    assert_eq!(status, StatusCode::ACCEPTED, "{body}");
    w.settled(&id).await;
    let results = w.results(&id).await;
    let output = results.last().unwrap()["output"].as_str().unwrap();
    assert!(output.contains("koalafix73"), "{output}");
    assert!(output.contains("\"kind\":\"tool.result\""), "{output}");
}

#[tokio::test]
async fn history_scope_keeps_only_the_predecessor_events_inherited_at_handover() {
    let w = common::agent::world_with(
        vec![Reply::text("root ready"), Reply::text("root resumed")],
        vec![
            Reply::text("successor ready"),
            Reply::tool(
                "history-1",
                "thread_search",
                json!({"query": "harborflag", "scope": "history"}),
            ),
            Reply::text("found it"),
        ],
        LEASE,
        hearth_control::models::ModelKind::OpenaiCompatible,
    )
    .await;
    let root = w.start("harborflag BEFORE_HANDOVER", json!({})).await;
    w.settled(&root).await;
    let (status, successor) = w
        .call(
            &w.alice,
            "POST",
            &format!("/api/v1/threads/{root}/successor"),
            Some(json!({"model": "small", "message": "Continue."})),
        )
        .await;
    assert_eq!(status, StatusCode::CREATED, "{successor}");
    let next = successor["id"].as_str().unwrap();
    w.settled(next).await;
    let (status, body) = w
        .call(
            &w.alice,
            "POST",
            &format!("/api/v1/threads/{root}/messages"),
            Some(json!({"text": "harborflag AFTER_HANDOVER"})),
        )
        .await;
    assert_eq!(status, StatusCode::ACCEPTED, "{body}");
    w.settled(&root).await;
    let (status, body) = w
        .call(
            &w.alice,
            "POST",
            &format!("/api/v1/threads/{next}/messages"),
            Some(json!({"text": "Find the earlier marker."})),
        )
        .await;
    assert_eq!(status, StatusCode::ACCEPTED, "{body}");
    w.settled(next).await;
    let results = w.results(next).await;
    let output = results.last().unwrap()["output"].as_str().unwrap();
    assert!(output.contains("BEFORE_HANDOVER"), "{output}");
    assert!(output.contains(&root), "{output}");
    assert!(!output.contains("AFTER_HANDOVER"), "{output}");
}

#[tokio::test]
async fn history_scope_reads_redacted_journal_text() {
    let key = format!(
        "AKIA{}",
        (0..16)
            .map(|i| b"ABCDEFGHIJKLMNOPQRSTUVWXYZ234567"[(i * 7 + 3) % 32] as char)
            .collect::<String>()
    );
    let w = world(
        vec![
            Reply::text("recorded"),
            Reply::tool(
                "history-1",
                "thread_search",
                json!({"query": "otterquill", "scope": "history"}),
            ),
            Reply::text("found it"),
        ],
        LEASE,
    )
    .await;
    let id = w
        .start(&format!("otterquill: the key is {key}"), json!({}))
        .await;
    w.settled(&id).await;
    let mut client = w.h.db.connect().await;
    install(&mut client, &RuleSet::embedded().unwrap())
        .await
        .unwrap();
    let draft = profiles::create_default(&mut client, &Principal::LocalAdmin)
        .await
        .unwrap();
    profiles::publish(&mut client, &Principal::LocalAdmin, draft.id)
        .await
        .unwrap();
    let (profile, matcher) = profiles::load(&client, draft.id).await.unwrap();
    let report = scan::scan_thread(
        &mut client,
        &profile,
        &matcher,
        Uuid::new_v4(),
        None,
        id.parse().unwrap(),
    )
    .await
    .unwrap();
    assert!(report.redacted() > 0, "{report:?}");
    let passages: Vec<String> = client
        .query(
            "SELECT text FROM history_search_passages WHERE thread_id = $1::text::uuid",
            &[&id],
        )
        .await
        .unwrap()
        .into_iter()
        .map(|row| row.get(0))
        .collect();
    assert!(
        passages
            .iter()
            .any(|text| text.contains("[REDACTED:aws-access-token]")),
        "{passages:?}"
    );
    assert!(
        passages.iter().all(|text| !text.contains(&key)),
        "index retained the redacted key"
    );
    let (status, body) = w
        .call(
            &w.alice,
            "POST",
            &format!("/api/v1/threads/{id}/messages"),
            Some(json!({"text": "Find the earlier record."})),
        )
        .await;
    assert_eq!(status, StatusCode::ACCEPTED, "{body}");
    w.settled(&id).await;
    let results = w.results(&id).await;
    let output = results.last().unwrap()["output"].as_str().unwrap();
    assert!(output.contains("otterquill"), "{output}");
    assert!(output.contains("[REDACTED:aws-access-token]"), "{output}");
    assert!(
        !output.contains(&key),
        "redacted source returned its original secret"
    );
    assert!(output.contains("\"kind\":\"user.message\""), "{output}");
}

/// Add a synthetic recorded event through the same journal table and counters.
async fn recorded_event(w: &World, id: &str, kind: &str, payload: Value) {
    let client = w.h.db.connect().await;
    client.execute(
        "WITH counter AS (UPDATE machine_event_counters SET seq = seq + 1 WHERE machine_id = (SELECT machine_id FROM threads WHERE id = $1::text::uuid) RETURNING machine_id, seq)
         INSERT INTO thread_events (thread_id, seq, machine_id, machine_seq, actor_kind, kind, payload)
         SELECT $1::text::uuid, (SELECT coalesce(max(seq), 0) + 1 FROM thread_events WHERE thread_id = $1::text::uuid), counter.machine_id, counter.seq, 'system', $2, $3 FROM counter",
        &[&id, &kind, &payload],
    ).await.unwrap();
}

#[tokio::test]
async fn history_scope_returns_multiple_matching_passages_from_one_event() {
    let w = world(
        vec![
            Reply::text("recorded"),
            Reply::tool(
                "history-many",
                "thread_search",
                json!({"query":"redpanda", "scope":"history"}),
            ),
            Reply::text("finished"),
        ],
        LEASE,
    )
    .await;
    let id = w.start("Record the diagnostic.", json!({})).await;
    w.settled(&id).await;
    let text = format!(
        "redpanda FIRST_SEGMENT {} redpanda SECOND_SEGMENT",
        "filler ".repeat(800)
    );
    recorded_event(
        &w,
        &id,
        "tool.result",
        json!({"tool":"bash", "output":text}),
    )
    .await;
    let (status, body) = w
        .call(
            &w.alice,
            "POST",
            &format!("/api/v1/threads/{id}/messages"),
            Some(json!({"text":"Find the errors."})),
        )
        .await;
    assert_eq!(status, StatusCode::ACCEPTED, "{body}");
    w.settled(&id).await;
    let results = w.results(&id).await;
    let output = results.last().unwrap()["output"].as_str().unwrap();
    assert!(output.contains("FIRST_SEGMENT"), "{output}");
    assert!(output.contains("SECOND_SEGMENT"), "{output}");
}

#[tokio::test]
async fn history_scope_searches_recorded_human_notes() {
    let w = world(
        vec![
            Reply::text("recorded"),
            Reply::tool(
                "history-note",
                "thread_search",
                json!({"query":"kestrelmemo", "scope":"history"}),
            ),
            Reply::text("finished"),
        ],
        LEASE,
    )
    .await;
    let id = w.start("Start the work.", json!({})).await;
    w.settled(&id).await;
    recorded_event(
        &w,
        &id,
        "user.note",
        json!({"text":"kestrelmemo was directed to a teammate"}),
    )
    .await;
    let (status, body) = w
        .call(
            &w.alice,
            "POST",
            &format!("/api/v1/threads/{id}/messages"),
            Some(json!({"text":"Find the earlier note."})),
        )
        .await;
    assert_eq!(status, StatusCode::ACCEPTED, "{body}");
    w.settled(&id).await;
    let results = w.results(&id).await;
    let output = results.last().unwrap()["output"].as_str().unwrap();
    assert!(
        output.contains("kestrelmemo was directed to a teammate"),
        "{output}"
    );
    assert!(output.contains("\"kind\":\"user.note\""), "{output}");
}

#[tokio::test]
async fn history_scope_caps_evidence_to_leave_room_for_a_small_model() {
    let w = common::agent::world_windowed(
        vec![
            Reply::text("recorded"),
            Reply::tool(
                "history-limit",
                "thread_search",
                json!({"query":"ferretmarker", "scope":"history", "limit":20}),
            ),
            Reply::text("finished"),
        ],
        LEASE,
        9_000,
    )
    .await;
    let id = w.start("Start the work.", json!({})).await;
    w.settled(&id).await;
    for i in 0..8 {
        let text = format!("ferretmarker {i} {}", "filler ".repeat(500));
        recorded_event(
            &w,
            &id,
            "tool.result",
            json!({"tool":"bash", "output":text}),
        )
        .await;
    }
    let (status, body) = w
        .call(
            &w.alice,
            "POST",
            &format!("/api/v1/threads/{id}/messages"),
            Some(json!({"text":"Find the marker."})),
        )
        .await;
    assert_eq!(status, StatusCode::ACCEPTED, "{body}");
    let settled = w.settled(&id).await;
    let results = w.results(&id).await;
    let output = results
        .iter()
        .find(|p| p["call_id"] == "history-limit")
        .unwrap()["output"]
        .as_str()
        .unwrap();
    assert!(output.len() <= 4_000, "{} bytes", output.len());
    assert!(
        w.kinds(&id)
            .await
            .iter()
            .any(|kind| kind == "turn.completed"),
        "{settled}"
    );
    assert_eq!(
        w.chat.remaining(),
        0,
        "the agent should receive the search result and answer"
    );
}

#[tokio::test]
async fn history_scope_does_not_fill_the_result_limit_with_the_same_overlap_match() {
    let w = world(
        vec![
            Reply::text("recorded"),
            Reply::tool(
                "history-overlap",
                "thread_search",
                json!({"query":"overlapmatch", "scope":"history", "limit":2}),
            ),
            Reply::text("finished"),
        ],
        LEASE,
    )
    .await;
    let id = w.start("Start the work.", json!({})).await;
    w.settled(&id).await;
    recorded_event(
        &w,
        &id,
        "tool.result",
        json!({"tool":"bash", "output":"overlapmatch OLDER_SOURCE"}),
    )
    .await;
    let text = format!(
        "{} overlapmatch NEWER_SOURCE {}",
        "x ".repeat(205),
        "y ".repeat(200)
    );
    recorded_event(
        &w,
        &id,
        "tool.result",
        json!({"tool":"bash", "output":text}),
    )
    .await;
    let (status, body) = w
        .call(
            &w.alice,
            "POST",
            &format!("/api/v1/threads/{id}/messages"),
            Some(json!({"text":"Find the matching records."})),
        )
        .await;
    assert_eq!(status, StatusCode::ACCEPTED, "{body}");
    w.settled(&id).await;
    let results = w.results(&id).await;
    let output = results.last().unwrap()["output"].as_str().unwrap();
    assert!(output.contains("OLDER_SOURCE"), "{output}");
    assert!(output.contains("NEWER_SOURCE"), "{output}");
}

#[tokio::test]
async fn history_scope_finds_a_quoted_phrase_across_a_passage_boundary() {
    let phrase = (0..25)
        .map(|i| format!("word{i:02}"))
        .collect::<Vec<_>>()
        .join(" ");
    let w = world(
        vec![
            Reply::text("recorded"),
            Reply::tool(
                "history-phrase",
                "thread_search",
                json!({"query":format!("\"{phrase}\""), "scope":"history"}),
            ),
            Reply::text("finished"),
        ],
        LEASE,
    )
    .await;
    let id = w.start("Start the work.", json!({})).await;
    w.settled(&id).await;
    let text = format!("{}{} end", "filler ".repeat(90), phrase);
    recorded_event(
        &w,
        &id,
        "tool.result",
        json!({"tool":"bash", "output":text}),
    )
    .await;
    let (status, body) = w
        .call(
            &w.alice,
            "POST",
            &format!("/api/v1/threads/{id}/messages"),
            Some(json!({"text":"Find the exact phrase."})),
        )
        .await;
    assert_eq!(status, StatusCode::ACCEPTED, "{body}");
    w.settled(&id).await;
    let results = w.results(&id).await;
    let output = results.last().unwrap()["output"].as_str().unwrap();
    assert!(output.contains(&phrase), "{output}");
    assert!(output.contains("\"kind\":\"tool.result\""), "{output}");
}

#[tokio::test]
async fn history_scope_finds_a_long_phrase_across_an_index_passage_boundary() {
    // Indexed passages start every 384 characters. This phrase starts at
    // character 384 and ends past 512, so no indexed passage holds it whole;
    // the longer query's wider overlap in the journal scan does.
    let phrase = (0..30)
        .map(|i| format!("word{i:02}"))
        .collect::<Vec<_>>()
        .join(" ");
    let query = format!("\"{phrase}\"");
    assert!(query.chars().count() > 128);
    let w = world(
        vec![
            Reply::text("recorded"),
            Reply::tool(
                "history-long-phrase",
                "thread_search",
                json!({"query":query, "scope":"history"}),
            ),
            Reply::text("finished"),
        ],
        LEASE,
    )
    .await;
    let id = w.start("Start the work.", json!({})).await;
    w.settled(&id).await;
    let text = format!("{} {phrase} end", "f".repeat(382));
    recorded_event(
        &w,
        &id,
        "tool.result",
        json!({"tool":"bash", "output":text}),
    )
    .await;
    let (status, body) = w
        .call(
            &w.alice,
            "POST",
            &format!("/api/v1/threads/{id}/messages"),
            Some(json!({"text":"Find the long phrase."})),
        )
        .await;
    assert_eq!(status, StatusCode::ACCEPTED, "{body}");
    w.settled(&id).await;
    let results = w.results(&id).await;
    let output = results.last().unwrap()["output"].as_str().unwrap();
    // A miss echoes the query, phrase included; only the event has " end".
    assert!(output.contains(&format!("{phrase} end")), "{output}");
}

#[tokio::test]
async fn indexed_history_matches_the_journal_scan_for_each_event_kind() {
    let w = world(vec![Reply::text("ready")], LEASE).await;
    let id = w.start("kindneedle opening request", json!({})).await;
    w.settled(&id).await;
    let events = [
        (
            "user.note",
            json!({"text":"kindneedle note", "source":"console"}),
        ),
        (
            "assistant.message",
            json!({"text":"kindneedle reply", "tool_calls":[
                {"id":"callseven", "name":"bash", "arguments":"{\"cmd\":\"kindneedle\"}"},
                {"id":"calleight", "name":"thread_search", "arguments":"{\"query\":\"hiddenneedle\"}"}
            ]}),
        ),
        (
            "tool.result",
            json!({"tool":"bash", "output":"kindneedle src/lib.rs"}),
        ),
        (
            "tool.result",
            json!({"tool":"thread_search", "output":"hiddenneedle"}),
        ),
        (
            "verify.failed",
            json!({"command":"cargo test kindneedle", "output":"exit 101"}),
        ),
        (
            "turn.failed",
            json!({"error":"kindneedle timeout", "code":"deadline"}),
        ),
        (
            "approval.requested",
            json!({"detail":"kindneedle approval"}),
        ),
    ];
    for (kind, payload) in events {
        recorded_event(&w, &id, kind, payload).await;
    }
    let client = w.h.db.connect().await;
    let thread: Uuid = id.parse().unwrap();
    for query in [
        "kindneedle",
        "kindneedle -timeout",
        "\"src lib rs\"",
        "callseven",
        "console",
        "deadline",
        "hiddenneedle",
    ] {
        let journal = search_rows(&client, JOURNAL_SEARCH, thread, query).await;
        let indexed = search_rows(&client, INDEXED_SEARCH, thread, query).await;
        assert_eq!(journal, indexed, "query {query:?}");
        assert_eq!(
            journal.is_empty(),
            query == "hiddenneedle",
            "query {query:?}: {journal:?}"
        );
    }
}

#[tokio::test]
async fn history_scope_returns_passages_with_json_escaped_control_characters() {
    let w = world(
        vec![
            Reply::text("recorded"),
            Reply::tool(
                "history-controls",
                "thread_search",
                json!({"query":"badgercontrol", "scope":"history"}),
            ),
            Reply::text("finished"),
        ],
        LEASE,
    )
    .await;
    let id = w.start("Start the work.", json!({})).await;
    w.settled(&id).await;
    let text = format!("badgercontrol {}", "\u{1}".repeat(750));
    recorded_event(
        &w,
        &id,
        "tool.result",
        json!({"tool":"bash", "output":text}),
    )
    .await;
    let (status, body) = w
        .call(
            &w.alice,
            "POST",
            &format!("/api/v1/threads/{id}/messages"),
            Some(json!({"text":"Find the control record."})),
        )
        .await;
    assert_eq!(status, StatusCode::ACCEPTED, "{body}");
    w.settled(&id).await;
    let results = w.results(&id).await;
    let output = results.last().unwrap()["output"].as_str().unwrap();
    assert!(output.contains("badgercontrol"), "{output}");
    assert!(output.len() <= 4_000, "{} bytes", output.len());
}

#[tokio::test]
async fn history_scope_searches_other_recorded_journal_events() {
    let w = world(
        vec![
            Reply::text("recorded"),
            Reply::tool(
                "history-review",
                "thread_search",
                json!({"query":"robinreview", "scope":"history"}),
            ),
            Reply::text("finished"),
        ],
        LEASE,
    )
    .await;
    let id = w.start("Start the work.", json!({})).await;
    w.settled(&id).await;
    recorded_event(
        &w,
        &id,
        "review.comment",
        json!({"body":"robinreview calls out the stale assumption"}),
    )
    .await;
    let (status, body) = w
        .call(
            &w.alice,
            "POST",
            &format!("/api/v1/threads/{id}/messages"),
            Some(json!({"text":"Find the review."})),
        )
        .await;
    assert_eq!(status, StatusCode::ACCEPTED, "{body}");
    w.settled(&id).await;
    let results = w.results(&id).await;
    let output = results.last().unwrap()["output"].as_str().unwrap();
    assert!(
        output.contains("robinreview calls out the stale assumption"),
        "{output}"
    );
    assert!(output.contains("\"kind\":\"review.comment\""), "{output}");
}

#[tokio::test]
async fn history_scope_does_not_find_its_own_prior_search_calls_or_results() {
    let w = world(
        vec![
            Reply::text("recorded"),
            Reply::tool(
                "history-echo-1",
                "thread_search",
                json!({"query":"echosearchonly", "scope":"history"}),
            ),
            Reply::text("finished"),
            Reply::tool(
                "history-echo-2",
                "thread_search",
                json!({"query":"echosearchonly", "scope":"history"}),
            ),
            Reply::text("finished"),
        ],
        LEASE,
    )
    .await;
    let id = w.start("Start the work.", json!({})).await;
    w.settled(&id).await;
    for _ in 0..2 {
        let (status, body) = w
            .call(
                &w.alice,
                "POST",
                &format!("/api/v1/threads/{id}/messages"),
                Some(json!({"text":"Search the history."})),
            )
            .await;
        assert_eq!(status, StatusCode::ACCEPTED, "{body}");
        w.settled(&id).await;
    }
    let results = w.results(&id).await;
    let output = results.last().unwrap()["output"].as_str().unwrap();
    assert!(output.starts_with("No journal passage matches"), "{output}");
}

#[tokio::test]
async fn history_scope_keeps_a_distinct_match_after_an_overlapping_match() {
    let w = world(
        vec![
            Reply::text("recorded"),
            Reply::tool(
                "history-distinct",
                "thread_search",
                json!({"query":"redfox", "scope":"history"}),
            ),
            Reply::text("finished"),
        ],
        LEASE,
    )
    .await;
    let id = w.start("Start the work.", json!({})).await;
    w.settled(&id).await;
    let mut text = format!("{} redfox FIRST_MATCH ", "x ".repeat(205));
    while text.len() < 700 {
        text.push_str("x ");
    }
    text.push_str(" redfox SECOND_MATCH ");
    text.push_str(&"x ".repeat(100));
    recorded_event(
        &w,
        &id,
        "tool.result",
        json!({"tool":"bash", "output":text}),
    )
    .await;
    let (status, body) = w
        .call(
            &w.alice,
            "POST",
            &format!("/api/v1/threads/{id}/messages"),
            Some(json!({"text":"Find both matches."})),
        )
        .await;
    assert_eq!(status, StatusCode::ACCEPTED, "{body}");
    w.settled(&id).await;
    let results = w.results(&id).await;
    let output = results.last().unwrap()["output"].as_str().unwrap();
    assert!(output.contains("FIRST_MATCH"), "{output}");
    assert!(output.contains("SECOND_MATCH"), "{output}");
}

#[tokio::test]
async fn history_scope_finds_recorded_tool_change_metadata() {
    let w = world(
        vec![
            Reply::text("recorded"),
            Reply::tool(
                "history-change",
                "thread_search",
                json!({"query":"robinpatch", "scope":"history"}),
            ),
            Reply::text("finished"),
        ],
        LEASE,
    )
    .await;
    let id = w.start("Start the work.", json!({})).await;
    w.settled(&id).await;
    recorded_event(&w, &id, "tool.result", json!({"tool":"bash", "output":"", "changes":[{"path":"src/robinpatch", "after_sha256":"abc"}]})).await;
    let (status, body) = w
        .call(
            &w.alice,
            "POST",
            &format!("/api/v1/threads/{id}/messages"),
            Some(json!({"text":"Find the changed file."})),
        )
        .await;
    assert_eq!(status, StatusCode::ACCEPTED, "{body}");
    w.settled(&id).await;
    let results = w.results(&id).await;
    let output = results.last().unwrap()["output"].as_str().unwrap();
    assert!(output.contains("src/robinpatch"), "{output}");
    assert!(output.contains("\"kind\":\"tool.result\""), "{output}");
}

#[tokio::test]
async fn history_scope_never_matches_a_phrase_across_search_representations() {
    let w = world(
        vec![
            Reply::text("recorded"),
            Reply::tool(
                "history-phrase-boundary",
                "thread_search",
                json!({"query":"\"bash start\"", "scope":"history"}),
            ),
            Reply::text("finished"),
        ],
        LEASE,
    )
    .await;
    let id = w.start("Start the work.", json!({})).await;
    w.settled(&id).await;
    recorded_event(
        &w,
        &id,
        "tool.result",
        json!({"tool":"bash", "output":"start end"}),
    )
    .await;
    let (status, body) = w
        .call(
            &w.alice,
            "POST",
            &format!("/api/v1/threads/{id}/messages"),
            Some(json!({"text":"Find the exact phrase."})),
        )
        .await;
    assert_eq!(status, StatusCode::ACCEPTED, "{body}");
    w.settled(&id).await;
    let results = w.results(&id).await;
    let output = results.last().unwrap()["output"].as_str().unwrap();
    assert!(output.starts_with("No journal passage matches"), "{output}");
}

#[tokio::test]
async fn history_scope_finds_recorded_tool_call_identifiers() {
    let w = world(
        vec![
            Reply::text("recorded"),
            Reply::tool(
                "history-call-id",
                "thread_search",
                json!({"query":"ibiscall90", "scope":"history"}),
            ),
            Reply::text("finished"),
        ],
        LEASE,
    )
    .await;
    let id = w.start("Start the work.", json!({})).await;
    w.settled(&id).await;
    recorded_event(
        &w,
        &id,
        "assistant.message",
        json!({"text":"", "tool_calls":[{"name":"bash", "id":"ibiscall90", "arguments":"{}"}]}),
    )
    .await;
    let (status, body) = w
        .call(
            &w.alice,
            "POST",
            &format!("/api/v1/threads/{id}/messages"),
            Some(json!({"text":"Find the tool call."})),
        )
        .await;
    assert_eq!(status, StatusCode::ACCEPTED, "{body}");
    w.settled(&id).await;
    let results = w.results(&id).await;
    let output = results.last().unwrap()["output"].as_str().unwrap();
    assert!(output.contains("ibiscall90"), "{output}");
    assert!(
        output.contains("\"kind\":\"assistant.message\""),
        "{output}"
    );
}

#[tokio::test]
async fn history_scope_respects_filename_exclusions_across_search_representations() {
    let w = world(
        vec![
            Reply::text("recorded"),
            Reply::tool(
                "history-negative-path",
                "thread_search",
                json!({"query":"needle -foo.rs", "scope":"history"}),
            ),
            Reply::text("finished"),
        ],
        LEASE,
    )
    .await;
    let id = w.start("Start the work.", json!({})).await;
    w.settled(&id).await;
    recorded_event(
        &w,
        &id,
        "tool.result",
        json!({"tool":"bash", "output":"needle foo.rs"}),
    )
    .await;
    let (status, body) = w
        .call(
            &w.alice,
            "POST",
            &format!("/api/v1/threads/{id}/messages"),
            Some(json!({"text":"Find a different record."})),
        )
        .await;
    assert_eq!(status, StatusCode::ACCEPTED, "{body}");
    w.settled(&id).await;
    let results = w.results(&id).await;
    let output = results.last().unwrap()["output"].as_str().unwrap();
    assert!(output.starts_with("No journal passage matches"), "{output}");
}

#[tokio::test]
async fn history_scope_does_not_exclude_an_artificial_boundary_phrase() {
    let w = world(
        vec![
            Reply::text("recorded"),
            Reply::tool(
                "history-negative-phrase",
                "thread_search",
                json!({"query":"needle -\"bash start\"", "scope":"history"}),
            ),
            Reply::text("finished"),
        ],
        LEASE,
    )
    .await;
    let id = w.start("Start the work.", json!({})).await;
    w.settled(&id).await;
    recorded_event(
        &w,
        &id,
        "tool.result",
        json!({"tool":"bash", "output":"start needle end"}),
    )
    .await;
    let (status, body) = w
        .call(
            &w.alice,
            "POST",
            &format!("/api/v1/threads/{id}/messages"),
            Some(json!({"text":"Find the record."})),
        )
        .await;
    assert_eq!(status, StatusCode::ACCEPTED, "{body}");
    w.settled(&id).await;
    let results = w.results(&id).await;
    let output = results.last().unwrap()["output"].as_str().unwrap();
    assert!(output.contains("start needle end"), "{output}");
    assert!(output.contains("\"kind\":\"tool.result\""), "{output}");
}

#[tokio::test]
async fn indexed_history_matches_original_during_concurrent_appends() {
    use std::sync::Arc;
    use tokio::sync::Barrier;
    use tokio_postgres::IsolationLevel;

    let w = world(vec![Reply::text("ready")], LEASE).await;
    let id = w.start("concurrentneedle initial", json!({})).await;
    w.settled(&id).await;
    let thread: Uuid = id.parse().unwrap();
    let barrier = Arc::new(Barrier::new(2));
    let reader_barrier = barrier.clone();
    let writer = async {
        for n in 0..20 {
            barrier.wait().await;
            recorded_event(
                &w,
                &id,
                "user.note",
                json!({"text": format!("concurrentneedle {n}")}),
            )
            .await;
            barrier.wait().await;
        }
    };
    let reader = async {
        let mut client = w.h.db.connect().await;
        for _ in 0..20 {
            reader_barrier.wait().await;
            let tx = client
                .build_transaction()
                .isolation_level(IsolationLevel::RepeatableRead)
                .start()
                .await
                .unwrap();
            let baseline = search_rows(&tx, JOURNAL_SEARCH, thread, "concurrentneedle").await;
            let indexed = search_rows(&tx, INDEXED_SEARCH, thread, "concurrentneedle").await;
            assert!(!baseline.is_empty());
            assert_eq!(
                baseline, indexed,
                "indexed search diverged within one snapshot"
            );
            tx.commit().await.unwrap();
            reader_barrier.wait().await;
        }
    };
    tokio::join!(writer, reader);
}
