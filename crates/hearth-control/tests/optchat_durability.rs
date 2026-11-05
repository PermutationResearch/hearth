//! PostgreSQL OptChat consistency and journal-backed history. Scripted models;
//! no guest boot, paid model request or production platform claim.
mod common;

use std::time::Duration;

use axum::http::StatusCode;
use common::harness::Harness;
use hearth_control::memory;
use hearth_control::models::{ModelConfig, ModelKind, Models};
use hearth_control::threads::Threads;
use hearth_optchat::{Limits, LogEntry, MessageKind};
use hearth_testmodel::{Reply, ScriptedModel};
use serde_json::{Value, json};
use uuid::Uuid;

fn model(name: &str, server: &ScriptedModel) -> ModelConfig {
    ModelConfig {
        name: name.into(),
        kind: ModelKind::OpenaiCompatible,
        base_url: server.base_url(),
        model: format!("{name}-v1"),
        key_file: None,
        input_usd_per_mtok: 3.0,
        output_usd_per_mtok: 15.0,
        cache_read_usd_per_mtok: 0.3,
        cache_write_usd_per_mtok: 3.75,
        context_window_tokens: Some(32_000),
        max_output_tokens: 1024,
        timeout_secs: 10,
        prompt_cache: None,
        edit_format: None,
    }
}

struct World {
    h: Harness,
    chat: ScriptedModel,
    compressor: ScriptedModel,
    alice: String,
    lease: Duration,
}

impl World {
    async fn new(chat: Vec<Reply>, summaries: Vec<Reply>) -> Self {
        let chat = ScriptedModel::start(chat).await.unwrap();
        let compressor = ScriptedModel::start(summaries).await.unwrap();
        let configs = vec![model("chat", &chat), model("small", &compressor)];
        let lease = Duration::from_millis(1_500);
        let h = Harness::with_threads(move |pool| {
            Threads::new(
                pool,
                Models::from_config(&configs, Some("chat"), Some("small")).unwrap(),
                lease,
            )
        })
        .await;
        let admin = h.login("root-admin").await;
        let alice = h.login("alice").await;
        let (status, body, _) = h
            .call(
                "POST",
                "/api/v1/teams",
                Some(&admin),
                Some(json!({"slug":"acme", "name":"Acme"})),
            )
            .await;
        assert_eq!(status, StatusCode::CREATED, "{body}");
        let (status, body, _) = h
            .call(
                "POST",
                "/api/v1/teams/acme/members",
                Some(&admin),
                Some(json!({"email":"alice@example.test", "role":"member"})),
            )
            .await;
        assert!(status.is_success(), "{body}");
        let (status, body, _) = h
            .call(
                "POST",
                "/api/v1/teams/acme/machines",
                Some(&alice),
                Some(json!({"name":"dev", "image":"ubuntu"})),
            )
            .await;
        assert_eq!(status, StatusCode::CREATED, "{body}");
        Self {
            h,
            chat,
            compressor,
            alice,
            lease,
        }
    }

    async fn start(&self, text: &str) -> Uuid {
        let (status, body, _) = self
            .h
            .call(
                "POST",
                "/api/v1/teams/acme/machines/dev/threads",
                Some(&self.alice),
                Some(json!({"message":text})),
            )
            .await;
        assert_eq!(status, StatusCode::CREATED, "{body}");
        self.h.app.threads.idle_for_tests().await;
        body["id"].as_str().unwrap().parse().unwrap()
    }

    async fn send(&self, id: Uuid, text: &str) {
        let (status, body, _) = self
            .h
            .call(
                "POST",
                &format!("/api/v1/threads/{id}/messages"),
                Some(&self.alice),
                Some(json!({"text":text})),
            )
            .await;
        assert_eq!(status, StatusCode::ACCEPTED, "{body}");
    }

    async fn journal(&self, id: Uuid) -> Vec<Value> {
        self.h.db.connect().await.query(
            "SELECT jsonb_build_object('seq',seq,'kind',kind,'payload',payload) FROM thread_events WHERE thread_id=$1 ORDER BY seq",
            &[&id]).await.unwrap().iter().map(|row| row.get(0)).collect()
    }
}

