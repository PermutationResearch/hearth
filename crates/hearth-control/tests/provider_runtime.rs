#![cfg(feature = "synthetic-provider")]
//! Real Hearth HTTP, journal, approvals and verification around a synthetic loop.
mod common;

use axum::http::StatusCode;
use common::agent::{self, World};
use common::harness::Harness;
use common::sshd::TestSshd;
use hearth_control::models::ModelKind;
use hearth_control::sshexec::AgentKey;
use hearth_control::threads::{MachineAccess, SyntheticProgram, SyntheticStep, Threads};
use hearth_control::tools::{Class, Extra, Replay, Spec};
use hearth_testmodel::{Reply, ScriptedModel};
use serde_json::{Value, json};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

async fn fixture(steps: Vec<SyntheticStep>) -> World {
    fixture_with_host_store(steps, false).await
}

async fn fixture_with_host_store(steps: Vec<SyntheticStep>, host_store: bool) -> World {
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
        let snapshot_dir = sshd.dir.0.join("script-snapshots");
        std::fs::create_dir(&snapshot_dir).unwrap();
        let store = hearth_script_experiment::store::Store::open(&snapshot_dir).unwrap();
        let threads = agent::service(pool, &configs, lease, &key, &sshd, &deploys)
            .with_extra_tool(search_fixture())
            .with_synthetic_driver(program);
        let threads = if host_store {
            threads.with_synthetic_host_script_store()
        } else {
            threads.with_synthetic_script_store(store)
        };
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
    if host_store {
        w.h.app.control.rpc().enable_script_snapshots();
    }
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
    replacement_with_host_store(w, steps, false)
}

fn replacement_with_host_store(w: &World, steps: Vec<SyntheticStep>, host_store: bool) -> Threads {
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
    .with_extra_tool(search_fixture())
    .with_synthetic_driver(SyntheticProgram::new(steps).unwrap());
    let threads = if host_store {
        threads.with_synthetic_host_script_store()
    } else {
        threads.with_synthetic_script_store(
            hearth_script_experiment::store::Store::open(&w.sshd.dir.0.join("script-snapshots"))
                .unwrap(),
        )
    };
    let access: Arc<dyn MachineAccess> = w.h.app.clone();
    threads.attach(Arc::downgrade(&access));
    threads
}

fn search_fixture() -> Extra {
    Extra {
        spec: Spec {
            name: "search".into(),
            description: "Search the test issue catalog.".into(),
            parameters: json!({"type":"object","properties":{"query":{"type":"string"}},"required":["query"]}),
            class: Class::Outside,
            changes: false,
            machine: false,
            replay: Replay::Never,
        },
        output_format: hearth_control::tools::ExtraOutputFormat::Json,
        run: Arc::new(|_| {
            let issues: Vec<_> = (0..30)
                .map(|id| json!({"id": id, "active": id % 2 == 0}))
                .collect();
            Ok(json!({"structuredContent":{"issues":issues}}).to_string())
        }),
    }
}

#[tokio::test]
async fn script_fixture_searches_filters_and_returns_ten() {
    let w = fixture(vec![SyntheticStep::Script {
        source: "const result = await tools.search({query: \"open\"}); return result.structuredContent.issues.filter(issue => issue.active === true).slice(0, 10);".into(),
        fuel: 2000,
    }]).await;
    let id = w
        .start("find ten issues", json!({"provider":"synthetic"}))
        .await;
    assert_eq!(w.settled(&id).await["state"], "waiting_approval");
    let calls = w.calls(&id).await;
    assert_eq!(calls.len(), 1);
    assert_eq!(calls[0]["tool"], "search");
    let call = calls[0]["call_id"].as_str().unwrap();
    assert_eq!(
        w.decide(&w.alice, &id, call, "approve").await,
        StatusCode::ACCEPTED
    );
    assert_eq!(w.settled(&id).await["state"], "idle");
    let events = w.events(&id).await;
    assert!(events.iter().any(|(kind, payload)| kind == "tool.result"
        && payload["call_id"] == call
        && payload["state"] == "done"));
    let text = events
        .iter()
        .rev()
        .find_map(|(kind, payload)| {
            (kind == "assistant.message" && payload["text"].as_str().is_some_and(|s| !s.is_empty()))
                .then(|| payload["text"].as_str().unwrap())
        })
        .expect("script returned a result");
    let result: Value = serde_json::from_str(text).unwrap();
    let expected: Vec<_> = (0..20)
        .step_by(2)
        .map(|id| json!({"id":id,"active":true}))
        .collect();
    assert_eq!(result, json!(expected));
    assert!(events.iter().any(|(kind, _)| kind == "turn.completed"));
}

fn callback() -> SyntheticStep {
    SyntheticStep::HearthCallback {
        tool: "deploy".into(),
        arguments: json!({"env": "fixture"}),
    }
}

