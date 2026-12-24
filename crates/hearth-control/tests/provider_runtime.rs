#![cfg(feature = "synthetic-provider")]
//! Real Hearth HTTP, journal, approvals and verification around a synthetic loop.
use crate::common;

use axum::http::StatusCode;
use common::agent::{self, World};
use common::harness::Harness;
use common::sshd::TestSshd;
use hearth_control::models::ModelKind;
use hearth_control::sshexec::AgentKey;
use hearth_control::threads::{MachineAccess, SyntheticProgram, SyntheticStep, Threads};
use hearth_testmodel::{Reply, ScriptedModel};
use serde_json::{Value, json};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

async fn fixture(steps: Vec<SyntheticStep>) -> World {
    let program = SyntheticProgram::new(steps).unwrap();
    let chat = ScriptedModel::start(vec![]).await.unwrap();
    let compressor = ScriptedModel::start(vec![]).await.unwrap();
    let mut configs = vec![
        agent::model("chat", &chat),
        agent::model("small", &compressor),
    ];
    for config in &mut configs {
        config.kind = ModelKind::OpenaiResponses;
    }
    let deploys = Arc::new(AtomicUsize::new(0));
    let lease = Duration::from_secs(30);
    let mut parts = None;
    let h = Harness::with_threads_and_keys(|pool, keys| {
        let sshd = TestSshd::start(&keys.join("user_ca.pub"));
        let key = AgentKey::ensure(&sshd.dir.0.join("agent_ed25519")).unwrap();
        let threads = agent::service(pool, &configs, lease, &key, &sshd, &deploys)
            .with_synthetic_driver(program);
        parts = Some((sshd, key));
        threads
    })
    .await;
    let (sshd, key) = parts.unwrap();
    let admin = h.login("root-admin").await;
    let alice = h.login("alice").await;
    let bob = h.login("bob").await;
    let carol = h.login("carol").await;
    let w = World {
        h,
        sshd,
        chat,
        compressor,
        key,
        deploys,
        lease,
        admin,
        alice,
        bob,
        carol,
    };
    let (status, body) = w
        .call(
            &w.admin,
            "POST",
            "/api/v1/teams",
            Some(json!({"slug": "acme", "name": "Acme"})),
        )
        .await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    for email in ["alice@example.test", "bob@example.test"] {
        let (status, body) = w
            .call(
                &w.admin,
                "POST",
                "/api/v1/teams/acme/members",
                Some(json!({"email": email, "role": "member"})),
            )
            .await;
        assert!(status.is_success(), "{body}");
    }
    let (status, body) = w
        .call(
            &w.alice,
            "POST",
            "/api/v1/teams/acme/machines",
            Some(json!({"name": "dev", "image": "ubuntu"})),
        )
        .await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    w.grant("bob", "editor").await;
    let principal: String =
        w.h.db
            .connect()
            .await
            .query_one(
                "SELECT host_machine_name FROM machines WHERE name = 'dev'",
                &[],
            )
            .await
            .unwrap()
            .get(0);
    w.sshd.allow(&principal);
    w
}

fn replacement(w: &World, steps: Vec<SyntheticStep>) -> Threads {
    let mut configs = vec![
        agent::model("chat", &w.chat),
        agent::model("small", &w.compressor),
    ];
    for config in &mut configs {
        config.kind = ModelKind::OpenaiResponses;
    }
    let threads = agent::service(
        w.h.db.pool.clone(),
        &configs,
        w.lease,
        &w.key,
        &w.sshd,
        &w.deploys,
    )
    .with_synthetic_driver(SyntheticProgram::new(steps).unwrap());
    let access: Arc<dyn MachineAccess> = w.h.app.clone();
    threads.attach(Arc::downgrade(&access));
    threads
}

fn callback() -> SyntheticStep {
    SyntheticStep::HearthCallback {
        tool: "deploy".into(),
        arguments: json!({"env": "fixture"}),
    }
}