#[tokio::test]
async fn a_memory_read_during_a_concurrent_commit_observes_one_committed_version() {
    let w = World::new(vec![Reply::text("first answer")], vec![]).await;
    let id = w.start("first question").await;
    let mut writer = w.h.db.connect().await;
    let mut tree = memory::load(&writer, id, Limits::default()).await.unwrap();
    let before = tree.len();
    let tx = writer.transaction().await.unwrap();
    tx.batch_execute("LOCK TABLE thread_memory_view IN ACCESS EXCLUSIVE MODE")
        .await
        .unwrap();
    let reader = w.h.db.connect().await;
    let pid: i32 = reader
        .query_one("SELECT pg_backend_pid()", &[])
        .await
        .unwrap()
        .get(0);
    let read = tokio::spawn(async move { memory::load(&reader, id, Limits::default()).await });
    let observer = w.h.db.connect().await;
    let blocked = tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            let blocked: bool = observer.query_one(
                "SELECT EXISTS(SELECT 1 FROM pg_locks WHERE pid=$1 AND relation='thread_memory_view'::regclass AND NOT granted)",
                &[&pid]).await.unwrap().get(0);
            if blocked { break; }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    }).await;
    if blocked.is_err() {
        tx.rollback().await.unwrap();
        let _ = read.await;
        panic!("reader never reached the controlled concurrent-writer boundary");
    }
    memory::append(
        &tx,
        id,
        &mut tree,
        vec![LogEntry::new(
            MessageKind::User,
            "a concurrently committed message",
            42,
        )],
    )
    .await
    .unwrap();
    tx.commit().await.unwrap();
    let loaded = tokio::time::timeout(Duration::from_secs(5), read)
        .await
        .expect("reader did not finish after writer commit")
        .unwrap();
    let loaded = loaded.expect("one load must not combine an old log with a newly committed view");
    assert!(loaded.len() == before || loaded.len() == before + 1);
    assert_eq!(
        memory::load(&observer, id, Limits::default())
            .await
            .unwrap()
            .len(),
        before + 1
    );
}

#[tokio::test]
async fn summarized_history_is_recoverable_through_zoom_and_survives_reload() {
    let original = format!(
        "history-start {} history-tail-signature",
        "original detailed evidence ".repeat(100)
    );
    let w = World::new(
        vec![
            Reply::text("first answer"),
            Reply::tool("recover-history", "zoom", json!({"id":0,"n":1})),
            Reply::text("history recovered").expecting("history-tail-signature"),
        ],
        vec![Reply::text("user: SUMMARY-OF-THE-HISTORY")],
    )
    .await;
    let id = w.start(&original).await;
    let before = w.journal(id).await;
    w.send(id, "recover the original history").await;
    w.h.app.threads.idle_for_tests().await;
    assert_eq!(w.compressor.requests().len(), 1);
    let requests = w.chat.requests();
    assert_eq!(requests.len(), 3);
    let compact = requests[1].body["messages"][1]["content"].as_str().unwrap();
    assert!(compact.contains("SUMMARY-OF-THE-HISTORY"), "{compact}");
    assert!(
        !compact.contains("history-tail-signature"),
        "the summary must actually hide the raw history"
    );
    let recovered = requests[2].body.to_string();
    assert!(
        recovered.contains("history-tail-signature"),
        "zoom lost the original history"
    );
    assert_eq!(
        w.chat.remaining(),
        0,
        "the zoom result must satisfy the next scripted model request"
    );
    let after = w.journal(id).await;
    assert_eq!(
        &after[..before.len()],
        before.as_slice(),
        "summarization rewrote historical journal events"
    );
    let first = w.h.db.connect().await;
    let tree = memory::load(&first, id, Limits::default()).await.unwrap();
    let state = tree.state();
    drop(first);
    let fresh = w.h.db.connect().await;
    let reloaded = memory::load(&fresh, id, Limits::default()).await.unwrap();
    assert_eq!(
        reloaded.state(),
        state,
        "a fresh control-plane connection refolded the view"
    );
    assert_eq!(
        memory::message(&fresh, id, 0).await.unwrap(),
        Some(format!("user: {original}"))
    );
}