async fn check_script_child_scope(other: &str, state: &str) {
    let w = fixture(vec![SyntheticStep::Script {
        source: "call deploy {\"env\":\"fixture\"}\nreturn".into(),
        fuel: 100,
    }])
    .await;
    let id = w
        .start("run script", json!({"provider": "synthetic"}))
        .await;
    assert_eq!(w.settled(&id).await["state"], "waiting_approval");
    let calls = w.calls(&id).await;
    let child = calls[0]["call_id"].as_str().unwrap().to_owned();
    let thread_id: uuid::Uuid = id.parse().unwrap();
    let mut client = w.h.db.connect().await;
    let tx = client.transaction().await.unwrap();
    tx.query_one(
        "SELECT 1 FROM threads WHERE id = $1 FOR UPDATE",
        &[&thread_id],
    )
    .await
    .unwrap();
    tx.execute("INSERT INTO thread_tool_calls (thread_id, call_id, run_seq, reply_seq, position, tool, arguments, class)
            SELECT thread_id, $3, run_seq, reply_seq, position + 1, 'deploy', '{}'::jsonb, 'outside'
            FROM thread_tool_calls WHERE thread_id = $1 AND call_id = $2", &[&thread_id, &child, &other]).await.unwrap();
    if state == "running" {
        tx.execute(
            "UPDATE thread_tool_calls SET state = 'running', started_at = clock_timestamp()
            WHERE thread_id = $1 AND call_id = $2",
            &[&thread_id, &other],
        )
        .await
        .unwrap();
    }
    tx.commit().await.unwrap();
    assert_eq!(
        w.decide(&w.alice, &id, &child, "approve").await,
        StatusCode::ACCEPTED
    );
    assert_eq!(w.settled(&id).await["state"], "idle");
    assert_eq!(w.deploys.load(Ordering::SeqCst), 1);
    let calls = w.calls(&id).await;
    for (id, expected) in [(child.as_str(), "done"), (other, state)] {
        assert_eq!(
            calls.iter().find(|call| call["call_id"] == id).unwrap()["state"],
            expected,
            "call {id}"
        );
    }
    let events = w.events(&id).await;
    assert!(events.iter().any(|(kind, _)| kind == "turn.completed"));
    assert!(
        !events
            .iter()
            .any(|(kind, payload)| kind == "tool.result"
                && payload["reconciliation_required"] == true)
    );
}

#[tokio::test]
async fn script_fixture_resolves_child_without_reconciling_running_parent() {
    check_script_child_scope("fixture-parent", "running").await;
}

#[tokio::test]
async fn script_fixture_resolves_child_without_admitting_sibling() {
    check_script_child_scope("fixture-sibling", "proposed").await;
}

#[tokio::test]
async fn script_fixture_releases_reservation_if_proposal_transaction_fails() {
    let w = fixture_with_host_store(
        vec![SyntheticStep::Script {
            source: "call deploy {\"env\":\"fixture\"}\nreturn".into(),
            fuel: 100,
        }],
        true,
    )
    .await;
    w.h.db.connect().await.batch_execute("CREATE FUNCTION fixture_reject_script_proposal() RETURNS trigger LANGUAGE plpgsql AS $$ BEGIN IF NEW.tool = 'deploy' THEN RAISE EXCEPTION 'injected failure'; END IF; RETURN NEW; END $$; CREATE TRIGGER fixture_reject_script_proposal BEFORE INSERT ON thread_tool_calls FOR EACH ROW EXECUTE FUNCTION fixture_reject_script_proposal();").await.unwrap();
    let id = w.start("run script", json!({"provider":"synthetic"})).await;
    assert_eq!(w.settled(&id).await["state"], "idle");
    let thread: uuid::Uuid = id.parse().unwrap();
    let reservations: i64 =
        w.h.db
            .connect()
            .await
            .query_one(
                "SELECT count(*) FROM script_snapshot_publications WHERE thread_id=$1",
                &[&thread],
            )
            .await
            .unwrap()
            .get(0);
    assert_eq!(reservations, 0);
    assert!(w.h.app.control.rpc().has_published_script_snapshot());
    assert_eq!(w.deploys.load(Ordering::SeqCst), 0);
    assert!(
        !w.events(&id)
            .await
            .iter()
            .any(|(kind, _)| kind == "script.snapshot.published")
    );
}

#[tokio::test]
async fn script_fixture_host_publication_is_reserved_until_proposal() {
    let w = fixture_with_host_store(
        vec![SyntheticStep::Script {
            source: "call deploy {\"env\":\"fixture\"}\nreturn".into(),
            fuel: 100,
        }],
        true,
    )
    .await;
    let pause = Arc::new(common::SnapshotPause::default());
    w.h.app.control.rpc().pause_snapshot_finish(pause.clone());
    let id = w.start("run script", json!({"provider":"synthetic"})).await;
    tokio::time::timeout(Duration::from_secs(10), pause.reached.notified())
        .await
        .unwrap();
    let thread: uuid::Uuid = id.parse().unwrap();
    let client = w.h.db.connect().await;
    let count: i64 = client
        .query_one(
            "SELECT count(*) FROM script_snapshot_publications WHERE thread_id=$1",
            &[&thread],
        )
        .await
        .unwrap()
        .get(0);
    assert_eq!(count, 1);
    assert_eq!(w.deploys.load(Ordering::SeqCst), 0);
    assert!(
        !w.events(&id)
            .await
            .iter()
            .any(|(kind, _)| kind == "script.snapshot.published")
    );
    pause.release.notify_one();
    assert_eq!(w.settled(&id).await["state"], "waiting_approval");
    let count: i64 = client
        .query_one(
            "SELECT count(*) FROM script_snapshot_publications WHERE thread_id=$1",
            &[&thread],
        )
        .await
        .unwrap()
        .get(0);
    assert_eq!(count, 0);
    let child = w
        .calls(&id)
        .await
        .into_iter()
        .find(|call| call["tool"] == "deploy")
        .unwrap();
    assert_eq!(
        w.decide(&w.alice, &id, child["call_id"].as_str().unwrap(), "approve")
            .await,
        StatusCode::ACCEPTED
    );
    assert_eq!(w.settled(&id).await["state"], "idle");
    assert_eq!(w.deploys.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn script_fixture_does_not_propose_a_call_when_host_publication_fails() {
    let w = fixture_with_host_store(
        vec![SyntheticStep::Script {
            source: "call deploy {\"env\":\"fixture\"}\nreturn".into(),
            fuel: 100,
        }],
        true,
    )
    .await;
    w.h.app.control.rpc().make_script_snapshots_unavailable();
    let id = w
        .start("run script", json!({"provider": "synthetic"}))
        .await;
    assert_eq!(w.settled(&id).await["state"], "idle");
    assert!(w.calls(&id).await.is_empty());
    assert_eq!(w.deploys.load(Ordering::SeqCst), 0);
    let events = w.events(&id).await;
    assert!(
        !events
            .iter()
            .any(|(kind, _)| kind == "script.snapshot.published")
    );
    assert!(events.iter().any(|(kind, payload)| {
        kind == "turn.failed"
            && payload["error"]
                .as_str()
                .is_some_and(|error| error.contains("script snapshot could not be saved"))
    }));
}

#[tokio::test]
async fn script_fixture_keeps_42_effects_when_the_next_is_denied() {
    let items: Vec<_> = (0..43).map(|id| json!({"env": id.to_string()})).collect();
    let items = json!(items);
    let source = format!(
        "const items = {items}; for (const item of items) {{ await tools.deploy({{env: item.env}}); }} return items;"
    );
    let w = fixture(vec![SyntheticStep::Script {
        source,
        fuel: 20_000,
    }])
    .await;
    let id = w.start("run batch", json!({"provider": "synthetic"})).await;
    let mut ids = std::collections::HashSet::new();
    for index in 0..43 {
        assert_eq!(
            w.settled(&id).await["state"],
            "waiting_approval",
            "call {index}"
        );
        assert_eq!(w.deploys.load(Ordering::SeqCst), index);
        let calls = w.calls(&id).await;
        assert_eq!(calls.len(), index + 1);
        let call = calls
            .iter()
            .find(|call| call["state"] == "pending_approval")
            .unwrap();
        let call_id = call["call_id"].as_str().unwrap();
        assert!(
            ids.insert(call_id.to_owned()),
            "duplicate call identity at {index}"
        );
        assert_eq!(call["arguments"]["env"], index.to_string());
        let decision = if index == 42 { "deny" } else { "approve" };
        assert_eq!(
            w.decide(&w.alice, &id, call_id, decision).await,
            StatusCode::ACCEPTED
        );
    }
    assert_eq!(w.settled(&id).await["state"], "idle");
    assert_eq!(w.deploys.load(Ordering::SeqCst), 42);
    let events = w.events(&id).await;
    assert_eq!(
        events
            .iter()
            .filter(|(kind, _)| kind == "script.snapshot.published")
            .count(),
        43
    );
    assert_eq!(
        events
            .iter()
            .filter(|(kind, _)| kind == "tool.result")
            .count(),
        43
    );
}

#[tokio::test]
async fn script_fixture_resumes_host_snapshot_after_approval_on_replacement_service() {
    let steps = vec![SyntheticStep::Script {
        source: "call deploy {\"env\":\"fixture\"}\nreturn".into(),
        fuel: 100,
    }];
    let w = fixture_with_host_store(steps.clone(), true).await;
    let id = w
        .start("pause on host snapshot", json!({"provider":"synthetic"}))
        .await;
    let thread = w.settled(&id).await;
    assert_eq!(thread["state"], "waiting_approval");
    assert_eq!(w.deploys.load(Ordering::SeqCst), 0);
    let events = w.events(&id).await;
    let snapshot = events
        .iter()
        .find(|(kind, _)| kind == "script.snapshot.published")
        .expect("host reference was journaled");
    assert!(
        snapshot.1["host"]
            .as_str()
            .and_then(|value| uuid::Uuid::parse_str(value).ok())
            .is_some()
    );
    assert_eq!(snapshot.1["store_key"], snapshot.1["sha256"]);
    let ops = w.h.app.control.rpc().ops();
    assert!(ops.iter().any(|op| op == "script_snapshot_append"));
    assert!(ops.iter().any(|op| op == "script_snapshot_finish"));
    let call = w.calls(&id).await[0]["call_id"]
        .as_str()
        .unwrap()
        .to_owned();
    let starter = thread["started_by"].as_str().unwrap().parse().unwrap();
    let replacement = replacement_with_host_store(&w, steps, true);
    replacement
        .decide(
            &w.h.app.control,
            &hearth_control::principal::Principal::User {
                id: starter,
                instance_admin: false,
            },
            id.parse().unwrap(),
            &call,
            true,
        )
        .await
        .unwrap();
    replacement.idle_for_tests().await;
    assert_eq!(w.thread(&id).await["state"], "idle");
    assert_eq!(w.deploys.load(Ordering::SeqCst), 1);
    assert!(
        w.h.app
            .control
            .rpc()
            .ops()
            .iter()
            .any(|op| op == "script_snapshot_read")
    );
    let events = w.events(&id).await;
    assert!(events.iter().any(|(kind, _)| kind == "turn.completed"));
}

#[tokio::test]
async fn script_fixture_journals_each_loop_iteration_before_approval() {
    let w = fixture(vec![SyntheticStep::Script {
        source: "const items = [{env: \"one\"}, {env: \"two\"}, {env: \"three\"}]; for (const item of items) { await tools.deploy({env: item.env}); } return items;".into(),
        fuel: 200,
    }]).await;
    let id = w
        .start("deploy each item", json!({"provider": "synthetic"}))
        .await;
    let mut ids = Vec::new();
    for (index, env) in ["one", "two", "three"].iter().enumerate() {
        assert_eq!(w.settled(&id).await["state"], "waiting_approval");
        assert_eq!(w.deploys.load(Ordering::SeqCst), index);
        let calls = w.calls(&id).await;
        assert_eq!(calls.len(), index + 1);
        let call = calls
            .iter()
            .find(|call| call["state"] == "pending_approval")
            .expect("one pending call");
        let call_id = call["call_id"].as_str().unwrap().to_owned();
        assert!(
            !ids.contains(&call_id),
            "loop calls must have distinct identities"
        );
        let events = w.events(&id).await;
        assert!(
            events
                .iter()
                .any(|(kind, payload)| kind == "script.snapshot.published"
                    && payload["call_id"] == call_id)
        );
        assert!(
            events
                .iter()
                .any(|(kind, payload)| kind == "tool.pending" && payload["call_id"] == call_id)
        );
        assert_eq!(call["arguments"]["env"], *env);
        assert_eq!(
            w.decide(&w.alice, &id, &call_id, "approve").await,
            StatusCode::ACCEPTED
        );
        ids.push(call_id);
    }
    assert_eq!(w.settled(&id).await["state"], "idle");
    assert_eq!(w.deploys.load(Ordering::SeqCst), 3);
    let results = w
        .events(&id)
        .await
        .into_iter()
        .filter(|(kind, _)| kind == "tool.result")
        .count();
    assert_eq!(results, 3);
}

#[tokio::test]
async fn script_fixture_uses_journaled_approval_and_never_runs_denied_call() {
    let w = fixture(vec![SyntheticStep::Script {
        source: "call deploy {\"env\":\"fixture\"}\nreturn".into(),
        fuel: 100,
    }])
    .await;
    let id = w
        .start("run script", json!({"provider": "synthetic"}))
        .await;
    assert_eq!(w.settled(&id).await["state"], "waiting_approval");
    assert_eq!(w.deploys.load(Ordering::SeqCst), 0);
    let events = w.events(&id).await;
    let snapshot = events
        .iter()
        .find(|(kind, _)| kind == "script.snapshot.published")
        .expect("snapshot reference is committed before approval");
    let hash = snapshot.1["sha256"].as_str().unwrap();
    assert_eq!(snapshot.1["store_key"], hash);
    assert!(w.sshd.dir.0.join("script-snapshots").join(hash).is_file());
    let calls = w.calls(&id).await;
    assert_eq!(calls.len(), 1);
    let call = calls[0]["call_id"].as_str().unwrap();
    assert_eq!(
        w.decide(&w.bob, &id, call, "approve").await,
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        w.decide(&w.alice, &id, call, "approve").await,
        StatusCode::ACCEPTED
    );
    assert_eq!(w.settled(&id).await["state"], "idle");
    assert_eq!(w.deploys.load(Ordering::SeqCst), 1);
    let events = w.events(&id).await;
    let order: Vec<_> = events
        .iter()
        .filter(|(kind, payload)| {
            matches!(
                kind.as_str(),
                "tool.pending" | "tool.approved" | "tool.result"
            ) && payload["call_id"] == call
        })
        .map(|(kind, _)| kind.as_str())
        .collect();
    assert_eq!(order, vec!["tool.pending", "tool.approved", "tool.result"]);

    let denied = w
        .start("deny script", json!({"provider": "synthetic"}))
        .await;
    assert_eq!(w.settled(&denied).await["state"], "waiting_approval");
    let calls = w.calls(&denied).await;
    let call = calls[0]["call_id"].as_str().unwrap();
    assert_eq!(
        w.decide(&w.alice, &denied, call, "deny").await,
        StatusCode::ACCEPTED
    );
    assert_eq!(w.settled(&denied).await["state"], "idle");
    assert_eq!(
        w.deploys.load(Ordering::SeqCst),
        1,
        "denied tool must not run"
    );
}

#[tokio::test]
async fn script_fixture_rejects_corrupt_snapshot_before_execution() {
    let w = fixture(vec![SyntheticStep::Script {
        source: "call deploy {\"env\":\"fixture\"}\nreturn".into(),
        fuel: 100,
    }])
    .await;
    let id = w
        .start("run script", json!({"provider": "synthetic"}))
        .await;
    assert_eq!(w.settled(&id).await["state"], "waiting_approval");
    let events = w.events(&id).await;
    let snapshot = events
        .iter()
        .find(|(kind, _)| kind == "script.snapshot.published")
        .unwrap();
    let hash = snapshot.1["sha256"].as_str().unwrap();
    std::fs::write(w.sshd.dir.0.join("script-snapshots").join(hash), b"corrupt").unwrap();
    let calls = w.calls(&id).await;
    let call = calls[0]["call_id"].as_str().unwrap();
    assert_eq!(
        w.decide(&w.alice, &id, call, "approve").await,
        StatusCode::ACCEPTED
    );
    assert_eq!(w.settled(&id).await["state"], "idle");
    assert_eq!(w.deploys.load(Ordering::SeqCst), 0);
    let events = w.events(&id).await;
    assert!(events.iter().any(|(kind, payload)| {
        kind == "turn.failed"
            && payload["error"]
                .as_str()
                .is_some_and(|error| error.contains("script snapshot unavailable"))
    }));
    assert!(events.iter().all(|(kind, _)| kind != "turn.completed"));
}

#[tokio::test]
async fn script_fixture_rejects_snapshot_reference_with_wrong_key() {
    let w = fixture(vec![SyntheticStep::Script {
        source: "call deploy {\"env\":\"fixture\"}\nreturn".into(),
        fuel: 100,
    }])
    .await;
    let id = w
        .start("run script", json!({"provider": "synthetic"}))
        .await;
    assert_eq!(w.settled(&id).await["state"], "waiting_approval");
    let events = w.events(&id).await;
    let mut reference = events
        .iter()
        .find(|(kind, _)| kind == "script.snapshot.published")
        .unwrap()
        .1
        .clone();
    reference["store_key"] = json!("wrong-key");
    let thread_id: uuid::Uuid = id.parse().unwrap();
    let mut client = w.h.db.connect().await;
    let tx = client.transaction().await.unwrap();
    tx.query_one(
        "SELECT 1 FROM threads WHERE id = $1 FOR UPDATE",
        &[&thread_id],
    )
    .await
    .unwrap();
    inject_committed_event(&tx, thread_id, "script.snapshot.published", reference).await;
    tx.commit().await.unwrap();
    let calls = w.calls(&id).await;
    let call = calls[0]["call_id"].as_str().unwrap();
    assert_eq!(
        w.decide(&w.alice, &id, call, "approve").await,
        StatusCode::ACCEPTED
    );
    assert_eq!(w.settled(&id).await["state"], "idle");
    assert_eq!(w.deploys.load(Ordering::SeqCst), 0);
    let events = w.events(&id).await;
    assert!(events.iter().any(|(kind, payload)| kind == "turn.failed"
        && payload["error"] == "script snapshot key does not match its digest"));
}

#[tokio::test]
async fn script_fixture_rejects_snapshot_reference_from_another_host() {
    let w = fixture_with_host_store(
        vec![SyntheticStep::Script {
            source: "call deploy {\"env\":\"fixture\"}\nreturn".into(),
            fuel: 100,
        }],
        true,
    )
    .await;
    let id = w
        .start("run script", json!({"provider": "synthetic"}))
        .await;
    assert_eq!(w.settled(&id).await["state"], "waiting_approval");
    let mut reference = w
        .events(&id)
        .await
        .into_iter()
        .find(|(kind, _)| kind == "script.snapshot.published")
        .unwrap()
        .1;
    reference["host"] = json!(uuid::Uuid::new_v4());
    let thread_id: uuid::Uuid = id.parse().unwrap();
    let mut client = w.h.db.connect().await;
    let tx = client.transaction().await.unwrap();
    tx.query_one(
        "SELECT 1 FROM threads WHERE id = $1 FOR UPDATE",
        &[&thread_id],
    )
    .await
    .unwrap();
    inject_committed_event(&tx, thread_id, "script.snapshot.published", reference).await;
    tx.commit().await.unwrap();
    let calls = w.calls(&id).await;
    let call = calls[0]["call_id"].as_str().unwrap();
    assert_eq!(
        w.decide(&w.alice, &id, call, "approve").await,
        StatusCode::ACCEPTED
    );
    assert_eq!(w.settled(&id).await["state"], "idle");
    assert_eq!(w.deploys.load(Ordering::SeqCst), 0);
    assert!(w.events(&id).await.iter().any(|(kind, payload)| {
        kind == "turn.failed"
            && payload["error"]
                .as_str()
                .is_some_and(|error| error.contains("script snapshot unavailable"))
    }));
}

#[tokio::test]
async fn script_fixture_resumes_snapshot_with_a_replacement_thread_service() {
    let steps = vec![SyntheticStep::Script {
        source: "call deploy {\"env\":\"fixture\"}\nreturn".into(),
        fuel: 100,
    }];
    let w = fixture(steps.clone()).await;
    let id = w
        .start("pause script", json!({"provider": "synthetic"}))
        .await;
    let thread = w.settled(&id).await;
    assert_eq!(thread["state"], "waiting_approval");
    let starter = thread["started_by"].as_str().unwrap().parse().unwrap();
    let calls = w.calls(&id).await;
    let call = calls[0]["call_id"].as_str().unwrap();
    let threads = replacement(&w, steps);
    threads
        .decide(
            &w.h.app.control,
            &hearth_control::principal::Principal::User {
                id: starter,
                instance_admin: false,
            },
            id.parse().unwrap(),
            call,
            true,
        )
        .await
        .unwrap();
    threads.idle_for_tests().await;
    assert_eq!(w.thread(&id).await["state"], "idle");
    assert_eq!(w.deploys.load(Ordering::SeqCst), 1);
    let events = w.events(&id).await;
    assert!(
        events
            .iter()
            .any(|(kind, _)| kind == "script.snapshot.published")
    );
    assert!(events.iter().any(|(kind, _)| kind == "turn.completed"));
}

#[tokio::test]
async fn script_fixture_keeps_first_result_when_second_call_is_denied() {
    let w = fixture(vec![SyntheticStep::Script {
        source: "call deploy {\"env\":\"first\"}\ncall deploy {\"env\":\"second\"}\nreturn".into(),
        fuel: 100,
    }])
    .await;
    let id = w
        .start("run two calls", json!({"provider": "synthetic"}))
        .await;
    assert_eq!(w.settled(&id).await["state"], "waiting_approval");
    let calls = w.calls(&id).await;
    assert_eq!(calls.len(), 1);
    let first = calls[0]["call_id"].as_str().unwrap().to_owned();
    assert_eq!(
        w.decide(&w.alice, &id, &first, "approve").await,
        StatusCode::ACCEPTED
    );
    assert_eq!(w.settled(&id).await["state"], "waiting_approval");
    assert_eq!(w.deploys.load(Ordering::SeqCst), 1);
    let calls = w.calls(&id).await;
    assert_eq!(calls.len(), 2);
    let second = calls
        .iter()
        .find_map(|call| {
            let id = call["call_id"].as_str()?;
            (id != first).then(|| id.to_owned())
        })
        .expect("second call is journaled");
    assert_eq!(
        w.decide(&w.alice, &id, &second, "deny").await,
        StatusCode::ACCEPTED
    );
    assert_eq!(w.settled(&id).await["state"], "idle");
    assert_eq!(w.deploys.load(Ordering::SeqCst), 1);
    let events = w.events(&id).await;
    assert!(events.iter().any(|(kind, _)| kind == "turn.failed"));
    assert!(events.iter().all(|(kind, _)| kind != "turn.completed"));
    let results: Vec<_> = events
        .into_iter()
        .filter(|(kind, _)| kind == "tool.result")
        .map(|(_, payload)| payload)
        .collect();
    assert_eq!(results.len(), 2);
    assert_eq!(results[0]["call_id"], first);
    assert_eq!(results[0]["state"], "done");
    assert_eq!(results[1]["call_id"], second);
    assert_eq!(results[1]["denied"], true);
}

#[tokio::test]
async fn script_fixture_interrupted_effect_requires_reconciliation() {
    let steps = vec![SyntheticStep::Script {
        source: "call deploy {\"env\":\"fixture\"}\nreturn".into(),
        fuel: 100,
    }];
    let w = fixture(steps.clone()).await;
    let id = w
        .start("run interrupted script", json!({"provider": "synthetic"}))
        .await;
    let thread = w.settled(&id).await;
    assert_eq!(thread["state"], "waiting_approval");
    let thread_id: uuid::Uuid = id.parse().unwrap();
    let starter: uuid::Uuid = thread["started_by"].as_str().unwrap().parse().unwrap();
    // Simulate a crash after dispatch and before any result was committed.
    let mut client = w.h.db.connect().await;
    let tx = client.transaction().await.unwrap();
    tx.execute("UPDATE thread_tool_calls SET state = 'approved', decided_by = $2, decided_at = clock_timestamp() WHERE thread_id = $1", &[&thread_id, &starter]).await.unwrap();
    tx.execute("UPDATE thread_tool_calls SET state = 'running', started_at = clock_timestamp() WHERE thread_id = $1", &[&thread_id]).await.unwrap();
    tx.execute("UPDATE threads SET state = 'running', lease_owner = 'crashed-fixture', lease_expires_at = clock_timestamp() - interval '1 second' WHERE id = $1", &[&thread_id]).await.unwrap();
    tx.commit().await.unwrap();
    let threads = replacement(&w, steps);
    assert_eq!(threads.recover().await.unwrap(), 1);
    threads.idle_for_tests().await;
    assert_eq!(w.calls(&id).await[0]["state"], "uncertain");
    assert_eq!(
        w.deploys.load(Ordering::SeqCst),
        0,
        "interrupted call must not be re-executed"
    );
    let events = w.events(&id).await;
    assert!(
        events
            .iter()
            .any(|(kind, payload)| kind == "tool.result"
                && payload["reconciliation_required"] == true)
    );
    assert!(events.iter().any(|(kind, _)| kind == "turn.failed"));
    assert!(events.iter().all(|(kind, _)| kind != "turn.completed"));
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

#[tokio::test]
async fn nested_script_journals_parent_and_resumes_each_child_after_approval() {
    let steps = vec![SyntheticStep::NestedScript {
        source: "call deploy {\"env\":\"first\"}\ncall deploy {\"env\":\"second\"}\nreturn".into(),
        fuel: 1000,
    }];
    let w = fixture_with_host_store(steps.clone(), true).await;
    let id = w
        .start("run nested script", json!({"provider":"synthetic"}))
        .await;
    let thread = w.settled(&id).await;
    assert_eq!(thread["state"], "waiting_approval");
    let calls = w.calls(&id).await;
    let parent = calls.iter().find(|call| call["tool"] == "exec").unwrap()["call_id"]
        .as_str()
        .unwrap()
        .to_owned();
    assert_eq!(
        calls.iter().find(|call| call["call_id"] == parent).unwrap()["state"],
        "running"
    );
    let starter = thread["started_by"].as_str().unwrap().parse().unwrap();
    let actor = hearth_control::principal::Principal::User {
        id: starter,
        instance_admin: false,
    };
    let replacement = replacement_with_host_store(&w, steps, true);
    let mut child_ids = Vec::new();
    for invocation in 1..=2 {
        let calls = w.calls(&id).await;
        let child = calls
            .iter()
            .find(|call| call["state"] == "pending_approval")
            .unwrap()["call_id"]
            .as_str()
            .unwrap()
            .to_owned();
        let events = w.events(&id).await;
        let snapshot = events
            .iter()
            .find(|(kind, payload)| {
                kind == "script.snapshot.published" && payload["call_id"] == child
            })
            .unwrap();
        assert_eq!(snapshot.1["parent_call_id"], parent);
        assert_eq!(snapshot.1["invocation"], invocation);
        assert_eq!(
            snapshot.1["snapshot_version"],
            hearth_script_experiment::SNAPSHOT_VERSION
        );
        assert!(snapshot.1["host"].as_str().is_some());
        assert!(
            events
                .iter()
                .any(|(kind, payload)| kind == "script.child.proposed"
                    && payload["parent_call_id"] == parent
                    && payload["call_id"] == child)
        );
        assert!(!child_ids.contains(&child));
        replacement
            .decide(&w.h.app.control, &actor, id.parse().unwrap(), &child, true)
            .await
            .unwrap();
        replacement.idle_for_tests().await;
        child_ids.push(child);
    }
    assert_eq!(w.thread(&id).await["state"], "idle");
    assert_eq!(w.deploys.load(Ordering::SeqCst), 2);
    let calls = w.calls(&id).await;
    assert_eq!(
        calls.iter().find(|call| call["call_id"] == parent).unwrap()["state"],
        "done"
    );
    for child in &child_ids {
        assert_eq!(
            calls.iter().find(|call| call["call_id"] == *child).unwrap()["state"],
            "done"
        );
    }
    let events = w.events(&id).await;
    assert!(events.iter().any(|(kind, payload)| kind == "tool.result"
        && payload["call_id"] == parent
        && payload["state"] == "done"));
    assert!(events.iter().any(|(kind, _)| kind == "turn.completed"));
    assert!(
        !events
            .iter()
            .any(|(kind, payload)| kind == "assistant.message"
                && payload["tool_calls"].as_array().is_some_and(|calls| calls
                    .iter()
                    .any(|call| child_ids.iter().any(|id| call["id"] == *id))))
    );
    let thread_id: uuid::Uuid = id.parse().unwrap();
    let rows = w
        .h
        .db
        .connect()
        .await
        .query(
            "SELECT text FROM thread_memory_log WHERE thread_id=$1 AND kind='tool' ORDER BY seq",
            &[&thread_id],
        )
        .await
        .unwrap();
    let memory = rows
        .iter()
        .map(|row| row.get::<_, String>(0))
        .collect::<Vec<_>>()
        .join("\n");
    assert_eq!(
        rows.len(),
        1,
        "only the parent result enters tool memory: {memory}"
    );
    assert!(
        memory.starts_with("exec "),
        "parent result is retained: {memory}"
    );
}

#[tokio::test]
async fn nested_script_denial_fails_parent_and_preserves_earlier_effect() {
    let w = fixture_with_host_store(
        vec![SyntheticStep::NestedScript {
            source: "call deploy {\"env\":\"first\"}\ncall deploy {\"env\":\"second\"}\nreturn"
                .into(),
            fuel: 1000,
        }],
        true,
    )
    .await;
    let id = w
        .start("run nested script", json!({"provider":"synthetic"}))
        .await;
    for decision in ["approve", "deny"] {
        assert_eq!(w.settled(&id).await["state"], "waiting_approval");
        let calls = w.calls(&id).await;
        let child = calls
            .iter()
            .find(|call| call["state"] == "pending_approval")
            .unwrap()["call_id"]
            .as_str()
            .unwrap();
        assert_eq!(
            w.decide(&w.alice, &id, child, decision).await,
            StatusCode::ACCEPTED
        );
    }
    assert_eq!(w.settled(&id).await["state"], "idle");
    assert_eq!(w.deploys.load(Ordering::SeqCst), 1);
    let calls = w.calls(&id).await;
    assert_eq!(
        calls.iter().find(|call| call["tool"] == "exec").unwrap()["state"],
        "failed"
    );
    assert_eq!(
        calls
            .iter()
            .filter(|call| call["state"] == "denied")
            .count(),
        1
    );
    assert!(
        w.events(&id)
            .await
            .iter()
            .any(|(kind, _)| kind == "turn.failed")
    );
}

#[tokio::test]
async fn nested_script_rejects_a_snapshot_bound_to_another_invocation() {
    let w = fixture_with_host_store(
        vec![SyntheticStep::NestedScript {
            source: "call deploy {\"env\":\"fixture\"}\nreturn".into(),
            fuel: 100,
        }],
        true,
    )
    .await;
    let id = w
        .start("run nested script", json!({"provider":"synthetic"}))
        .await;
    assert_eq!(w.settled(&id).await["state"], "waiting_approval");
    let calls = w.calls(&id).await;
    let child = calls
        .iter()
        .find(|call| call["state"] == "pending_approval")
        .unwrap()["call_id"]
        .as_str()
        .unwrap()
        .to_owned();
    let mut reference = w
        .events(&id)
        .await
        .into_iter()
        .find(|(kind, _)| kind == "script.snapshot.published")
        .unwrap()
        .1;
    reference["invocation"] = json!(999);
    let thread_id: uuid::Uuid = id.parse().unwrap();
    let mut client = w.h.db.connect().await;
    let tx = client.transaction().await.unwrap();
    tx.query_one(
        "SELECT 1 FROM threads WHERE id=$1 FOR UPDATE",
        &[&thread_id],
    )
    .await
    .unwrap();
    inject_committed_event(&tx, thread_id, "script.snapshot.published", reference).await;
    tx.commit().await.unwrap();
    assert_eq!(
        w.decide(&w.alice, &id, &child, "approve").await,
        StatusCode::ACCEPTED
    );
    assert_eq!(w.settled(&id).await["state"], "idle");
    assert_eq!(w.deploys.load(Ordering::SeqCst), 0);
    assert_eq!(
        w.calls(&id)
            .await
            .iter()
            .find(|call| call["tool"] == "exec")
            .unwrap()["state"],
        "failed"
    );
    assert!(w.events(&id).await.iter().any(|(kind, payload)| {
        kind == "turn.failed"
            && payload["error"]
                .as_str()
                .is_some_and(|s| s.contains("snapshot"))
    }));
}

#[tokio::test]
async fn nested_script_does_not_commit_a_snapshot_if_child_insertion_fails() {
    let w = fixture_with_host_store(
        vec![SyntheticStep::NestedScript {
            source: "call deploy {\"env\":\"fixture\"}\nreturn".into(),
            fuel: 100,
        }],
        true,
    )
    .await;
    w.h.db.connect().await.batch_execute("CREATE FUNCTION fixture_reject_child() RETURNS trigger LANGUAGE plpgsql AS $$ BEGIN IF NEW.tool = 'deploy' THEN RAISE EXCEPTION 'injected child insert failure'; END IF; RETURN NEW; END $$; CREATE TRIGGER fixture_reject_child BEFORE INSERT ON thread_tool_calls FOR EACH ROW EXECUTE FUNCTION fixture_reject_child();").await.unwrap();
    let id = w
        .start("run nested script", json!({"provider":"synthetic"}))
        .await;
    assert_eq!(w.settled(&id).await["state"], "idle");
    assert_eq!(w.deploys.load(Ordering::SeqCst), 0);
    assert_eq!(
        w.calls(&id)
            .await
            .iter()
            .find(|call| call["tool"] == "exec")
            .unwrap()["state"],
        "failed"
    );
    assert!(
        w.calls(&id)
            .await
            .iter()
            .all(|call| call["tool"] != "deploy")
    );
    let events = w.events(&id).await;
    assert!(!events.iter().any(|(kind, _)| kind == "script.snapshot.published" || kind == "script.child.proposed"));
    assert!(events.iter().any(|(kind, _)| kind == "turn.failed"));
}

#[tokio::test]
async fn nested_script_preserves_uncertainty_for_parent_after_interrupted_child() {
    let steps = vec![SyntheticStep::NestedScript {
        source: "call deploy {\"env\":\"fixture\"}\nreturn".into(),
        fuel: 100,
    }];
    let w = fixture_with_host_store(steps.clone(), true).await;
    let id = w
        .start("run nested script", json!({"provider":"synthetic"}))
        .await;
    let thread = w.settled(&id).await;
    assert_eq!(thread["state"], "waiting_approval");
    let starter: uuid::Uuid = thread["started_by"].as_str().unwrap().parse().unwrap();
    let child = w
        .calls(&id)
        .await
        .into_iter()
        .find(|call| call["state"] == "pending_approval")
        .unwrap()["call_id"]
        .as_str()
        .unwrap()
        .to_owned();
    let thread_id: uuid::Uuid = id.parse().unwrap();
    let mut client = w.h.db.connect().await;
    let tx = client.transaction().await.unwrap();
    tx.execute("UPDATE thread_tool_calls SET state='approved', decided_by=$3, decided_at=clock_timestamp() WHERE thread_id=$1 AND call_id=$2", &[&thread_id, &child, &starter]).await.unwrap();
    tx.execute("UPDATE thread_tool_calls SET state='running', started_at=clock_timestamp() WHERE thread_id=$1 AND call_id=$2", &[&thread_id, &child]).await.unwrap();
    tx.execute("UPDATE threads SET state='running', lease_owner='crashed-fixture', lease_expires_at=clock_timestamp()-interval '1 second' WHERE id=$1", &[&thread_id]).await.unwrap();
    tx.commit().await.unwrap();
    let replacement = replacement_with_host_store(&w, steps, true);
    assert_eq!(replacement.recover().await.unwrap(), 1);
    replacement.idle_for_tests().await;
    let calls = w.calls(&id).await;
    assert_eq!(
        calls.iter().find(|call| call["call_id"] == child).unwrap()["state"],
        "uncertain"
    );
    let parent = calls.iter().find(|call| call["tool"] == "exec").unwrap();
    assert_eq!(parent["state"], "uncertain");
    let parent_id = parent["call_id"].as_str().unwrap();
    let events = w.events(&id).await;
    assert!(events.iter().any(|(kind, payload)| kind == "tool.result"
        && payload["call_id"] == parent_id
        && payload["reconciliation_required"] == true));
    assert!(!events.iter().any(|(kind, _)| kind == "turn.completed"));
    assert_eq!(w.deploys.load(Ordering::SeqCst), 0);
}

#[tokio::test]
async fn nested_script_reconciles_when_an_effect_succeeds_but_its_result_cannot_commit() {
    let steps = vec![SyntheticStep::NestedScript {
        source: "call deploy {\"env\":\"fixture\"}\nreturn".into(),
        fuel: 100,
    }];
    let w = fixture_with_host_store(steps.clone(), true).await;
    let id = w
        .start("run nested script", json!({"provider":"synthetic"}))
        .await;
    assert_eq!(w.settled(&id).await["state"], "waiting_approval");
    let child = w
        .calls(&id)
        .await
        .into_iter()
        .find(|call| call["state"] == "pending_approval")
        .unwrap()["call_id"]
        .as_str()
        .unwrap()
        .to_owned();
    w.h.db.connect().await.batch_execute("CREATE FUNCTION fixture_reject_result() RETURNS trigger LANGUAGE plpgsql AS $$ BEGIN IF NEW.kind = 'tool.result' AND NEW.payload->>'tool' = 'deploy' AND NEW.payload->>'state' = 'done' THEN RAISE EXCEPTION 'injected result commit failure'; END IF; RETURN NEW; END $$; CREATE TRIGGER fixture_reject_result BEFORE INSERT ON thread_events FOR EACH ROW EXECUTE FUNCTION fixture_reject_result();").await.unwrap();
    assert_eq!(
        w.decide(&w.alice, &id, &child, "approve").await,
        StatusCode::ACCEPTED
    );
    assert_eq!(w.settled(&id).await["state"], "idle");
    assert_eq!(w.deploys.load(Ordering::SeqCst), 1);
    let calls = w.calls(&id).await;
    assert_eq!(
        calls.iter().find(|call| call["call_id"] == child).unwrap()["state"],
        "uncertain"
    );
    assert_eq!(
        calls.iter().find(|call| call["tool"] == "exec").unwrap()["state"],
        "uncertain"
    );
    let events = w.events(&id).await;
    assert!(events.iter().any(|(kind, payload)| kind == "tool.result"
        && payload["call_id"] == child
        && payload["reconciliation_required"] == true));
    assert!(!events.iter().any(|(kind, _)| kind == "turn.completed"));
    let replacement = replacement_with_host_store(&w, steps, true);
    assert_eq!(replacement.recover().await.unwrap(), 0);
    replacement.idle_for_tests().await;
    assert_eq!(
        w.deploys.load(Ordering::SeqCst),
        1,
        "an uncertain effect must not be repeated"
    );
}

async fn check_nested_snapshot_binding(field: &str, wrong: Value) {
    let w = fixture_with_host_store(
        vec![SyntheticStep::NestedScript {
            source: "call deploy {\"env\":\"fixture\"}\nreturn".into(),
            fuel: 100,
        }],
        true,
    )
    .await;
    let id = w
        .start("run nested script", json!({"provider":"synthetic"}))
        .await;
    assert_eq!(w.settled(&id).await["state"], "waiting_approval");
    let child = w
        .calls(&id)
        .await
        .into_iter()
        .find(|call| call["state"] == "pending_approval")
        .unwrap()["call_id"]
        .as_str()
        .unwrap()
        .to_owned();
    let mut reference = w
        .events(&id)
        .await
        .into_iter()
        .find(|(kind, _)| kind == "script.snapshot.published")
        .unwrap()
        .1;
    reference[field] = wrong;
    let thread_id: uuid::Uuid = id.parse().unwrap();
    let mut client = w.h.db.connect().await;
    let tx = client.transaction().await.unwrap();
    tx.query_one(
        "SELECT 1 FROM threads WHERE id=$1 FOR UPDATE",
        &[&thread_id],
    )
    .await
    .unwrap();
    inject_committed_event(&tx, thread_id, "script.snapshot.published", reference).await;
    tx.commit().await.unwrap();
    assert_eq!(
        w.decide(&w.alice, &id, &child, "approve").await,
        StatusCode::ACCEPTED
    );
    assert_eq!(w.settled(&id).await["state"], "idle");
    assert_eq!(
        w.deploys.load(Ordering::SeqCst),
        0,
        "mismatched {field} must not run the child"
    );
    assert_eq!(
        w.calls(&id)
            .await
            .iter()
            .find(|call| call["tool"] == "exec")
            .unwrap()["state"],
        "failed"
    );
    assert!(w.events(&id).await.iter().any(|(kind, payload)| {
        kind == "turn.failed"
            && payload["error"]
                .as_str()
                .is_some_and(|s| s.contains("snapshot"))
    }));
}

#[tokio::test]
async fn nested_script_rejects_a_snapshot_bound_to_another_parent() {
    check_nested_snapshot_binding("parent_call_id", json!("another-parent")).await;
}

#[tokio::test]
async fn nested_script_rejects_a_snapshot_bound_to_another_machine() {
    check_nested_snapshot_binding("machine_id", json!(uuid::Uuid::new_v4())).await;
}

#[tokio::test]
async fn nested_script_rejects_an_unsupported_snapshot_version() {
    check_nested_snapshot_binding("snapshot_version", json!(999)).await;
}

#[tokio::test]
async fn nested_script_cancellation_closes_parent_and_keeps_prior_effect() {
    let w = fixture_with_host_store(
        vec![SyntheticStep::NestedScript {
            source: "call deploy {\"env\":\"first\"}\ncall deploy {\"env\":\"second\"}\nreturn"
                .into(),
            fuel: 1000,
        }],
        true,
    )
    .await;
    let id = w
        .start("run nested script", json!({"provider":"synthetic"}))
        .await;
    assert_eq!(w.settled(&id).await["state"], "waiting_approval");
    let child = w
        .calls(&id)
        .await
        .into_iter()
        .find(|call| call["state"] == "pending_approval")
        .unwrap()["call_id"]
        .as_str()
        .unwrap()
        .to_owned();
    assert_eq!(
        w.decide(&w.alice, &id, &child, "approve").await,
        StatusCode::ACCEPTED
    );
    assert_eq!(w.settled(&id).await["state"], "waiting_approval");
    let (status, body) = w
        .call(
            &w.alice,
            "POST",
            &format!("/api/v1/threads/{id}/cancel"),
            None,
        )
        .await;
    assert_eq!(status, StatusCode::ACCEPTED, "{body}");
    assert_eq!(w.thread(&id).await["state"], "idle");
    assert_eq!(w.deploys.load(Ordering::SeqCst), 1);
    let calls = w.calls(&id).await;
    assert_eq!(
        calls.iter().find(|call| call["tool"] == "exec").unwrap()["state"],
        "cancelled"
    );
    assert_eq!(
        calls
            .iter()
            .filter(|call| call["tool"] == "deploy" && call["state"] == "cancelled")
            .count(),
        1
    );
    let parent = calls.iter().find(|call| call["tool"] == "exec").unwrap()["call_id"]
        .as_str()
        .unwrap();
    let events = w.events(&id).await;
    assert!(events.iter().any(|(kind, payload)| kind == "tool.result"
        && payload["call_id"] == parent
        && payload["state"] == "cancelled"));
    assert!(events.iter().any(|(kind, _)| kind == "turn.cancelled"));
}

#[tokio::test]
async fn shared_script_journal_refuses_publication_without_the_run_lease() {
    use hearth_control::threads::script_journal::{ScriptChild, cell_id};
    use hearth_script_experiment::{Machine, Stop, parse};
    let w = fixture_with_host_store(
        vec![SyntheticStep::NestedScript {
            source: "call deploy {\"env\":\"fixture\"}\nreturn".into(),
            fuel: 100,
        }],
        true,
    )
    .await;
    let id = w
        .start("run nested script", json!({"provider":"synthetic"}))
        .await;
    let view = w.settled(&id).await;
    assert_eq!(view["state"], "waiting_approval");
    let starter = view["started_by"].as_str().unwrap().parse().unwrap();
    let actor = hearth_control::principal::Principal::User {
        id: starter,
        instance_admin: false,
    };
    let thread_id: uuid::Uuid = id.parse().unwrap();
    let thread =
        w.h.app
            .threads
            .show(&w.h.app.control, &actor, thread_id)
            .await
            .unwrap();
    let parent = w
        .calls(&id)
        .await
        .into_iter()
        .find(|call| call["tool"] == "exec")
        .unwrap()["call_id"]
        .as_str()
        .unwrap()
        .to_owned();
    let mut machine = Machine::new(
        parse("call deploy {\"env\":\"fixture\"}\nreturn").unwrap(),
        100,
    );
    machine.bind_cell(cell_id(thread_id, &parent)).unwrap();
    let Stop::Call(call) = machine.run().unwrap() else {
        panic!("expected child")
    };
    let snapshot = machine.snapshot().unwrap();
    let before = w.h.app.control.rpc().ops().len();
    let result =
        w.h.app
            .threads
            .journal_script_child(
                &thread,
                ScriptChild {
                    parent: &parent,
                    run_seq: 1,
                    step_index: None,
                    call: &call,
                    snapshot: &snapshot.bytes,
                },
            )
            .await;
    assert!(
        result.is_err(),
        "an external caller must not publish under another run's lease"
    );
    assert_eq!(
        w.h.app.control.rpc().ops().len(),
        before,
        "no host publication without the run lease"
    );
    assert_eq!(w.deploys.load(Ordering::SeqCst), 0);
}

#[tokio::test]
async fn shared_script_recovery_refuses_a_child_without_its_snapshot() {
    use hearth_control::threads::script_journal::child_id;
    let w = fixture_with_host_store(
        vec![SyntheticStep::NestedScript {
            source: "call deploy {\"env\":\"fixture\"}\nreturn".into(),
            fuel: 100,
        }],
        true,
    )
    .await;
    let id = w
        .start("run nested script", json!({"provider":"synthetic"}))
        .await;
    assert_eq!(w.settled(&id).await["state"], "waiting_approval");
    let calls = w.calls(&id).await;
    let parent = calls.iter().find(|call| call["tool"] == "exec").unwrap()["call_id"]
        .as_str()
        .unwrap()
        .to_owned();
    let first = calls
        .iter()
        .find(|call| call["state"] == "pending_approval")
        .unwrap()["call_id"]
        .as_str()
        .unwrap()
        .to_owned();
    let orphan = child_id(&parent, 2);
    let thread_id: uuid::Uuid = id.parse().unwrap();
    let mut client = w.h.db.connect().await;
    let tx = client.transaction().await.unwrap();
    tx.query_one(
        "SELECT 1 FROM threads WHERE id=$1 FOR UPDATE",
        &[&thread_id],
    )
    .await
    .unwrap();
    inject_committed_event(&tx, thread_id, "script.child.proposed", json!({"parent_call_id":parent,"call_id":orphan,"invocation":2,"tool":"deploy","arguments":{}})).await;
    tx.execute("INSERT INTO thread_tool_calls (thread_id,call_id,run_seq,reply_seq,position,tool,arguments,class)
        SELECT thread_id,$3,run_seq,(SELECT max(seq) FROM thread_events WHERE thread_id=$1),0,'deploy','{}'::jsonb,'outside'
          FROM thread_tool_calls WHERE thread_id=$1 AND call_id=$2", &[&thread_id, &first, &orphan]).await.unwrap();
    tx.commit().await.unwrap();
    assert_eq!(
        w.decide(&w.alice, &id, &first, "approve").await,
        StatusCode::ACCEPTED
    );
    assert_eq!(w.settled(&id).await["state"], "idle");
    assert_eq!(w.deploys.load(Ordering::SeqCst), 0);
    assert!(w.events(&id).await.iter().any(|(kind, payload)| {
        kind == "turn.failed"
            && payload["error"]
                .as_str()
                .is_some_and(|s| s.contains("no journaled snapshot"))
    }));
}

#[tokio::test]
async fn shared_script_recovery_refuses_done_child_without_a_committed_result() {
    let steps = vec![SyntheticStep::NestedScript {
        source: "call deploy {\"env\":\"fixture\"}\nreturn".into(),
        fuel: 100,
    }];
    let w = fixture_with_host_store(steps.clone(), true).await;
    let id = w
        .start("run nested script", json!({"provider":"synthetic"}))
        .await;
    let view = w.settled(&id).await;
    assert_eq!(view["state"], "waiting_approval");
    let starter: uuid::Uuid = view["started_by"].as_str().unwrap().parse().unwrap();
    let child = w
        .calls(&id)
        .await
        .into_iter()
        .find(|call| call["state"] == "pending_approval")
        .unwrap()["call_id"]
        .as_str()
        .unwrap()
        .to_owned();
    let thread_id: uuid::Uuid = id.parse().unwrap();
    let mut client = w.h.db.connect().await;
    let tx = client.transaction().await.unwrap();
    tx.execute("UPDATE thread_tool_calls SET state='approved',decided_by=$3,decided_at=clock_timestamp() WHERE thread_id=$1 AND call_id=$2", &[&thread_id,&child,&starter]).await.unwrap();
    tx.execute("UPDATE thread_tool_calls SET state='running',started_at=clock_timestamp() WHERE thread_id=$1 AND call_id=$2", &[&thread_id,&child]).await.unwrap();
    tx.execute("UPDATE thread_tool_calls SET state='done',finished_at=clock_timestamp() WHERE thread_id=$1 AND call_id=$2", &[&thread_id,&child]).await.unwrap();
    tx.execute("UPDATE threads SET state='running',lease_owner='crashed-fixture',lease_expires_at=clock_timestamp()-interval '1 second' WHERE id=$1", &[&thread_id]).await.unwrap();
    tx.commit().await.unwrap();
    let replacement = replacement_with_host_store(&w, steps, true);
    assert_eq!(replacement.recover().await.unwrap(), 1);
    replacement.idle_for_tests().await;
    assert_eq!(w.deploys.load(Ordering::SeqCst), 0);
    assert_eq!(
        w.calls(&id)
            .await
            .iter()
            .find(|call| call["tool"] == "exec")
            .unwrap()["state"],
        "failed"
    );
    assert!(w.events(&id).await.iter().any(|(kind, payload)| {
        kind == "turn.failed"
            && payload["error"]
                .as_str()
                .is_some_and(|s| s.contains("result is missing"))
    }));
}

#[tokio::test]
async fn shared_script_recovery_refuses_access_without_the_run_lease() {
    let w = fixture_with_host_store(
        vec![SyntheticStep::NestedScript {
            source: "call deploy {\"env\":\"fixture\"}\nreturn".into(),
            fuel: 100,
        }],
        true,
    )
    .await;
    let id = w
        .start("run nested script", json!({"provider":"synthetic"}))
        .await;
    let view = w.settled(&id).await;
    assert_eq!(view["state"], "waiting_approval");
    let starter = view["started_by"].as_str().unwrap().parse().unwrap();
    let actor = hearth_control::principal::Principal::User {
        id: starter,
        instance_admin: false,
    };
    let thread_id: uuid::Uuid = id.parse().unwrap();
    let parent = w
        .calls(&id)
        .await
        .into_iter()
        .find(|call| call["tool"] == "exec")
        .unwrap()["call_id"]
        .as_str()
        .unwrap()
        .to_owned();
    let events = w.events(&id).await;
    let run_seq = events
        .iter()
        .find(|(kind, _)| kind == "script.snapshot.published")
        .unwrap()
        .1["run_seq"]
        .as_i64()
        .unwrap();
    w.h.db.connect().await.execute("UPDATE threads SET state='running', lease_owner='another-worker', lease_expires_at=clock_timestamp()+interval '1 minute' WHERE id=$1", &[&thread_id]).await.unwrap();
    let thread =
        w.h.app
            .threads
            .show(&w.h.app.control, &actor, thread_id)
            .await
            .unwrap();
    let before = w.h.app.control.rpc().ops().len();
    assert!(
        w.h.app
            .threads
            .recover_script_child(&thread, &parent, run_seq)
            .await
            .is_err()
    );
    assert_eq!(
        w.h.app.control.rpc().ops().len(),
        before,
        "no host read without the run lease"
    );
}

#[tokio::test]
async fn shared_script_recovery_refuses_a_child_with_mismatched_proposal() {
    use hearth_control::threads::script_journal::child_id;
    let w = fixture_with_host_store(
        vec![SyntheticStep::NestedScript {
            source: "call deploy {\"env\":\"fixture\"}\nreturn".into(),
            fuel: 100,
        }],
        true,
    )
    .await;
    let id = w
        .start("run nested script", json!({"provider":"synthetic"}))
        .await;
    assert_eq!(w.settled(&id).await["state"], "waiting_approval");
    let calls = w.calls(&id).await;
    let parent = calls.iter().find(|call| call["tool"] == "exec").unwrap()["call_id"]
        .as_str()
        .unwrap()
        .to_owned();
    let first = calls
        .iter()
        .find(|call| call["state"] == "pending_approval")
        .unwrap()["call_id"]
        .as_str()
        .unwrap()
        .to_owned();
    let child = child_id(&parent, 2);
    let thread_id: uuid::Uuid = id.parse().unwrap();
    let mut client = w.h.db.connect().await;
    let tx = client.transaction().await.unwrap();
    tx.query_one(
        "SELECT 1 FROM threads WHERE id=$1 FOR UPDATE",
        &[&thread_id],
    )
    .await
    .unwrap();
    inject_committed_event(&tx, thread_id, "script.child.proposed", json!({"parent_call_id":parent,"call_id":child,"invocation":2,"tool":"deploy","arguments":{"env":"forged"}})).await;
    tx.execute("INSERT INTO thread_tool_calls (thread_id,call_id,run_seq,reply_seq,position,tool,arguments,class)
        SELECT thread_id,$3,run_seq,(SELECT max(seq) FROM thread_events WHERE thread_id=$1),0,'deploy','{}'::jsonb,'outside'
          FROM thread_tool_calls WHERE thread_id=$1 AND call_id=$2", &[&thread_id, &first, &child]).await.unwrap();
    tx.commit().await.unwrap();
    assert_eq!(
        w.decide(&w.alice, &id, &first, "approve").await,
        StatusCode::ACCEPTED
    );
    assert_eq!(w.settled(&id).await["state"], "idle");
    assert_eq!(w.deploys.load(Ordering::SeqCst), 0);
    assert!(w.events(&id).await.iter().any(|(kind, payload)| {
        kind == "turn.failed"
            && payload["error"]
                .as_str()
                .is_some_and(|s| s.contains("proposal does not match"))
    }));
}

#[tokio::test]
async fn shared_script_recovery_refuses_a_done_child_with_a_mismatched_result() {
    let steps = vec![SyntheticStep::NestedScript {
        source: "call deploy {\"env\":\"fixture\"}\nreturn".into(),
        fuel: 100,
    }];
    let w = fixture_with_host_store(steps.clone(), true).await;
    let id = w
        .start("run nested script", json!({"provider":"synthetic"}))
        .await;
    let view = w.settled(&id).await;
    assert_eq!(view["state"], "waiting_approval");
    let starter: uuid::Uuid = view["started_by"].as_str().unwrap().parse().unwrap();
    let child = w
        .calls(&id)
        .await
        .into_iter()
        .find(|call| call["state"] == "pending_approval")
        .unwrap()["call_id"]
        .as_str()
        .unwrap()
        .to_owned();
    let thread_id: uuid::Uuid = id.parse().unwrap();
    let mut client = w.h.db.connect().await;
    let tx = client.transaction().await.unwrap();
    tx.query_one(
        "SELECT 1 FROM threads WHERE id=$1 FOR UPDATE",
        &[&thread_id],
    )
    .await
    .unwrap();
    tx.execute("UPDATE thread_tool_calls SET state='approved',decided_by=$3,decided_at=clock_timestamp() WHERE thread_id=$1 AND call_id=$2", &[&thread_id,&child,&starter]).await.unwrap();
    tx.execute("UPDATE thread_tool_calls SET state='running',started_at=clock_timestamp() WHERE thread_id=$1 AND call_id=$2", &[&thread_id,&child]).await.unwrap();
    tx.execute("UPDATE thread_tool_calls SET state='done',finished_at=clock_timestamp() WHERE thread_id=$1 AND call_id=$2", &[&thread_id,&child]).await.unwrap();
    inject_committed_event(&tx, thread_id, "tool.result", json!({"call_id":child,"tool":"search","state":"done","output":"wrong","is_error":false,"reconciliation_required":false})).await;
    tx.execute("UPDATE threads SET state='running',lease_owner='crashed-fixture',lease_expires_at=clock_timestamp()-interval '1 second' WHERE id=$1", &[&thread_id]).await.unwrap();
    tx.commit().await.unwrap();
    let replacement = replacement_with_host_store(&w, steps, true);
    assert_eq!(replacement.recover().await.unwrap(), 1);
    replacement.idle_for_tests().await;
    assert_eq!(w.deploys.load(Ordering::SeqCst), 0);
    assert_eq!(
        w.calls(&id)
            .await
            .iter()
            .find(|call| call["tool"] == "exec")
            .unwrap()["state"],
        "failed"
    );
    assert!(w.events(&id).await.iter().any(|(kind, payload)| {
        kind == "turn.failed"
            && payload["error"]
                .as_str()
                .is_some_and(|s| s.contains("result does not match"))
    }));
}

#[tokio::test]
async fn shared_script_recovery_resumes_from_committed_result_without_repeating_effect() {
    let steps = vec![SyntheticStep::NestedScript {
        source: "const first = await tools.deploy({env: \"first\"}); await tools.deploy({env: first}); return first;".into(), fuel: 1000,
    }];
    let w = fixture_with_host_store(steps.clone(), true).await;
    let id = w
        .start("run nested script", json!({"provider":"synthetic"}))
        .await;
    let view = w.settled(&id).await;
    assert_eq!(view["state"], "waiting_approval");
    let starter: uuid::Uuid = view["started_by"].as_str().unwrap().parse().unwrap();
    let first = w
        .calls(&id)
        .await
        .into_iter()
        .find(|call| call["state"] == "pending_approval")
        .unwrap()["call_id"]
        .as_str()
        .unwrap()
        .to_owned();
    let thread_id: uuid::Uuid = id.parse().unwrap();
    // Fault injection models a committed first result immediately before a worker crash.
    w.deploys.fetch_add(1, Ordering::SeqCst);
    let mut client = w.h.db.connect().await;
    let tx = client.transaction().await.unwrap();
    tx.query_one(
        "SELECT 1 FROM threads WHERE id=$1 FOR UPDATE",
        &[&thread_id],
    )
    .await
    .unwrap();
    tx.execute("UPDATE thread_tool_calls SET state='approved',decided_by=$3,decided_at=clock_timestamp() WHERE thread_id=$1 AND call_id=$2", &[&thread_id,&first,&starter]).await.unwrap();
    tx.execute("UPDATE thread_tool_calls SET state='running',started_at=clock_timestamp() WHERE thread_id=$1 AND call_id=$2", &[&thread_id,&first]).await.unwrap();
    tx.execute("UPDATE thread_tool_calls SET state='done',finished_at=clock_timestamp() WHERE thread_id=$1 AND call_id=$2", &[&thread_id,&first]).await.unwrap();
    inject_committed_event(&tx, thread_id, "tool.result", json!({"call_id":first,"tool":"deploy","state":"done","output":"deployed first","is_error":false,"reconciliation_required":false})).await;
    tx.execute("UPDATE threads SET state='running',lease_owner='crashed-fixture',lease_expires_at=clock_timestamp()-interval '1 second' WHERE id=$1", &[&thread_id]).await.unwrap();
    tx.commit().await.unwrap();
    let replacement = replacement_with_host_store(&w, steps, true);
    assert_eq!(replacement.recover().await.unwrap(), 1);
    replacement.idle_for_tests().await;
    assert_eq!(w.thread(&id).await["state"], "waiting_approval");
    assert_eq!(
        w.deploys.load(Ordering::SeqCst),
        1,
        "the committed first effect must not be repeated"
    );
    let calls = w.calls(&id).await;
    let second = calls
        .iter()
        .find(|call| call["state"] == "pending_approval")
        .unwrap();
    assert_eq!(second["arguments"]["env"], "deployed first");
    let child = second["call_id"].as_str().unwrap();
    let actor = hearth_control::principal::Principal::User {
        id: starter,
        instance_admin: false,
    };
    replacement
        .decide(&w.h.app.control, &actor, thread_id, child, false)
        .await
        .unwrap();
    replacement.idle_for_tests().await;
    assert_eq!(w.deploys.load(Ordering::SeqCst), 1);
    assert_eq!(w.thread(&id).await["state"], "idle");
}

#[tokio::test]
async fn shared_script_recovery_refuses_corrupt_host_snapshot_before_effect() {
    let w = fixture_with_host_store(
        vec![SyntheticStep::NestedScript {
            source: "call deploy {\"env\":\"fixture\"}\nreturn".into(),
            fuel: 100,
        }],
        true,
    )
    .await;
    let id = w
        .start("run nested script", json!({"provider":"synthetic"}))
        .await;
    assert_eq!(w.settled(&id).await["state"], "waiting_approval");
    let child = w
        .calls(&id)
        .await
        .into_iter()
        .find(|call| call["state"] == "pending_approval")
        .unwrap()["call_id"]
        .as_str()
        .unwrap()
        .to_owned();
    let events = w.events(&id).await;
    let hash = events
        .iter()
        .find(|(kind, _)| kind == "script.snapshot.published")
        .unwrap()
        .1["sha256"]
        .as_str()
        .unwrap();
    w.h.app.control.rpc().corrupt_script_snapshot(hash);
    assert_eq!(
        w.decide(&w.alice, &id, &child, "approve").await,
        StatusCode::ACCEPTED
    );
    assert_eq!(w.settled(&id).await["state"], "idle");
    assert_eq!(w.deploys.load(Ordering::SeqCst), 0);
    assert_eq!(
        w.calls(&id)
            .await
            .iter()
            .find(|call| call["tool"] == "exec")
            .unwrap()["state"],
        "failed"
    );
    assert!(w.events(&id).await.iter().any(|(kind, payload)| {
        kind == "turn.failed"
            && payload["error"]
                .as_str()
                .is_some_and(|s| s.contains("digest mismatch"))
    }));
}