#[tokio::test]
async fn builtin_still_uses_its_existing_model_loop() {
    let w = agent::world(
        vec![Reply::text("built-in answer")],
        Duration::from_secs(30),
    )
    .await;
    let id = w.start("hello", json!({})).await;
    assert_eq!(w.settled(&id).await["state"], "idle");
    assert_eq!(w.chat.requests().len(), 1);
    assert!(
        w.kinds(&id)
            .await
            .iter()
            .all(|k| !k.starts_with("provider.step"))
    );
}

#[tokio::test]
async fn synthetic_text_is_durable_and_has_no_model_ledger_or_fabricated_usage() {
    let w = fixture(vec![
        SyntheticStep::Delay(Duration::from_secs(1)),
        SyntheticStep::Text("first".into()),
        SyntheticStep::Text("second".into()),
    ])
    .await;
    let id = w.start("hello", json!({"provider": "synthetic"})).await;
    let starter = w.thread(&id).await["started_by"]
        .as_str()
        .unwrap()
        .parse()
        .unwrap();
    let (_, mut live) =
        w.h.app
            .threads
            .subscribe(
                &w.h.app.control,
                &hearth_control::principal::Principal::User {
                    id: starter,
                    instance_admin: false,
                    via: hearth_control::principal::Via::Internal,
                },
                id.parse().unwrap(),
                0,
            )
            .await
            .unwrap();
    assert_eq!(w.settled(&id).await["state"], "idle");
    let events = w.events(&id).await;
    let texts: Vec<&str> = events
        .iter()
        .filter(|(k, _)| k == "assistant.message")
        .map(|(_, p)| p["text"].as_str().unwrap())
        .collect();
    assert_eq!(texts, vec!["first", "second"]);
    assert_eq!(
        events
            .iter()
            .filter(|(k, _)| k == "provider.step.completed")
            .count(),
        3
    );
    let mut deltas = Vec::new();
    let mut stream_order = Vec::new();
    while let Ok(event) = live.try_recv() {
        match event {
            hearth_control::threads::Live::Delta { text, .. } => {
                stream_order.push(format!("delta:{text}"));
                deltas.push(text);
            }
            hearth_control::threads::Live::Event(event) if event.kind == "assistant.message" => {
                stream_order.push(format!(
                    "message:{}",
                    event.payload["text"].as_str().unwrap()
                ));
            }
            _ => {}
        }
    }
    assert_eq!(deltas, vec!["first", "second"]);
    assert_eq!(
        stream_order,
        vec![
            "delta:first",
            "message:first",
            "delta:second",
            "message:second"
        ]
    );
    assert!(w.chat.requests().is_empty());
    assert!(w.compressor.requests().is_empty());
    let calls: i64 =
        w.h.db
            .connect()
            .await
            .query_one(
                "SELECT count(*) FROM model_calls WHERE thread_id = $1::text::uuid",
                &[&id],
            )
            .await
            .unwrap()
            .get(0);
    assert_eq!(calls, 0);
    assert_eq!(w.thread(&id).await["tokens_used"], 0);
}