#[tokio::test]
async fn concurrent_client_messages_are_admitted_once_or_explicitly_refused() {
    let w = World::new(
        vec![
            Reply::text("first answer"),
            Reply::text("a slow acknowledgement ".repeat(8)).slow(200),
            Reply::text("retry acknowledged"),
        ],
        vec![],
    )
    .await;
    let id = w.start("initial question").await;
    let route = format!("/api/v1/threads/{id}/messages");
    let a = json!({"text":"concurrent-writer-a"});
    let b = json!({"text":"concurrent-writer-b"});
    let (a, b) = tokio::join!(
        w.h.call("POST", &route, Some(&w.alice), Some(a)),
        w.h.call("POST", &route, Some(&w.alice), Some(b)),
    );
    let accepted = [a.0, b.0]
        .into_iter()
        .filter(|s| *s == StatusCode::ACCEPTED)
        .count();
    let refused = [a.0, b.0]
        .into_iter()
        .filter(|s| *s == StatusCode::CONFLICT)
        .count();
    assert_eq!((accepted, refused), (1, 1), "a={a:?}, b={b:?}");
    w.h.app.threads.idle_for_tests().await;
    let retry = if a.0 == StatusCode::CONFLICT {
        "concurrent-writer-a"
    } else {
        "concurrent-writer-b"
    };
    w.send(id, retry).await;
    w.h.app.threads.idle_for_tests().await;
    let events = w.journal(id).await;
    for text in ["concurrent-writer-a", "concurrent-writer-b"] {
        assert_eq!(
            events
                .iter()
                .filter(|event| event["kind"] == "user.message" && event["payload"]["text"] == text)
                .count(),
            1,
            "a refused request must not enter the journal, and its later retry commits once"
        );
    }
    for (index, event) in events.iter().enumerate() {
        assert_eq!(event["seq"].as_u64(), Some(index as u64 + 1));
    }
    let client = w.h.db.connect().await;
    let tree = memory::load(&client, id, Limits::default()).await.unwrap();
    let mut recovered = String::new();
    for seq in 0..tree.len() {
        recovered.push_str(&memory::message(&client, id, seq).await.unwrap().unwrap());
    }
    for text in ["concurrent-writer-a", "concurrent-writer-b"] {
        assert_eq!(
            recovered.matches(text).count(),
            1,
            "memory lost or duplicated {text}"
        );
    }
}