#[tokio::test]
async fn hearth_callbacks_use_existing_starter_approval_without_double_execution() {
    let w = fixture(vec![callback(), SyntheticStep::Text("done".into())]).await;
    let first = w.start("do it", json!({"provider": "synthetic"})).await;
    assert_eq!(w.settled(&first).await["state"], "waiting_approval");
    let calls = w.calls(&first).await;
    let call = calls[0]["call_id"].as_str().unwrap();
    assert_eq!(
        w.decide(&w.bob, &first, call, "approve").await,
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        w.decide(&w.alice, &first, call, "deny").await,
        StatusCode::ACCEPTED
    );
    assert_eq!(w.settled(&first).await["state"], "idle");
    assert_eq!(w.deploys.load(Ordering::SeqCst), 0);
    let second = w.start("do it", json!({"provider": "synthetic"})).await;
    assert_eq!(w.settled(&second).await["state"], "waiting_approval");
    let calls = w.calls(&second).await;
    let call = calls[0]["call_id"].as_str().unwrap();
    assert_eq!(
        w.decide(&w.alice, &second, call, "approve").await,
        StatusCode::ACCEPTED
    );
    assert_eq!(w.settled(&second).await["state"], "idle");
    assert_eq!(w.deploys.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn cancellation_during_delay_prevents_later_callback_and_completion() {
    let w = fixture(vec![
        SyntheticStep::Delay(Duration::from_secs(2)),
        callback(),
        SyntheticStep::Text("late".into()),
    ])
    .await;
    let id = w.start("wait", json!({"provider": "synthetic"})).await;
    let mut delayed = false;
    for _ in 0..100 {
        if w.events(&id)
            .await
            .iter()
            .any(|(kind, payload)| kind == "provider.step.started" && payload["index"] == 0)
        {
            delayed = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert!(
        delayed,
        "the fixture must enter its owned delay before cancellation"
    );
    let (status, body) = w
        .call(
            &w.alice,
            "POST",
            &format!("/api/v1/threads/{id}/cancel"),
            None,
        )
        .await;
    assert_eq!(status, StatusCode::ACCEPTED, "{body}");
    let _ = w.settled(&id).await;
    let kinds = w.kinds(&id).await;
    assert!(kinds.iter().any(|k| k == "turn.cancelled"), "{kinds:?}");
    assert!(
        kinds
            .iter()
            .all(|k| k != "turn.completed" && k != "assistant.message")
    );
    assert_eq!(w.deploys.load(Ordering::SeqCst), 0);
}

#[tokio::test]
async fn native_end_is_not_hearth_verification_success() {
    let w = fixture(vec![SyntheticStep::Text("candidate done".into())]).await;
    let id = w
        .start(
            "check",
            json!({"provider": "synthetic", "verify": "exit 7"}),
        )
        .await;
    let _ = w.settled(&id).await;
    let kinds = w.kinds(&id).await;
    assert!(kinds.iter().any(|k| k == "verify.failed"), "{kinds:?}");
    assert!(kinds.iter().any(|k| k == "turn.failed"), "{kinds:?}");
    assert!(
        kinds
            .iter()
            .all(|k| k != "turn.completed" && k != "verify.passed")
    );
}

#[tokio::test]
async fn uncertain_native_verification_requires_reconciliation_without_completion() {
    let w = fixture(vec![SyntheticStep::Text("candidate done".into())]).await;
    let id = w
        .start(
            "verify once",
            json!({
                "provider": "synthetic",
                "verify": "printf 'ran\\n' >> uncertain-verification; exit 255",
            }),
        )
        .await;
    assert_eq!(w.settled(&id).await["state"], "idle");
    let events = w.events(&id).await;
    assert!(
        events.iter().any(|(kind, _)| kind == "turn.failed"),
        "{events:?}"
    );
    let uncertainty = events
        .iter()
        .find(|(kind, _)| kind == "verify.failed")
        .expect("uncertain verification must be durably recorded");
    assert_eq!(
        uncertainty.1["reconciliation_required"], true,
        "the synthetic runtime must preserve the typed uncertain outcome"
    );
    assert!(
        events
            .iter()
            .all(|(kind, _)| kind != "turn.completed" && kind != "verify.passed"),
        "uncertain verification cannot complete a candidate: {events:?}"
    );
    assert_eq!(
        std::fs::read_to_string(w.sshd.work().join("uncertain-verification")).unwrap(),
        "ran\n",
        "verification must run exactly once"
    );
}

#[test]
fn program_bounds_are_checked_before_installation() {
    assert!(SyntheticProgram::new(vec![]).is_err());
    assert!(SyntheticProgram::new(vec![SyntheticStep::Text("x".repeat(65_537))]).is_err());
    assert!(SyntheticProgram::new(vec![SyntheticStep::Delay(Duration::from_secs(31))]).is_err());
    assert!(SyntheticProgram::new(vec![SyntheticStep::Delay(Duration::MAX)]).is_err());
}

#[tokio::test]
async fn changed_program_cannot_resume_an_existing_permission() {
    let w = fixture(vec![callback(), SyntheticStep::Text("old".into())]).await;
    let id = w.start("do it", json!({"provider": "synthetic"})).await;
    let thread = w.settled(&id).await;
    assert_eq!(thread["state"], "waiting_approval");
    let who = hearth_control::principal::Principal::User {
        id: thread["started_by"].as_str().unwrap().parse().unwrap(),
        instance_admin: false,
        via: hearth_control::principal::Via::Internal,
    };
    let calls = w.calls(&id).await;
    let call = calls[0]["call_id"].as_str().unwrap();
    let threads = replacement(&w, vec![callback(), SyntheticStep::Text("new".into())]);
    threads
        .decide(&w.h.app.control, &who, id.parse().unwrap(), call, true)
        .await
        .unwrap();
    threads.idle_for_tests().await;
    let events = w.events(&id).await;
    assert!(
        events.iter().any(|(kind, payload)| kind == "turn.failed"
            && payload["error"]
                .as_str()
                .unwrap_or_default()
                .contains("program changed")),
        "{events:?}"
    );
    assert!(
        events
            .iter()
            .all(|(kind, _)| kind != "tool.started" && kind != "turn.completed")
    );
    assert_eq!(w.deploys.load(Ordering::SeqCst), 0);
}

#[tokio::test]
async fn recovered_uncertain_callback_cannot_repeat_or_claim_completion() {
    let steps = vec![callback(), SyntheticStep::Text("done".into())];
    let w = fixture(steps.clone()).await;
    let id = w.start("do it", json!({"provider": "synthetic"})).await;
    let thread = w.settled(&id).await;
    assert_eq!(thread["state"], "waiting_approval");
    let thread_id: uuid::Uuid = id.parse().unwrap();
    let starter: uuid::Uuid = thread["started_by"].as_str().unwrap().parse().unwrap();
    // Fault injection: durable state after approval and process launch, before
    // any outcome was committed. Recovery may not assume execution failed.
    let mut client = w.h.db.connect().await;
    let tx = client.transaction().await.unwrap();
    tx.execute("UPDATE thread_tool_calls SET state = 'approved', decided_by = $2, decided_at = clock_timestamp() WHERE thread_id = $1", &[&thread_id, &starter]).await.unwrap();
    tx.execute("UPDATE thread_tool_calls SET state = 'running', started_at = clock_timestamp() WHERE thread_id = $1", &[&thread_id]).await.unwrap();
    tx.execute("UPDATE threads SET state = 'running', lease_owner = 'crashed-fixture', lease_expires_at = clock_timestamp() - interval '1 second' WHERE id = $1", &[&thread_id]).await.unwrap();
    tx.commit().await.unwrap();
    let threads = replacement(&w, steps);
    assert_eq!(threads.recover().await.unwrap(), 1);
    threads.idle_for_tests().await;
    let calls = w.calls(&id).await;
    assert_eq!(calls[0]["state"], "uncertain");
    assert_eq!(w.deploys.load(Ordering::SeqCst), 0);
    let events = w.events(&id).await;
    assert!(
        events.iter().any(|(kind, _)| kind == "turn.failed"),
        "{events:?}"
    );
    assert!(
        events
            .iter()
            .any(|(kind, payload)| kind == "tool.result"
                && payload["reconciliation_required"] == true),
        "recovered callbacks must preserve the durable uncertainty flag: {events:?}"
    );
    assert!(events.iter().all(|(kind, _)| kind != "turn.completed"));
}

async fn inject_committed_event(
    tx: &tokio_postgres::Transaction<'_>,
    thread: uuid::Uuid,
    kind: &str,
    payload: Value,
) {
    let counter = tx
        .query_one(
            "UPDATE machine_event_counters SET seq = seq + 1
          WHERE machine_id = (SELECT machine_id FROM threads WHERE id = $1)
          RETURNING machine_id, seq",
            &[&thread],
        )
        .await
        .unwrap();
    let machine: uuid::Uuid = counter.get(0);
    let machine_seq: i64 = counter.get(1);
    tx.execute(
        "INSERT INTO thread_events (thread_id, seq, machine_id, machine_seq, actor_kind, kind, payload)
         VALUES ($1, (SELECT coalesce(max(seq), 0) + 1 FROM thread_events WHERE thread_id = $1),
                 $2, $3, 'system', $4, $5)",
        &[&thread, &machine, &machine_seq, &kind, &payload],
    ).await.unwrap();
}

#[tokio::test]
async fn recovered_failed_cursor_cannot_become_success() {
    let steps = vec![
        callback(),
        SyntheticStep::Fail("scripted terminal failure".into()),
    ];
    let program = SyntheticProgram::new(steps.clone()).unwrap();
    let w = fixture(steps.clone()).await;
    let id = w.start("do it", json!({"provider": "synthetic"})).await;
    let thread = w.settled(&id).await;
    assert_eq!(thread["state"], "waiting_approval");
    let thread_id: uuid::Uuid = id.parse().unwrap();
    let starter: uuid::Uuid = thread["started_by"].as_str().unwrap().parse().unwrap();
    let calls = w.calls(&id).await;
    let call = calls[0]["call_id"].as_str().unwrap();
    // Fault injection at the commit boundary: a denied callback settled and
    // both provider cursors committed, but turn.failed did not commit yet.
    let mut client = w.h.db.connect().await;
    let tx = client.transaction().await.unwrap();
    tx.query_one(
        "SELECT 1 FROM threads WHERE id = $1 FOR UPDATE",
        &[&thread_id],
    )
    .await
    .unwrap();
    let run_seq: i64 = tx.query_one("SELECT seq FROM thread_events WHERE thread_id = $1 AND kind = 'turn.started' ORDER BY seq DESC LIMIT 1", &[&thread_id]).await.unwrap().get(0);
    tx.execute("UPDATE thread_tool_calls SET state = 'denied', decided_by = $2, decided_at = clock_timestamp() WHERE thread_id = $1", &[&thread_id, &starter]).await.unwrap();
    inject_committed_event(&tx, thread_id, "tool.result", json!({"call_id": call, "tool": "deploy", "is_error": true, "denied": true, "output": "Denied during fixture setup."})).await;
    for (kind, index) in [
        ("provider.step.completed", 0),
        ("provider.step.started", 1),
        ("provider.step.completed", 1),
    ] {
        inject_committed_event(
            &tx,
            thread_id,
            kind,
            json!({"program": program.digest(), "run_seq": run_seq, "index": index}),
        )
        .await;
    }
    tx.execute("UPDATE threads SET state = 'running', lease_owner = 'crashed-fixture', lease_expires_at = clock_timestamp() - interval '1 second' WHERE id = $1", &[&thread_id]).await.unwrap();
    tx.commit().await.unwrap();
    let threads = replacement(&w, steps);
    assert_eq!(threads.recover().await.unwrap(), 1);
    threads.idle_for_tests().await;
    let events = w.events(&id).await;
    assert!(
        events.iter().any(|(kind, payload)| kind == "turn.failed"
            && payload["error"] == "scripted terminal failure"),
        "{events:?}"
    );
    assert!(events.iter().all(|(kind, _)| kind != "turn.completed"));
    assert_eq!(w.deploys.load(Ordering::SeqCst), 0);
}