#[tokio::test]
async fn interrupted_summarization_recovers_history_and_reports_the_abandoned_attempt() {
    let original = format!(
        "original-before-restart {} restart-tail-signature",
        "detailed evidence ".repeat(120)
    );
    let w = World::new(
        vec![
            Reply::text("first answer"),
            Reply::text("after restart").expecting("RECOVERED-SUMMARY"),
        ],
        vec![
            Reply::text("a summary that must never be installed ".repeat(12)).slow(200),
            Reply::text("user: RECOVERED-SUMMARY"),
        ],
    )
    .await;
    let id = w.start(&original).await;
    w.send(id, "continue after summarizing").await;
    tokio::time::timeout(Duration::from_secs(5), async {
        while w.compressor.requests().is_empty() {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("the scripted summary request never started");
    let before = w.journal(id).await;
    let old_call = before
        .iter()
        .find(|event| {
            event["kind"] == "context.compaction" && event["payload"]["state"] == "started"
        })
        .expect("summary start was not journaled")["payload"]["model_call"]
        .clone();
    w.h.app.threads.crash_for_tests().await;
    let configs = vec![model("chat", &w.chat), model("small", &w.compressor)];
    let next = Threads::new(
        w.h.db.pool.clone(),
        Models::from_config(&configs, Some("chat"), Some("small")).unwrap(),
        w.lease,
    );
    assert_eq!(
        next.recover().await.unwrap(),
        0,
        "a new process must wait for the old lease"
    );
    tokio::time::sleep(w.lease + Duration::from_millis(300)).await;
    assert_eq!(next.recover().await.unwrap(), 1);
    next.idle_for_tests().await;
    assert_eq!(
        next.recover().await.unwrap(),
        0,
        "recovery must be idempotent"
    );
    assert_eq!(
        w.compressor.requests().len(),
        1,
        "the interrupted summary is not reissued"
    );
    assert_eq!(w.chat.requests().len(), 1);
    assert_eq!(w.journal(id).await.last().unwrap()["kind"], "turn.failed");
    w.send(id, "start new work after reviewing the interrupted summary")
        .await;
    w.h.app.threads.idle_for_tests().await;
    let after = w.journal(id).await;
    assert_eq!(
        &after[..before.len()],
        before.as_slice(),
        "restart rewrote the journal prefix"
    );
    assert_eq!(
        after
            .iter()
            .filter(|event| event["kind"] == "turn.completed")
            .count(),
        2
    );
    assert_eq!(
        w.chat.remaining(),
        0,
        "the resumed turn must use the recovered summary"
    );
    let client = w.h.db.connect().await;
    assert_eq!(
        memory::message(&client, id, 0).await.unwrap(),
        Some(format!("user: {original}"))
    );
    let outcomes: Vec<String> = client
        .query(
            "SELECT outcome FROM model_calls WHERE thread_id=$1 AND purpose='compress' ORDER BY id",
            &[&id],
        )
        .await
        .unwrap()
        .iter()
        .map(|row| row.get(0))
        .collect();
    assert_eq!(
        outcomes,
        ["abandoned", "ok"],
        "the old model outcome is unknown, not silently successful"
    );
    let interrupted: Vec<_> = after
        .iter()
        .filter(|event| {
            event["kind"] == "context.compaction"
                && event["payload"]["model_call"] == old_call
                && event["payload"]["state"] == "failed"
                && event["payload"]["reason"] == "control_plane_restart"
        })
        .collect();
    assert_eq!(
        interrupted.len(),
        1,
        "an abandoned compaction needs one durable interrupted lifecycle outcome"
    );
}

#[tokio::test]
async fn summarization_stops_at_the_thread_budget_and_resumes_without_repeating_a_summary() {
    let original = "original budgeted history ".repeat(90);
    let w = World::new(
        vec![
            Reply::text("long first answer ".repeat(90)),
            Reply::text("after the budget raise"),
        ],
        vec![
            Reply::text("user: summarized the original history").with_usage(
                hearth_testmodel::Usage {
                    input_tokens: 100,
                    output_tokens: 0,
                    cache_read_tokens: 0,
                    cache_write_tokens: 0,
                },
            ),
            Reply::text("talk: summarized the first answer"),
        ],
    )
    .await;
    let id = w.start(&original).await;
    let route = format!("/api/v1/threads/{id}");
    let (status, body, _) =
        w.h.call(
            "PATCH",
            &route,
            Some(&w.alice),
            Some(json!({"token_budget":100})),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    w.send(id, "continue with the bounded compressor budget")
        .await;
    w.h.app.threads.idle_for_tests().await;
    assert_eq!(
        w.compressor.requests().len(),
        1,
        "a compressor that spends the thread budget must not start another model call"
    );
    assert_eq!(
        w.chat.requests().len(),
        1,
        "the main model cannot run past the budget either"
    );
    let (status, paused, _) = w.h.call("GET", &route, Some(&w.alice), None).await;
    assert_eq!(status, StatusCode::OK, "{paused}");
    assert_eq!(paused["state"], "waiting_budget");
    assert_eq!(paused["tokens_used"], 100);
    let (status, body, _) =
        w.h.call(
            "PATCH",
            &route,
            Some(&w.alice),
            Some(json!({"token_budget":2000})),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    w.send(id, "resume after the budget raise").await;
    w.h.app.threads.idle_for_tests().await;
    assert_eq!(
        w.compressor.requests().len(),
        2,
        "the previously committed summary must not be billed or generated again"
    );
    assert_eq!(w.chat.remaining(), 0);
    assert_eq!(
        memory::message(&w.h.db.connect().await, id, 0)
            .await
            .unwrap(),
        Some(format!("user: {original}"))
    );
}

#[tokio::test]
async fn rejected_inline_summary_keeps_usage_without_publishing_memory() {
    let original = "original summary evidence ".repeat(120);
    let w = World::new(
        vec![Reply::text("first answer")],
        vec![
            Reply::text("user: received summary").with_usage(hearth_testmodel::Usage {
                input_tokens: 100,
                output_tokens: 5,
                cache_read_tokens: 0,
                cache_write_tokens: 0,
            }),
        ],
    )
    .await;
    let id = w.start(&original).await;
    let db = w.h.db.connect().await;
    db.batch_execute("CREATE FUNCTION reject_summary() RETURNS trigger LANGUAGE plpgsql AS $$ BEGIN IF NEW.model_call IS NOT NULL THEN RAISE EXCEPTION 'injected summary publication failure'; END IF; RETURN NEW; END $$; CREATE TRIGGER reject_summary BEFORE INSERT ON thread_memory_nodes FOR EACH ROW EXECUTE FUNCTION reject_summary();").await.unwrap();
    w.send(id, "summarize the previous turn").await;
    w.h.app.threads.idle_for_tests().await;
    let call = db.query_one("SELECT outcome, input_tokens, output_tokens FROM model_calls WHERE thread_id = $1 AND purpose = 'compress'", &[&id]).await.unwrap();
    assert_eq!(call.get::<_, String>(0), "error");
    assert_eq!(call.get::<_, i64>(1), 100);
    assert_eq!(call.get::<_, i64>(2), 5);
    assert_eq!(
        db.query_one("SELECT tokens_used FROM threads WHERE id = $1", &[&id])
            .await
            .unwrap()
            .get::<_, i64>(0),
        105
    );
    assert_eq!(db.query_one("SELECT count(*) FROM thread_memory_nodes WHERE thread_id = $1 AND model_call IS NOT NULL", &[&id]).await.unwrap().get::<_, i64>(0), 0);
    assert_eq!(w.compressor.requests().len(), 1);
    assert_eq!(w.chat.requests().len(), 1);
    assert_eq!(w.journal(id).await.last().unwrap()["kind"], "turn.failed");
    assert_eq!(
        memory::message(&db, id, 0).await.unwrap(),
        Some(format!("user: {original}"))
    );
}

#[tokio::test]
async fn recovery_after_inline_summary_commit_does_not_charge_or_generate_it_twice() {
    let w = World::new(
        vec![Reply::text("first answer"), Reply::text("after recovery")],
        vec![
            Reply::text("user: durable summary").with_usage(hearth_testmodel::Usage {
                input_tokens: 100,
                output_tokens: 5,
                cache_read_tokens: 0,
                cache_write_tokens: 0,
            }),
        ],
    )
    .await;
    let id = w.start(&"original summary evidence ".repeat(120)).await;
    let mut blocker = w.h.db.connect().await;
    let barrier = blocker.transaction().await.unwrap();
    barrier
        .execute("SELECT pg_advisory_xact_lock(811029)", &[])
        .await
        .unwrap();
    let db = w.h.db.connect().await;
    db.batch_execute("CREATE FUNCTION hold_after_summary() RETURNS trigger LANGUAGE plpgsql AS $$ BEGIN IF NEW.kind = 'turn.started' AND EXISTS(SELECT 1 FROM model_calls WHERE thread_id = NEW.thread_id AND purpose = 'compress' AND outcome = 'ok') THEN PERFORM pg_advisory_xact_lock(811029); END IF; RETURN NEW; END $$; CREATE TRIGGER hold_after_summary BEFORE INSERT ON thread_events FOR EACH ROW EXECUTE FUNCTION hold_after_summary();").await.unwrap();
    w.send(id, "continue after summarizing").await;
    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            if db.query_one("SELECT EXISTS(SELECT 1 FROM pg_locks WHERE locktype = 'advisory' AND objid = 811029 AND NOT granted)", &[]).await.unwrap().get::<_, bool>(0) {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    }).await.expect("the run never reached the post-summary commit boundary");
    assert_eq!(
        db.query_one("SELECT tokens_used FROM threads WHERE id = $1", &[&id])
            .await
            .unwrap()
            .get::<_, i64>(0),
        105
    );
    w.h.app.threads.crash_for_tests().await;
    barrier.rollback().await.unwrap();
    db.batch_execute("DROP TRIGGER hold_after_summary ON thread_events")
        .await
        .unwrap();
    db.execute("UPDATE threads SET lease_expires_at = clock_timestamp() - interval '1 second' WHERE id = $1", &[&id]).await.unwrap();
    let configs = vec![model("chat", &w.chat), model("small", &w.compressor)];
    let next = Threads::new(
        w.h.db.pool.clone(),
        Models::from_config(&configs, Some("chat"), Some("small")).unwrap(),
        w.lease,
    );
    assert_eq!(next.recover().await.unwrap(), 1);
    next.idle_for_tests().await;
    assert_eq!(next.recover().await.unwrap(), 0);
    assert_eq!(w.compressor.requests().len(), 1);
    assert_eq!(w.chat.requests().len(), 2);
    assert_eq!(
        db.query_one("SELECT tokens_used FROM threads WHERE id = $1", &[&id])
            .await
            .unwrap()
            .get::<_, i64>(0),
        105
    );
    assert_eq!(
        db.query_one(
            "SELECT count(*) FROM model_calls WHERE thread_id = $1 AND purpose = 'compress'",
            &[&id]
        )
        .await
        .unwrap()
        .get::<_, i64>(0),
        1
    );
    assert_eq!(
        w.journal(id).await.last().unwrap()["kind"],
        "turn.completed"
    );
}
