#![cfg(feature = "synthetic-provider")]
//! Customer-style built-in execution using a test-only SSH runner surrogate.
mod common;
#[path = "support/mcp_http_fixture.rs"]
mod mcp_http_fixture;
#[path = "support/mcp_tls_fixture.rs"]
mod mcp_tls_fixture;
use axum::http::StatusCode;
use common::agent::{self, World};
use common::harness::Harness;
use common::sshd::TestSshd;
use hearth_control::models::ModelKind;
use hearth_control::sshexec::AgentKey;
use hearth_control::threads::MachineAccess;
use hearth_control::threads::mcp_gateway::{McpGateway, McpTransport, McpTransportError};
use hearth_control::threads::script_gateway::{
    GatewayOutcome, GatewayPermit, GatewayScope, ScriptGateway,
};
use hearth_control::tools::{Class, Extra, Replay, Spec};
use hearth_testmodel::{Reply, ScriptedModel};
use serde_json::json;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

async fn builtin_fixture(replies: Vec<Reply>) -> World {
    builtin_fixture_with_mcp(replies, None).await
}

enum McpFixture {
    Ready(
        Box<hearth_agent_tools::mcp_host::LazyMcpHost>,
        Arc<dyn McpTransport>,
    ),
    Configured {
        endpoint: String,
        bearer_file: std::path::PathBuf,
    },
    Observed {
        host: Box<hearth_agent_tools::mcp_host::LazyMcpHost>,
        transport: Arc<dyn McpTransport>,
        observer: Arc<ReservationObserver>,
    },
    OversizedSchema,
}

#[derive(Default)]
struct ReservationObserver {
    calls: AtomicUsize,
    fourth: tokio::sync::Notify,
    hold_after_acquire: std::sync::atomic::AtomicBool,
    acquired: tokio::sync::Notify,
    proceed: tokio::sync::Notify,
}

async fn builtin_fixture_with_mcp(
    replies: Vec<Reply>,
    configured_mcp: Option<McpFixture>,
) -> World {
    builtin_fixture_with_mode(replies, configured_mcp, true).await
}

async fn builtin_fixture_with_mode(
    replies: Vec<Reply>,
    configured_mcp: Option<McpFixture>,
    enable_exec: bool,
) -> World {
    builtin_fixture_with_runner(replies, configured_mcp, enable_exec, None).await
}

async fn builtin_fixture_with_runner(
    replies: Vec<Reply>,
    configured_mcp: Option<McpFixture>,
    enable_exec: bool,
    runner_relay: Option<std::net::SocketAddr>,
) -> World {
    builtin_fixture_with_guest_ssh(replies, configured_mcp, enable_exec, runner_relay, None).await
}

async fn builtin_fixture_with_guest_ssh(
    replies: Vec<Reply>,
    configured_mcp: Option<McpFixture>,
    enable_exec: bool,
    runner_relay: Option<std::net::SocketAddr>,
    guest_ssh: Option<hearth_control::threads::SshOverride>,
) -> World {
    let chat = ScriptedModel::start(replies).await.unwrap();
    let compressor = ScriptedModel::start(vec![]).await.unwrap();
    let mut configs = vec![
        agent::model("chat", &chat),
        agent::model("small", &compressor),
    ];
    for config in &mut configs {
        config.kind = ModelKind::OpenaiResponses;
    }
    let deploys = Arc::new(AtomicUsize::new(0));
    let oversized_schema = matches!(&configured_mcp, Some(McpFixture::OversizedSchema));
    let observer = match &configured_mcp {
        Some(McpFixture::Observed { observer, .. }) => Some(observer.clone()),
        _ => None,
    };
    let gateway = Arc::new(FixtureGateway {
        scope: std::sync::Mutex::new(None),
        calls: deploys.clone(),
        validations: AtomicUsize::new(0),
        mcp: std::sync::OnceLock::new(),
        observer,
        oversized_schema,
    });
    let lease = Duration::from_secs(30);
    let mut parts = None;
    let h = Harness::with_threads_and_keys(|pool, keys| {
        let sshd = TestSshd::start(&keys.join("user_ca.pub"));
        let key = AgentKey::ensure(&sshd.dir.0.join("agent_ed25519")).unwrap();
        let wrapper = sshd.dir.0.join("runner-wrapper.sh");
        let runner_command = if let Some(address) = runner_relay {
            assert!(address.ip().is_loopback());
            let client = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("tests/support/real_guest_runner_client.py");
            format!("/usr/bin/env python3 {} {} {}", hearth_control::sshexec::quote(client.to_str().unwrap()), hearth_control::sshexec::quote(&address.ip().to_string()), address.port())
        } else {
            hearth_control::sshexec::quote(env!("CARGO_BIN_EXE_hearth-script-test-runner"))
        };
        std::fs::write(&wrapper, format!("#!/bin/sh\ncase \"$SSH_ORIGINAL_COMMAND\" in\n  *'/usr/local/libexec/hearth-script 134217728'*) exec {runner_command} ;;\n  *) exec /bin/sh -c \"$SSH_ORIGINAL_COMMAND\" ;;\nesac\n")).unwrap();
        sshd.add_config(&format!("ForceCommand /bin/sh {}", wrapper.display()));
        let threads = agent::service(pool, &configs, lease, &key, &sshd, &deploys)
            .with_extra_tool(search_fixture())
            .with_extra_tool(dynamic_gateway_fixture(deploys.clone()))
            .with_script_gateway(gateway.clone());
        let threads = if let Some(target) = guest_ssh { threads.with_ssh_override(target) } else { threads };
        let threads = if enable_exec { threads.with_script_exec() } else { threads };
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
    w.h.app.control.rpc().enable_script_snapshots();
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
    let row = w.h.db.connect().await.query_one(
        "SELECT t.id, m.id, u.id FROM teams t JOIN machines m ON m.team_id=t.id JOIN users u ON u.email='alice@example.test' WHERE t.slug='acme' AND m.name='dev'", &[]
    ).await.unwrap();
    let scope = GatewayScope {
        team: row.get(0),
        machine: row.get(1),
        starter: row.get(2),
    };
    *gateway.scope.lock().unwrap() = Some(scope);
    let mcp = match configured_mcp {
        Some(McpFixture::Configured {
            endpoint,
            bearer_file,
        }) => {
            let config = hearth_control::threads::mcp_http::McpHttpConfig {
                server: "issues".into(),
                endpoint,
                bearer_file: Some(bearer_file),
                tools: vec!["resolve".into()],
                team: scope.team,
                machine: scope.machine,
                starter: scope.starter,
                timeout_secs: 5,
            };
            config
                .connect_local_for_tests()
                .await
                .unwrap_or_else(|_| panic!("configured MCP connection"))
        }
        Some(McpFixture::Ready(host, transport)) => {
            McpGateway::new(scope, *host, transport).unwrap()
        }
        Some(McpFixture::Observed {
            host, transport, ..
        }) => McpGateway::new(scope, *host, transport).unwrap(),
        None | Some(McpFixture::OversizedSchema) => McpGateway::new(
            scope,
            fixture_mcp_host(),
            Arc::new(FixtureMcpTransport(w.deploys.clone())),
        )
        .unwrap(),
    };
    assert!(gateway.mcp.set(mcp).is_ok());
    w
}

#[tokio::test]
async fn exec_is_not_offered_or_dispatched_without_opt_in() {
    let w = builtin_fixture_with_mode(
        vec![
            Reply::tool("script-parent", "exec", json!({"source":"return 1;"})),
            Reply::text("Unavailable."),
        ],
        None,
        false,
    )
    .await;
    let id = w.start("run a script", json!({})).await;
    assert_eq!(w.settled(&id).await["state"], "idle");
    assert!(
        !w.chat.requests()[0].body["tools"]
            .as_array()
            .unwrap()
            .iter()
            .any(|tool| tool["name"] == "exec")
    );
    assert!(!w.events(&id).await.iter().any(|(kind, _)| kind == "script.child.proposed" || kind == "script.snapshot.published"));
    assert_eq!(w.deploys.load(Ordering::SeqCst), 0);
}

#[tokio::test]
async fn unavailable_snapshot_store_stops_before_child_dispatch() {
    let w = builtin_fixture(vec![
        Reply::tool(
            "script-parent",
            "exec",
            json!({"source":"await tools.mcp__remote__archive({id: \"42\"}); return 1;"}),
        ),
        Reply::text("Could not run."),
    ])
    .await;
    w.h.app.control.rpc().make_script_snapshots_unavailable();
    let id = w.start("archive issue", json!({})).await;
    assert_eq!(w.settled(&id).await["state"], "idle");
    assert_eq!(w.deploys.load(Ordering::SeqCst), 0);
    let events = w.events(&id).await;
    assert!(
        !events
            .iter()
            .any(|(kind, _)| kind == "script.child.proposed")
    );
    assert!(events.iter().any(|(kind, p)| kind == "tool.result"
        && p["call_id"] == "script-parent"
        && p["state"] == "failed"));
}

#[tokio::test]
async fn recovery_reconciles_terminal_reservations_and_preserves_live_uploads() {
    let w = builtin_fixture(vec![
        Reply::text("Finished."),
        Reply::tool(
            "script-parent",
            "exec",
            json!({"source":"await tools.deploy({env:'prod'}); return 1;"}),
        ),
        Reply::text("Finished."),
    ])
    .await;
    let finished = w.start("finish", json!({})).await;
    assert_eq!(w.settled(&finished).await["state"], "idle");
    let finished_id: uuid::Uuid = finished.parse().unwrap();
    let client = w.h.db.connect().await;
    client.execute("INSERT INTO script_snapshot_publications (id,thread_id,parent_call_id,run_seq,invocation,lease_owner,host_id,sha256) SELECT $1,t.id,'stale',1,1,'old-owner',m.host_id,repeat('0',64) FROM threads t JOIN machines m ON m.id=t.machine_id WHERE t.id=$2", &[&uuid::Uuid::new_v4(), &finished_id]).await.unwrap();
    let pause = Arc::new(common::SnapshotPause::default());
    w.h.app.control.rpc().pause_snapshot_finish(pause.clone());
    let active = w.start("deploy production", json!({})).await;
    tokio::time::timeout(Duration::from_secs(10), pause.reached.notified())
        .await
        .unwrap();
    let active_id: uuid::Uuid = active.parse().unwrap();
    assert_eq!(w.h.app.threads.recover().await.unwrap(), 0);
    let stale: i64 = client
        .query_one(
            "SELECT count(*) FROM script_snapshot_publications WHERE thread_id=$1",
            &[&finished_id],
        )
        .await
        .unwrap()
        .get(0);
    let live: i64 = client
        .query_one(
            "SELECT count(*) FROM script_snapshot_publications WHERE thread_id=$1",
            &[&active_id],
        )
        .await
        .unwrap()
        .get(0);
    assert_eq!(stale, 0);
    assert_eq!(live, 1);
    pause.release.notify_one();
    assert_eq!(w.settled(&active).await["state"], "waiting_approval");
    let calls = w.calls(&active).await;
    let child = calls.iter().find(|call| call["tool"] == "deploy").unwrap();
    assert_eq!(
        w.decide(
            &w.alice,
            &active,
            child["call_id"].as_str().unwrap(),
            "approve"
        )
        .await,
        StatusCode::ACCEPTED
    );
    assert_eq!(w.settled(&active).await["state"], "idle");
    assert_eq!(w.deploys.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn expired_publisher_reservation_is_reconciled_before_safe_resume() {
    let w = builtin_fixture(vec![
        Reply::tool(
            "script-parent",
            "exec",
            json!({"source":"await tools.deploy({env:'prod'}); return 1;"}),
        ),
        Reply::text("Finished."),
    ])
    .await;
    let pause = Arc::new(common::SnapshotPause::default());
    w.h.app.control.rpc().pause_snapshot_finish(pause.clone());
    let id = w.start("deploy production", json!({})).await;
    tokio::time::timeout(Duration::from_secs(10), pause.reached.notified())
        .await
        .unwrap();
    let thread: uuid::Uuid = id.parse().unwrap();
    let client = w.h.db.connect().await;
    let old_owner: String = client
        .query_one(
            "SELECT lease_owner FROM script_snapshot_publications WHERE thread_id=$1",
            &[&thread],
        )
        .await
        .unwrap()
        .get(0);
    client
        .execute(
            "UPDATE threads SET lease_expires_at=clock_timestamp()-interval '1 second' WHERE id=$1",
            &[&thread],
        )
        .await
        .unwrap();
    let mut configs = vec![
        agent::model("chat", &w.chat),
        agent::model("small", &w.compressor),
    ];
    for config in &mut configs {
        config.kind = ModelKind::OpenaiResponses;
    }
    let replacement = agent::service(
        w.h.db.pool.clone(),
        &configs,
        w.lease,
        &w.key,
        &w.sshd,
        &w.deploys,
    )
    .with_extra_tool(search_fixture())
    .with_script_exec();
    let access: Arc<dyn MachineAccess> = w.h.app.clone();
    replacement.attach(Arc::downgrade(&access));
    assert_eq!(replacement.recover().await.unwrap(), 1);
    let old_reservations: i64 = client.query_one("SELECT count(*) FROM script_snapshot_publications WHERE thread_id=$1 AND lease_owner=$2", &[&thread, &old_owner]).await.unwrap().get(0);
    assert_eq!(old_reservations, 0);
    replacement.idle_for_tests().await;
    pause.release.notify_one();
    w.h.app.threads.idle_for_tests().await;
    assert_eq!(w.thread(&id).await["state"], "waiting_approval");
    assert_eq!(w.deploys.load(Ordering::SeqCst), 0);
    let calls = w.calls(&id).await;
    let children: Vec<_> = calls
        .iter()
        .filter(|call| call["tool"] == "deploy")
        .collect();
    assert_eq!(children.len(), 1);
    assert_eq!(
        w.decide(
            &w.alice,
            &id,
            children[0]["call_id"].as_str().unwrap(),
            "approve"
        )
        .await,
        StatusCode::ACCEPTED
    );
    assert_eq!(w.settled(&id).await["state"], "idle");
    assert_eq!(w.deploys.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn snapshot_deletion_reservation_excludes_live_and_future_publications() {
    let w = builtin_fixture(vec![
        Reply::tool(
            "script-parent",
            "exec",
            json!({"source":"await tools.deploy({env:'prod'}); return 1;"}),
        ),
        Reply::text("Finished."),
    ])
    .await;
    let mut client = w.h.db.connect().await;
    client
        .query_one("SELECT activate_script_snapshot_fence()", &[])
        .await
        .unwrap();
    let pause = Arc::new(common::SnapshotPause::default());
    w.h.app.control.rpc().pause_snapshot_finish(pause.clone());
    let id = w.start("deploy production", json!({})).await;
    tokio::time::timeout(Duration::from_secs(10), pause.reached.notified())
        .await
        .unwrap();
    let thread: uuid::Uuid = id.parse().unwrap();
    let live = client
        .query_one(
            "SELECT host_id,sha256 FROM script_snapshot_publications WHERE thread_id=$1",
            &[&thread],
        )
        .await
        .unwrap();
    let host: uuid::Uuid = live.get(0);
    let live_hash: String = live.get(1);
    let result: Option<i64> = client
        .query_one(
            "SELECT reserve_script_snapshot_deletion($1,$2)",
            &[&host, &live_hash],
        )
        .await
        .unwrap()
        .get(0);
    assert!(result.is_none(), "an active upload must remain live");
    let orphan = "d".repeat(64);
    assert_ne!(orphan, live_hash);
    let tx = client.transaction().await.unwrap();
    let generation: i64 = tx
        .query_one(
            "SELECT reserve_script_snapshot_deletion($1,$2)",
            &[&host, &orphan],
        )
        .await
        .unwrap()
        .get::<_, Option<i64>>(0)
        .expect("unreferenced snapshot is eligible");
    let retry: Option<i64> = tx
        .query_one(
            "SELECT reserve_script_snapshot_deletion($1,$2)",
            &[&host, &orphan],
        )
        .await
        .unwrap()
        .get(0);
    assert_eq!(
        retry,
        Some(generation),
        "recovery must reuse the same generation"
    );
    let writer = w.h.db.connect().await;
    let pid: i32 = writer
        .query_one("SELECT pg_backend_pid()", &[])
        .await
        .unwrap()
        .get(0);
    let pending_hash = orphan.clone();
    let pending = tokio::spawn(async move {
        writer.execute("INSERT INTO script_snapshot_publications (id,thread_id,parent_call_id,run_seq,invocation,lease_owner,host_id,sha256) SELECT $1,thread_id,parent_call_id,run_seq,invocation,lease_owner,host_id,$2 FROM script_snapshot_publications WHERE thread_id=$3", &[&uuid::Uuid::new_v4(), &pending_hash, &thread]).await
    });
    let observer = w.h.db.connect().await;
    tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            let waiting: bool = observer.query_one("SELECT coalesce((SELECT wait_event_type='Lock' FROM pg_stat_activity WHERE pid=$1),false)", &[&pid]).await.unwrap().get(0);
            if waiting { break; }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    }).await.expect("publisher must wait for the deletion reservation");
    tx.commit().await.unwrap();
    assert!(
        pending.await.unwrap().is_err(),
        "a tombstone must block new publishers"
    );
    if std::env::var("HEARTH_TEST_DATABASE_ROLE").is_ok() {
        let serving = w.h.db.pool.get().await.unwrap();
        let another = "e".repeat(64);
        let reserved: Option<i64> = serving
            .query_one(
                "SELECT reserve_script_snapshot_deletion($1,$2)",
                &[&host, &another],
            )
            .await
            .unwrap()
            .get(0);
        assert!(
            reserved.is_some(),
            "the serving role must be able to reserve a deletion"
        );
    }
    pause.release.notify_one();
    assert_eq!(w.settled(&id).await["state"], "waiting_approval");
    let committed: Option<i64> = client
        .query_one(
            "SELECT reserve_script_snapshot_deletion($1,$2)",
            &[&host, &live_hash],
        )
        .await
        .unwrap()
        .get(0);
    assert!(
        committed.is_none(),
        "a journaled snapshot must remain live after its upload reservation is gone"
    );
}

#[tokio::test]
async fn snapshot_fence_allows_reserved_publication_and_refuses_old_writer() {
    let w = builtin_fixture(vec![
        Reply::tool(
            "script-parent",
            "exec",
            json!({"source":"await tools.deploy({env:'prod'}); return 1;"}),
        ),
        Reply::text("Finished."),
    ])
    .await;
    let mut client = w.h.db.connect().await;
    client
        .query_one("SELECT activate_script_snapshot_fence()", &[])
        .await
        .unwrap();
    if std::env::var("HEARTH_TEST_DATABASE_ROLE").is_ok() {
        let serving = w.h.db.pool.get().await.unwrap();
        assert!(
            serving
                .execute("UPDATE script_snapshot_gc_fence SET enabled=false", &[])
                .await
                .is_err()
        );
        assert!(
            serving
                .query_one("SELECT activate_script_snapshot_fence()", &[])
                .await
                .is_err()
        );
    }
    let pause = Arc::new(common::SnapshotPause::default());
    w.h.app.control.rpc().pause_snapshot_finish(pause.clone());
    let id = w.start("deploy production", json!({})).await;
    tokio::time::timeout(Duration::from_secs(10), pause.reached.notified())
        .await
        .unwrap();
    let thread: uuid::Uuid = id.parse().unwrap();
    let tx = client.transaction().await.unwrap();
    let machine: uuid::Uuid = tx
        .query_one(
            "SELECT machine_id FROM threads WHERE id=$1 FOR UPDATE",
            &[&thread],
        )
        .await
        .unwrap()
        .get(0);
    let host: uuid::Uuid = tx
        .query_one("SELECT host_id FROM machines WHERE id=$1", &[&machine])
        .await
        .unwrap()
        .get(0);
    let machine_seq: i64 = tx
        .query_one(
            "UPDATE machine_event_counters SET seq=seq+1 WHERE machine_id=$1 RETURNING seq",
            &[&machine],
        )
        .await
        .unwrap()
        .get(0);
    let seq: i64 = tx
        .query_one(
            "SELECT coalesce(max(seq),0)+1 FROM thread_events WHERE thread_id=$1",
            &[&thread],
        )
        .await
        .unwrap()
        .get(0);
    let hash = "a".repeat(64);
    let reservation = tx.query_one("SELECT run_seq, invocation, sha256 FROM script_snapshot_publications WHERE thread_id=$1", &[&thread]).await.unwrap();
    assert_ne!(reservation.get::<_, String>(2), hash);
    let payload = json!({"host":host,"sha256":hash,"store_key":hash,"run_seq":reservation.get::<_, i64>(0),"invocation":reservation.get::<_, i64>(1)});
    let rejected = tx.execute("INSERT INTO thread_events(thread_id,seq,machine_id,machine_seq,actor_kind,kind,payload) VALUES($1,$2,$3,$4,'system','script.snapshot.published',$5)", &[&thread, &seq, &machine, &machine_seq, &payload]).await;
    assert!(
        rejected.is_err(),
        "an old unreserved writer must be rejected"
    );
    tx.rollback().await.unwrap();
    pause.release.notify_one();
    assert_eq!(w.settled(&id).await["state"], "waiting_approval");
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
    assert!(
        client
            .execute("UPDATE script_snapshot_gc_fence SET enabled=false", &[])
            .await
            .is_err()
    );
}

#[tokio::test]
async fn snapshot_reference_survives_journal_redaction() {
    let w = builtin_fixture(vec![
        Reply::tool(
            "script-parent",
            "exec",
            json!({"source":"await tools.deploy({env:'prod'}); return 1;"}),
        ),
        Reply::text("Finished."),
    ])
    .await;
    let id = w.start("deploy production", json!({})).await;
    assert_eq!(w.settled(&id).await["state"], "waiting_approval");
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
    let thread: uuid::Uuid = id.parse().unwrap();
    let client = w.h.db.connect().await;
    let row = client.query_one("SELECT seq,payload FROM thread_events WHERE thread_id=$1 AND kind='script.snapshot.published'", &[&thread]).await.unwrap();
    let seq: i64 = row.get(0);
    let mut payload: serde_json::Value = row.get(1);
    let host = payload["host"].as_str().unwrap().to_owned();
    let hash = payload["sha256"].as_str().unwrap().to_owned();
    let (_, expected) = hearth_control::redaction::read_event(&client, thread, seq)
        .await
        .unwrap()
        .unwrap();
    payload["sha256"] = json!("[REDACTED]");
    payload["store_key"] = json!("[REDACTED]");
    let outcome = hearth_control::redaction::redact_event(
        &client,
        thread,
        seq,
        &expected,
        &payload,
        uuid::Uuid::new_v4(),
        uuid::Uuid::new_v4(),
        &std::collections::BTreeMap::new(),
    )
    .await
    .unwrap();
    assert_eq!(outcome, hearth_control::redaction::Outcome::Applied);
    let reference = client.query_one("SELECT host,sha256,uncertain FROM script_snapshot_references WHERE thread_id=$1 AND seq=$2", &[&thread, &seq]).await.unwrap();
    assert_eq!(
        reference.get::<_, Option<String>>(0).as_deref(),
        Some(host.as_str())
    );
    assert_eq!(
        reference.get::<_, Option<String>>(1).as_deref(),
        Some(hash.as_str())
    );
    assert!(!reference.get::<_, bool>(2));
}

#[tokio::test]
async fn snapshot_publication_is_reserved_until_child_commit() {
    let w = builtin_fixture(vec![
        Reply::tool(
            "script-parent",
            "exec",
            json!({"source":"await tools.deploy({env:'prod'}); return 1;"}),
        ),
        Reply::text("Finished."),
    ])
    .await;
    let pause = Arc::new(common::SnapshotPause::default());
    w.h.app.control.rpc().pause_snapshot_finish(pause.clone());
    let id = w.start("deploy production", json!({})).await;
    tokio::time::timeout(Duration::from_secs(10), pause.reached.notified())
        .await
        .unwrap();
    let thread: uuid::Uuid = id.parse().unwrap();
    let client = w.h.db.connect().await;
    let reserved: i64 = client.query_one("SELECT count(*) FROM script_snapshot_publications WHERE thread_id=$1 AND parent_call_id='script-parent'", &[&thread]).await.unwrap().get(0);
    assert_eq!(reserved, 1);
    assert!(!w.events(&id).await.iter().any(|(kind, _)| kind == "script.snapshot.published" || kind == "script.child.proposed"));
    assert_eq!(w.deploys.load(Ordering::SeqCst), 0);
    pause.release.notify_one();
    assert_eq!(w.settled(&id).await["state"], "waiting_approval");
    let remaining: i64 = client
        .query_one(
            "SELECT count(*) FROM script_snapshot_publications WHERE thread_id=$1",
            &[&thread],
        )
        .await
        .unwrap()
        .get(0);
    assert_eq!(remaining, 0);
    assert!(
        w.events(&id)
            .await
            .iter()
            .any(|(kind, _)| kind == "script.snapshot.published")
    );
}

#[tokio::test]
async fn lost_snapshot_finish_reply_recovers_before_customer_approval() {
    let w = builtin_fixture(vec![
        Reply::tool(
            "script-parent",
            "exec",
            json!({"source":"const result = await tools.deploy({env: 'prod'}); return result;"}),
        ),
        Reply::text("Finished.").expecting("deployed prod"),
    ])
    .await;
    w.h.app
        .control
        .rpc()
        .lose_snapshot_reply("script_snapshot_finish");
    let id = w.start("deploy production", json!({})).await;
    assert_eq!(w.settled(&id).await["state"], "waiting_approval");
    assert_eq!(w.deploys.load(Ordering::SeqCst), 0);
    assert_eq!(
        w.h.app
            .control
            .rpc()
            .ops()
            .iter()
            .filter(|op| *op == "script_snapshot_finish")
            .count(),
        2
    );
    let calls = w.calls(&id).await;
    let child = calls.iter().find(|call| call["tool"] == "deploy").unwrap();
    assert_eq!(
        w.decide(&w.alice, &id, child["call_id"].as_str().unwrap(), "approve")
            .await,
        StatusCode::ACCEPTED
    );
    assert_eq!(w.settled(&id).await["state"], "idle");
    assert_eq!(w.deploys.load(Ordering::SeqCst), 1);
    let events = w.events(&id).await;
    assert_eq!(
        events
            .iter()
            .filter(|(kind, _)| kind == "script.snapshot.published")
            .count(),
        1
    );
    assert_eq!(
        events
            .iter()
            .filter(|(kind, payload)| kind == "tool.result"
                && payload["tool"] == "deploy"
                && payload["state"] == "done")
            .count(),
        1
    );
}

#[tokio::test]
async fn snapshot_publication_without_child_commit_does_not_dispatch() {
    let w = builtin_fixture(vec![
        Reply::tool(
            "script-parent",
            "exec",
            json!({"source":"await tools.mcp__remote__archive({id: \"42\"}); return 1;"}),
        ),
        Reply::text("Could not run."),
    ])
    .await;
    w.h.db.connect().await.batch_execute(
        "CREATE FUNCTION fixture_reject_script_child() RETURNS trigger LANGUAGE plpgsql AS $$ BEGIN IF NEW.tool = 'mcp__remote__archive' THEN RAISE EXCEPTION 'injected child insert failure'; END IF; RETURN NEW; END $$; CREATE TRIGGER fixture_reject_script_child BEFORE INSERT ON thread_tool_calls FOR EACH ROW EXECUTE FUNCTION fixture_reject_script_child();"
    ).await.unwrap();
    let id = w.start("archive issue", json!({})).await;
    assert_eq!(w.settled(&id).await["state"], "idle");
    assert!(
        w.h.app
            .control
            .rpc()
            .ops()
            .iter()
            .any(|op| op == "script_snapshot_finish")
    );
    assert!(w.h.app.control.rpc().has_published_script_snapshot());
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
    assert_eq!(
        reservations, 0,
        "failed publication must release its reservation"
    );
    assert_eq!(w.deploys.load(Ordering::SeqCst), 0);
    assert!(
        w.calls(&id)
            .await
            .iter()
            .all(|call| call["tool"] != "mcp__remote__archive")
    );
    let events = w.events(&id).await;
    assert!(!events.iter().any(|(kind, _)| kind == "script.snapshot.published" || kind == "script.child.proposed"));
    assert!(events.iter().any(|(kind, payload)| kind == "tool.result"
        && payload["call_id"] == "script-parent"
        && payload["state"] == "failed"));
}

struct FixtureGateway {
    scope: std::sync::Mutex<Option<GatewayScope>>,
    calls: Arc<AtomicUsize>,
    validations: AtomicUsize,
    mcp: std::sync::OnceLock<McpGateway>,
    observer: Option<Arc<ReservationObserver>>,
    oversized_schema: bool,
}

fn fixture_mcp_host() -> hearth_agent_tools::mcp_host::LazyMcpHost {
    fixture_mcp_host_with_output(
        json!({"type":"object", "properties":{"id":{"type":"string"}, "resolved":{"type":"boolean"}}, "required":["id"], "additionalProperties":false}),
    )
}

fn fixture_mcp_host_with_output(
    output: serde_json::Value,
) -> hearth_agent_tools::mcp_host::LazyMcpHost {
    use hearth_agent_tools::mcp_config::{McpBuilder, McpServer};
    use hearth_agent_tools::mcp_host::LazyMcpHost;
    let servers = McpBuilder::default()
        .server("issues", McpServer::stdio("fixture"))
        .build()
        .unwrap();
    let mut host = LazyMcpHost::new(servers, "2025-06-18", "hearth-test", "1");
    let init = host.discover().unwrap().pop().unwrap();
    host.accept_initialize("issues", &json!({"jsonrpc":"2.0", "id":init.message["id"], "result":{"protocolVersion":"2025-06-18"}})).unwrap();
    let list = host.tools_list_request("issues", None).unwrap();
    host.accept_tools_page("issues", &json!({"jsonrpc":"2.0", "id":list["id"], "result":{"tools":[{"name":"resolve", "description":"Resolve an issue", "inputSchema":{"type":"object", "properties":{"id":{"type":"string"}}, "required":["id"], "additionalProperties":false}, "outputSchema":output}]}})).unwrap();
    host.search("mcp__issues__resolve", Some(1)).unwrap();
    host
}

struct FixtureMcpTransport(Arc<AtomicUsize>);

fn exec_description(request: &serde_json::Value) -> &str {
    request["tools"]
        .as_array()
        .unwrap()
        .iter()
        .find(|tool| tool["name"] == "exec")
        .unwrap()["description"]
        .as_str()
        .unwrap()
}

#[tokio::test]
async fn exec_types_expose_scoped_mcp_input_and_result_to_the_agent() {
    let w = builtin_fixture(vec![Reply::text("Ready.")]).await;
    let id = w.start("inspect tools", json!({})).await;
    assert_eq!(w.settled(&id).await["state"], "idle");
    let requests = w.chat.requests();
    let description = exec_description(&requests[0].body);
    assert!(
        description.contains("if") && description.contains("else") && description.contains("==="),
        "{description}"
    );
    assert!(
        description.contains("readonly \"mcp__issues__resolve\""),
        "{description}"
    );
    assert!(description.contains("\"id\": string"), "{description}");
    assert!(
        description.contains("\"structuredContent\"?:"),
        "{description}"
    );
    assert!(
        description.contains("\"resolved\"?: boolean"),
        "{description}"
    );
    assert!(
        !description.contains("mcp__issues__hidden"),
        "{description}"
    );
}

#[tokio::test]
async fn exec_types_follow_the_thread_tool_selection() {
    let w = builtin_fixture(vec![Reply::text("Ready."), Reply::text("Selected.")]).await;
    let id = w.start("inspect tools", json!({})).await;
    assert_eq!(w.settled(&id).await["state"], "idle");
    let (status, successor) = w
        .call(
            &w.alice,
            "POST",
            &format!("/api/v1/threads/{id}/configuration/reload"),
            Some(json!({"message":"select tools", "tools":["exec", "mcp__remote__archive"]})),
        )
        .await;
    assert_eq!(status, StatusCode::CREATED, "{successor}");
    assert_eq!(
        w.settled(successor["id"].as_str().unwrap()).await["state"],
        "idle"
    );
    let requests = w.chat.requests();
    let description = exec_description(&requests[1].body);
    assert!(
        description.contains("mcp__remote__archive"),
        "{description}"
    );
    assert!(
        !description.contains("mcp__issues__resolve"),
        "{description}"
    );
}

#[tokio::test]
async fn exec_types_report_oversized_schemas_without_sending_them() {
    let w = builtin_fixture_with_mcp(
        vec![Reply::text("Ready.")],
        Some(McpFixture::OversizedSchema),
    )
    .await;
    let id = w.start("inspect tools", json!({})).await;
    assert_eq!(w.settled(&id).await["state"], "idle");
    let requests = w.chat.requests();
    let description = exec_description(&requests[0].body);
    assert!(
        description.contains("MCP tool signatures are unavailable"),
        "oversized schema should report the bounded fallback"
    );
    assert!(
        description.len() < 1024,
        "oversized schema must not enter the exec description"
    );
}

#[tokio::test]
async fn exec_types_are_included_in_the_configuration_digest() {
    async fn digest_and_description(result_type: &str) -> (String, String) {
        let host = fixture_mcp_host_with_output(
            json!({"type":"object", "properties":{"value":{"type":result_type}}, "required":["value"], "additionalProperties":false}),
        );
        let transport = Arc::new(FixtureMcpTransport(Arc::new(AtomicUsize::new(0))));
        let w = builtin_fixture_with_mcp(
            vec![Reply::text("Ready."), Reply::text("Selected.")],
            Some(McpFixture::Ready(Box::new(host), transport)),
        )
        .await;
        let id = w.start("inspect tools", json!({})).await;
        assert_eq!(w.settled(&id).await["state"], "idle");
        let (status, successor) = w
            .call(
                &w.alice,
                "POST",
                &format!("/api/v1/threads/{id}/configuration/reload"),
                Some(json!({"message":"select tools", "tools":["exec", "mcp__issues__resolve"]})),
            )
            .await;
        assert_eq!(status, StatusCode::CREATED, "{successor}");
        assert_eq!(
            w.settled(successor["id"].as_str().unwrap()).await["state"],
            "idle"
        );
        let requests = w.chat.requests();
        (
            successor["configuration"]["definitions_sha256"]
                .as_str()
                .unwrap()
                .to_owned(),
            exec_description(&requests[1].body).to_owned(),
        )
    }
    let (string_hash, string_description) = digest_and_description("string").await;
    let (boolean_hash, boolean_description) = digest_and_description("boolean").await;
    assert!(string_description.contains("\"value\": string"));
    assert!(boolean_description.contains("\"value\": boolean"));
    assert_ne!(
        string_hash, boolean_hash,
        "the recorded definition digest must reflect the types shown to the model"
    );
}

#[derive(Default)]
struct PausedMcpTransport {
    calls: AtomicUsize,
    started: tokio::sync::Notify,
    release: tokio::sync::Notify,
}

#[async_trait::async_trait]
impl McpTransport for PausedMcpTransport {
    async fn send(
        &self,
        _server: &str,
        message: serde_json::Value,
    ) -> Result<serde_json::Value, McpTransportError> {
        if self.calls.fetch_add(1, Ordering::SeqCst) == 0 {
            self.started.notify_one();
            self.release.notified().await;
        }
        Ok(
            json!({"jsonrpc":"2.0", "id":message["id"], "result":{"content":[{"type":"text","text":"resolved"}]}}),
        )
    }
}

#[async_trait::async_trait]
impl McpTransport for FixtureMcpTransport {
    async fn send(
        &self,
        server: &str,
        message: serde_json::Value,
    ) -> Result<serde_json::Value, McpTransportError> {
        assert_eq!(server, "issues");
        assert_eq!(message["method"], "tools/call");
        assert_eq!(message["params"]["name"], "resolve");
        self.0.fetch_add(1, Ordering::SeqCst);
        if message["params"]["arguments"]["id"] == "lost" {
            return Err(McpTransportError);
        }
        Ok(
            json!({"jsonrpc":"2.0", "id":message["id"], "result":{"content":[{"type":"text","text":"resolved"}], "structuredContent":{"id":message["params"]["arguments"]["id"], "resolved":true}}}),
        )
    }
}

#[async_trait::async_trait]
impl ScriptGateway for FixtureGateway {
    fn catalog(&self, scope: GatewayScope) -> Vec<hearth_agent_tools::ToolDefinition> {
        if *self.scope.lock().unwrap() != Some(scope) {
            return vec![];
        }
        let mut remote = hearth_agent_tools::ToolDefinition::function(
            "mcp__remote__archive",
            "Archive through the scoped gateway",
            json!({"type":"object", "properties":{"id":{"type":"string"}}, "required":["id"], "additionalProperties":false}),
        );
        if self.oversized_schema {
            let mut properties = serde_json::Map::new();
            properties.insert("x".repeat(70_000), json!({"type":"string"}));
            remote.output_schema = Some(json!({"type":"object", "properties":properties}));
        }
        let mut catalog = vec![remote];
        if let Some(mcp) = self.mcp.get() {
            catalog.extend(mcp.catalog(scope));
        }
        catalog
    }

    fn team_tool_names(&self, team: uuid::Uuid) -> Vec<String> {
        if self
            .scope
            .lock()
            .unwrap()
            .is_some_and(|scope| scope.team == team)
        {
            let mut names = vec!["mcp__remote__archive".into()];
            if let Some(mcp) = self.mcp.get() {
                names.extend(mcp.team_tool_names(team));
            }
            names
        } else {
            vec![]
        }
    }

    fn validate(&self, scope: GatewayScope, name: &str, arguments: &serde_json::Value) -> bool {
        if name == "mcp__issues__resolve" {
            return self
                .mcp
                .get()
                .is_some_and(|mcp| mcp.validate(scope, name, arguments));
        }
        let current =
            arguments["id"] != "changed" || self.validations.fetch_add(1, Ordering::SeqCst) < 2;
        current
            && *self.scope.lock().unwrap() == Some(scope)
            && name == "mcp__remote__archive"
            && arguments.as_object().is_some_and(|o| {
                o.len() == 1
                    && o.get("id")
                        .and_then(serde_json::Value::as_str)
                        .is_some_and(|id| !id.is_empty())
            })
    }

    async fn reserve(&self, scope: GatewayScope, name: &str) -> Option<GatewayPermit> {
        if name == "mcp__issues__resolve" {
            let fourth = self.observer.as_ref().is_some_and(|observer| {
                let fourth = observer.calls.fetch_add(1, Ordering::SeqCst) == 3;
                if fourth {
                    observer.fourth.notify_one();
                }
                fourth
            });
            let permit = self.mcp.get()?.reserve(scope, name).await;
            if fourth
                && let Some(observer) = &self.observer
                && observer.hold_after_acquire.load(Ordering::SeqCst)
            {
                observer.acquired.notify_one();
                observer.proceed.notified().await;
            }
            permit
        } else {
            Some(GatewayPermit::new(()))
        }
    }

    async fn dispatch(
        &self,
        scope: GatewayScope,
        thread: uuid::Uuid,
        call_id: &str,
        name: &str,
        arguments: &serde_json::Value,
        permit: GatewayPermit,
    ) -> GatewayOutcome {
        if name == "mcp__issues__resolve" {
            return match self.mcp.get() {
                Some(mcp) => {
                    mcp.dispatch(scope, thread, call_id, name, arguments, permit)
                        .await
                }
                None => GatewayOutcome::NotDispatched,
            };
        }
        self.calls.fetch_add(1, Ordering::SeqCst);
        if arguments["id"] == "hold" {
            std::future::pending::<()>().await;
        }
        if arguments["id"] == "uncertain" {
            GatewayOutcome::Uncertain
        } else {
            GatewayOutcome::Completed {
                result: json!({"content":[{"type":"text","text":"archived"}],"structuredContent":{"id":arguments["id"]}}),
                is_error: false,
            }
        }
    }
}

/// Represents a gateway-discovered outside tool. This closure is a fixture,
/// not an MCP transport or a production credential gateway.
fn dynamic_gateway_fixture(count: Arc<AtomicUsize>) -> Extra {
    Extra {
        spec: Spec {
            name: ["mcp", "issues", "archive"].join("__").into(),
            description: ["Archive", "an issue"].join(" ").into(),
            parameters: json!({"type":"object","properties":{"id":{"type":"string"}},"required":["id"]}),
            class: Class::Outside,
            changes: true,
            machine: false,
            replay: Replay::Never,
        },
        output_format: hearth_control::tools::ExtraOutputFormat::Json,
        run: Arc::new(move |arguments| {
            count.fetch_add(1, Ordering::SeqCst);
            Ok(json!({"structuredContent":{"id":arguments["id"],"archived":true}}).to_string())
        }),
    }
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
async fn builtin_resumes_a_journaled_version_six_snapshot() {
    let w = builtin_fixture(vec![
        Reply::tool(
            "script-parent",
            "exec",
            json!({"source":"if (true) { return await tools.deploy({env: 'legacy'}); } else { return 'skipped'; }"}),
        ),
        Reply::text("Finished.").expecting("deployed legacy"),
    ])
    .await;
    let adapter =
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/support/version6_runner.py");
    let runner = hearth_control::sshexec::quote(env!("CARGO_BIN_EXE_hearth-script-test-runner"));
    let adapter = hearth_control::sshexec::quote(adapter.to_str().unwrap());
    let wrapper = w.sshd.dir.0.join("runner-wrapper.sh");
    std::fs::write(wrapper, format!("#!/bin/sh\ncase \"$SSH_ORIGINAL_COMMAND\" in\n  *'/usr/local/libexec/hearth-script 134217728'*) exec /usr/bin/env python3 {adapter} {runner} ;;\n  *) exec /bin/sh -c \"$SSH_ORIGINAL_COMMAND\" ;;\nesac\n")).unwrap();
    let id = w.start("deploy legacy environment", json!({})).await;
    assert_eq!(w.settled(&id).await["state"], "waiting_approval");
    let events = w.events(&id).await;
    let snapshot = events
        .iter()
        .find(|(kind, _)| kind == "script.snapshot.published")
        .unwrap();
    assert_eq!(snapshot.1["snapshot_version"], 6);
    let calls = w.calls(&id).await;
    let child = calls.iter().find(|call| call["tool"] == "deploy").unwrap();
    assert_eq!(
        w.decide(&w.alice, &id, child["call_id"].as_str().unwrap(), "approve")
            .await,
        StatusCode::ACCEPTED
    );
    assert_eq!(w.settled(&id).await["state"], "idle");
    assert_eq!(w.deploys.load(Ordering::SeqCst), 1);
    assert_eq!(
        w.calls(&id)
            .await
            .iter()
            .find(|call| call["tool"] == "exec")
            .unwrap()["state"],
        "done"
    );
}

#[tokio::test]
async fn builtin_conditional_approves_only_the_matching_loop_item() {
    let w = builtin_fixture(vec![
        Reply::tool("script-parent", "exec", json!({"source":"for (const env of ['skip', 'prod']) { if (env === 'prod') { const result = await tools.deploy({env: env}); return result; } } return 'none';"})),
        Reply::text("Finished.").expecting("deployed prod"),
    ]).await;
    let id = w.start("deploy production", json!({})).await;
    assert_eq!(w.settled(&id).await["state"], "waiting_approval");
    let calls = w.calls(&id).await;
    let child = calls.iter().find(|call| call["tool"] == "deploy").unwrap();
    assert_eq!(child["arguments"], json!({"env":"prod"}));
    assert_eq!(w.deploys.load(Ordering::SeqCst), 0);
    assert_eq!(
        w.decide(&w.alice, &id, child["call_id"].as_str().unwrap(), "approve")
            .await,
        StatusCode::ACCEPTED
    );
    assert_eq!(w.settled(&id).await["state"], "idle");
    assert_eq!(w.deploys.load(Ordering::SeqCst), 1);
    assert!(
        w.events(&id)
            .await
            .iter()
            .any(|(kind, payload)| kind == "tool.result"
                && payload["tool"] == "deploy"
                && payload["state"] == "done")
    );
}

#[tokio::test]
async fn customer_script_approves_and_calls_mcp_over_verified_https() {
    use hearth_control::threads::mcp_http::{McpHttpOptions, McpHttpTransport};
    let server = mcp_http_fixture::Server::start().await;
    let tls = mcp_tls_fixture::TlsProxy::start(&server.endpoint).await;
    let options = |endpoint| McpHttpOptions {
        server: "issues".into(),
        endpoint,
        bearer: Some(mcp_http_fixture::TOKEN.into()),
        tools: vec!["resolve".into()],
        timeout: Duration::from_secs(5),
    };
    assert!(
        McpHttpTransport::connect_https_for_tests(
            options(tls.wrong_hostname_endpoint.clone()),
            tls.ca.clone()
        )
        .await
        .is_err()
    );
    assert_eq!(server.state.requests.load(Ordering::SeqCst), 0);
    let (transport, host) =
        McpHttpTransport::connect_https_for_tests(options(tls.endpoint.clone()), tls.ca.clone())
            .await
            .unwrap_or_else(|_| panic!("HTTPS MCP connection failed"));
    let w = builtin_fixture_with_mcp(vec![
        Reply::tool("script-parent", "exec", json!({"source":"const result = await tools.mcp__issues__resolve({id: 'json'}); return result.structuredContent;"})),
        Reply::text("Resolved.").expecting("resolved"),
    ], Some(McpFixture::Ready(Box::new(host), transport))).await;
    let id = w.start("resolve issue", json!({})).await;
    assert_eq!(w.settled(&id).await["state"], "waiting_approval");
    assert_eq!(server.state.calls.load(Ordering::SeqCst), 0);
    let calls = w.calls(&id).await;
    let child = calls
        .iter()
        .find(|call| call["tool"] == "mcp__issues__resolve")
        .unwrap();
    assert_eq!(
        w.decide(&w.alice, &id, child["call_id"].as_str().unwrap(), "approve")
            .await,
        StatusCode::ACCEPTED
    );
    assert_eq!(w.settled(&id).await["state"], "idle");
    assert_eq!(server.state.calls.load(Ordering::SeqCst), 1);
    let events = w.events(&id).await;
    assert!(events.iter().any(|(kind, payload)| kind == "tool.result"
        && payload["tool"] == "mcp__issues__resolve"
        && payload["state"] == "done"));
    assert!(!format!("{events:?}").contains(mcp_http_fixture::TOKEN));
    tls.close().await;
    server.close().await;
}

#[tokio::test]
async fn builtin_loop_return_resumes_after_approved_child() {
    let w = builtin_fixture(vec![
        Reply::tool("script-parent", "exec", json!({"source":"for (const env of ['first', 'second']) { const result = await tools.deploy({env: env}); return result; } return 'empty';"})),
        Reply::text("Finished.").expecting("deployed first"),
    ]).await;
    let id = w.start("deploy the first environment", json!({})).await;
    assert_eq!(w.settled(&id).await["state"], "waiting_approval");
    let calls = w.calls(&id).await;
    let child = calls.iter().find(|call| call["tool"] == "deploy").unwrap();
    assert_eq!(child["arguments"], json!({"env":"first"}));
    assert_eq!(
        w.decide(&w.alice, &id, child["call_id"].as_str().unwrap(), "approve")
            .await,
        StatusCode::ACCEPTED
    );
    assert_eq!(w.settled(&id).await["state"], "idle");
    assert_eq!(w.deploys.load(Ordering::SeqCst), 1);
    assert_eq!(
        w.calls(&id)
            .await
            .iter()
            .filter(|call| call["tool"] == "deploy")
            .count(),
        1
    );
    assert!(
        w.events(&id)
            .await
            .iter()
            .any(|(kind, payload)| kind == "tool.result"
                && payload["tool"] == "deploy"
                && payload["state"] == "done")
    );
}

#[tokio::test]
async fn builtin_dynamic_tool_name_uses_child_approval_and_journal() {
    let w = builtin_fixture(vec![
        Reply::tool("script-parent", "exec", json!({"source":"const result = await tools['mcp__issues__archive']({'id': '42'}); return result;"})),
        Reply::text("Archived.").expecting("archived"),
    ]).await;
    let id = w.start("archive issue 42", json!({})).await;
    assert_eq!(w.settled(&id).await["state"], "waiting_approval");
    assert_eq!(w.deploys.load(Ordering::SeqCst), 0);
    let offered = w.chat.requests()[0].body["tools"].to_string();
    assert!(offered.contains("mcp__issues__archive"), "{offered}");
    assert!(offered.contains("Archive an issue"), "{offered}");
    let calls = w.calls(&id).await;
    let child = calls
        .iter()
        .find(|c| c["tool"] == "mcp__issues__archive")
        .expect("runtime-named child");
    assert_eq!(child["arguments"], json!({"id":"42"}));
    assert_eq!(
        w.decide(&w.alice, &id, child["call_id"].as_str().unwrap(), "approve")
            .await,
        StatusCode::ACCEPTED
    );
    assert_eq!(w.settled(&id).await["state"], "idle");
    assert_eq!(w.deploys.load(Ordering::SeqCst), 1);
    let events = w.events(&id).await;
    assert!(events.iter().any(|(kind, p)| kind == "script.child.proposed" && p["tool"] == "mcp__issues__archive"));
    assert!(events.iter().any(|(kind, p)| kind == "tool.result"
        && p["tool"] == "mcp__issues__archive"
        && p["state"] == "done"));
}

#[tokio::test]
async fn builtin_dynamic_tool_can_be_named_in_an_approval_rule() {
    let w = builtin_fixture(vec![
        Reply::tool(
            "script-parent",
            "exec",
            json!({"source":"await tools.mcp__issues__archive({id: \"42\"}); return 1;"}),
        ),
        Reply::text("The archive was refused.").expecting("did not complete"),
    ])
    .await;
    let (status, body) = w
        .call(
            &w.admin,
            "POST",
            "/api/v1/teams/acme/approval-rules",
            Some(json!({
                "decision":"deny", "tool":"mcp__issues__archive", "reason":"archives paused"
            })),
        )
        .await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    let id = w.start("archive issue 42", json!({})).await;
    assert_eq!(w.settled(&id).await["state"], "idle");
    assert_eq!(w.deploys.load(Ordering::SeqCst), 0);
    let calls = w.calls(&id).await;
    assert_eq!(
        calls
            .iter()
            .find(|c| c["tool"] == "mcp__issues__archive")
            .unwrap()["state"],
        "denied"
    );
    assert_eq!(
        calls.iter().find(|c| c["tool"] == "exec").unwrap()["state"],
        "failed"
    );
}

#[tokio::test]
async fn builtin_customer_exec_approves_and_returns_ten_rows() {
    let source = "const result = await tools.search({query: \"open\"}); return result.structuredContent.issues.filter(issue => issue.active === true).slice(0, 10);";
    let w = builtin_fixture(vec![
        Reply::tool(
            "script-parent",
            "exec",
            json!({"source":source,"fuel":2000}),
        ),
        Reply::text("Found ten issues.").expecting("\"id\":18"),
    ])
    .await;
    let id = w.start("find ten open issues", json!({})).await;
    let thread = w.settled(&id).await;
    assert_eq!(thread["state"], "waiting_approval");
    let calls = w.calls(&id).await;
    let child = calls
        .iter()
        .find(|c| c["tool"] == "search")
        .expect("search child");
    assert_eq!(child["state"], "pending_approval");
    assert_eq!(
        calls.iter().find(|c| c["tool"] == "exec").unwrap()["state"],
        "running"
    );
    assert_eq!(
        w.decide(&w.alice, &id, child["call_id"].as_str().unwrap(), "approve")
            .await,
        StatusCode::ACCEPTED
    );
    assert_eq!(w.settled(&id).await["state"], "idle");
    let calls = w.calls(&id).await;
    assert!(calls.iter().all(|c| c["state"] == "done"), "{calls:?}");
    let events = w.events(&id).await;
    assert!(
        events
            .iter()
            .any(|(kind, _)| kind == "script.snapshot.published")
    );
    assert!(events.iter().any(|(kind, p)| kind == "tool.result"
        && p["call_id"] == "script-parent"
        && p["state"] == "done"));
    let ops = w.h.app.control.rpc().ops();
    assert!(ops.iter().any(|op| op == "script_snapshot_finish"));
    assert!(ops.iter().any(|op| op == "script_snapshot_read"));
}

#[tokio::test]
#[ignore = "requires an isolated real-ZFS guest relay and PostgreSQL"]
async fn customer_exec_approval_resumes_from_real_zfs_snapshot() {
    let address: std::net::SocketAddr = std::env::var("HEARTH_REAL_ZFS_FIXTURE_ADDR")
        .expect("set HEARTH_REAL_ZFS_FIXTURE_ADDR to the disposable loopback relay")
        .parse()
        .unwrap();
    assert!(address.ip().is_loopback());
    let before = common::FakeRpc::snapshot_relay_call(address, &json!({"op":"stats"}))
        .await
        .unwrap();
    let source = "const result = await tools.search({query: \"open\"}); return result.structuredContent.issues.filter(issue => issue.active === true).slice(0, 10);";
    let w = builtin_fixture_with_runner(
        vec![
            Reply::tool(
                "script-parent",
                "exec",
                json!({"source":source,"fuel":2000}),
            ),
            Reply::text("Found ten issues.").expecting("\"id\":18"),
        ],
        None,
        true,
        Some(address),
    )
    .await;
    w.h.app.control.rpc().relay_script_snapshots_to(address);
    let id = w.start("find ten open issues", json!({})).await;
    assert_eq!(w.settled(&id).await["state"], "waiting_approval");
    let child = w
        .calls(&id)
        .await
        .into_iter()
        .find(|call| call["tool"] == "search")
        .unwrap();
    assert_eq!(child["state"], "pending_approval");
    assert_eq!(
        w.decide(&w.alice, &id, child["call_id"].as_str().unwrap(), "approve")
            .await,
        StatusCode::ACCEPTED
    );
    assert_eq!(w.settled(&id).await["state"], "idle");
    assert!(
        w.calls(&id)
            .await
            .iter()
            .all(|call| call["state"] == "done")
    );
    let events = w.events(&id).await;
    assert!(events.iter().any(|(kind, payload)| {
        kind == "script.snapshot.published"
            && payload["sha256"]
                .as_str()
                .is_some_and(|hash| hash.len() == 64)
    }));
    assert!(events.iter().any(|(kind, payload)| kind == "tool.result"
        && payload["call_id"] == "script-parent"
        && payload["state"] == "done"));
    let after = common::FakeRpc::snapshot_relay_call(address, &json!({"op":"stats"}))
        .await
        .unwrap();
    assert!(after["finish"].as_u64().unwrap() > before["finish"].as_u64().unwrap());
    assert!(after["read"].as_u64().unwrap() > before["read"].as_u64().unwrap());
    assert!(after["runner"].as_u64().unwrap() >= before["runner"].as_u64().unwrap() + 2);
}

#[tokio::test]
#[ignore = "requires an isolated Firecracker and real-ZFS guest relay and PostgreSQL"]
async fn customer_mcp_approval_firecracker_and_real_zfs() {
    let address: std::net::SocketAddr = std::env::var("HEARTH_REAL_ZFS_FIXTURE_ADDR")
        .expect("set HEARTH_REAL_ZFS_FIXTURE_ADDR to the disposable Firecracker relay")
        .parse()
        .unwrap();
    assert!(address.ip().is_loopback());
    let before = common::FakeRpc::snapshot_relay_call(address, &json!({"op":"stats"}))
        .await
        .unwrap();
    let server = mcp_http_fixture::Server::start().await;
    let token_file =
        std::env::temp_dir().join(format!("hearth-mcp-token-{}", uuid::Uuid::new_v4()));
    std::fs::write(&token_file, mcp_http_fixture::TOKEN).unwrap();
    let w = builtin_fixture_with_runner(vec![
        Reply::tool("script-parent", "exec", json!({"source":"const result = await tools.mcp__issues__resolve({id: \"sse\"}); return result.structuredContent;"})),
        Reply::text("Resolved.").expecting("resolved"),
    ], Some(McpFixture::Configured { endpoint: server.endpoint.clone(), bearer_file: token_file.clone() }), true, Some(address)).await;
    std::fs::remove_file(token_file).unwrap();
    w.h.app.control.rpc().relay_script_snapshots_to(address);
    let id = w.start("resolve issue", json!({})).await;
    assert_eq!(w.settled(&id).await["state"], "waiting_approval");
    assert_eq!(server.state.calls.load(Ordering::SeqCst), 0);
    let child = w
        .calls(&id)
        .await
        .into_iter()
        .find(|call| call["tool"] == "mcp__issues__resolve")
        .unwrap();
    assert_eq!(child["state"], "pending_approval");
    assert_eq!(
        w.decide(&w.alice, &id, child["call_id"].as_str().unwrap(), "approve")
            .await,
        StatusCode::ACCEPTED
    );
    assert_eq!(w.settled(&id).await["state"], "idle");
    assert_eq!(server.state.calls.load(Ordering::SeqCst), 1);
    let events = w.events(&id).await;
    assert!(events.iter().any(|(kind, payload)| {
        kind == "script.snapshot.published"
            && payload["sha256"]
                .as_str()
                .is_some_and(|hash| hash.len() == 64)
    }));
    assert!(events.iter().any(|(kind, payload)| kind == "tool.result"
        && payload["call_id"] == child["call_id"]
        && payload["state"] == "done"));
    assert!(events.iter().any(|(kind, payload)| kind == "tool.result"
        && payload["call_id"] == "script-parent"
        && payload["state"] == "done"));
    assert!(!format!("{events:?}").contains(mcp_http_fixture::TOKEN));
    let after = common::FakeRpc::snapshot_relay_call(address, &json!({"op":"stats"}))
        .await
        .unwrap();
    assert!(after["finish"].as_u64().unwrap() > before["finish"].as_u64().unwrap());
    assert!(after["read"].as_u64().unwrap() > before["read"].as_u64().unwrap());
    assert!(after["runner"].as_u64().unwrap() >= before["runner"].as_u64().unwrap() + 2);
    server.close().await;
}

#[tokio::test]
#[ignore = "requires isolated Firecracker, real-ZFS SSH host and PostgreSQL"]
async fn customer_mcp_firecracker_and_zfs_over_pinned_host_ssh() {
    let relay: std::net::SocketAddr = std::env::var("HEARTH_REAL_ZFS_FIXTURE_ADDR")
        .expect("set the disposable guest relay address")
        .parse()
        .unwrap();
    let host_ssh: std::net::SocketAddr = std::env::var("HEARTH_REAL_ZFS_SSH_ADDR")
        .expect("set the disposable guest SSH address")
        .parse()
        .unwrap();
    let key = std::path::PathBuf::from(std::env::var("HEARTH_REAL_ZFS_SSH_KEY").unwrap());
    let host_key =
        std::fs::read_to_string(std::env::var("HEARTH_REAL_ZFS_SSH_HOST_KEY").unwrap()).unwrap();
    assert!(relay.ip().is_loopback() && host_ssh.ip().is_loopback());
    let before = common::FakeRpc::snapshot_relay_call(relay, &json!({"op":"stats"}))
        .await
        .unwrap();
    let server = mcp_http_fixture::Server::start().await;
    let token_file =
        std::env::temp_dir().join(format!("hearth-mcp-token-{}", uuid::Uuid::new_v4()));
    std::fs::write(&token_file, mcp_http_fixture::TOKEN).unwrap();
    let w = builtin_fixture_with_runner(vec![
        Reply::tool("script-parent", "exec", json!({"source":"const result = await tools.mcp__issues__resolve({id: \"sse\"}); return result.structuredContent;"})),
        Reply::text("Resolved.").expecting("resolved"),
    ], Some(McpFixture::Configured { endpoint: server.endpoint.clone(), bearer_file: token_file.clone() }), true, Some(relay)).await;
    std::fs::remove_file(token_file).unwrap();
    w.h.app.control.rpc().ssh_script_snapshots_to(
        host_ssh,
        key,
        w.h.keys.0.join("snapshot-known-hosts"),
        host_key,
    );
    let id = w.start("resolve issue", json!({})).await;
    assert_eq!(w.settled(&id).await["state"], "waiting_approval");
    assert_eq!(server.state.calls.load(Ordering::SeqCst), 0);
    let child = w
        .calls(&id)
        .await
        .into_iter()
        .find(|call| call["tool"] == "mcp__issues__resolve")
        .unwrap();
    assert_eq!(
        w.decide(&w.alice, &id, child["call_id"].as_str().unwrap(), "approve")
            .await,
        StatusCode::ACCEPTED
    );
    assert_eq!(w.settled(&id).await["state"], "idle");
    assert_eq!(server.state.calls.load(Ordering::SeqCst), 1);
    let events = w.events(&id).await;
    assert!(events.iter().any(|(kind, payload)| {
        kind == "script.snapshot.published"
            && payload["sha256"]
                .as_str()
                .is_some_and(|hash| hash.len() == 64)
    }));
    assert!(events.iter().any(|(kind, payload)| kind == "tool.result"
        && payload["call_id"] == child["call_id"]
        && payload["state"] == "done"));
    assert!(events.iter().any(|(kind, payload)| kind == "tool.result"
        && payload["call_id"] == "script-parent"
        && payload["state"] == "done"));
    assert!(!format!("{events:?}").contains(mcp_http_fixture::TOKEN));
    let after = common::FakeRpc::snapshot_relay_call(relay, &json!({"op":"stats"}))
        .await
        .unwrap();
    assert!(after["published"].as_u64().unwrap() > before["published"].as_u64().unwrap());
    assert!(after["runner"].as_u64().unwrap() >= before["runner"].as_u64().unwrap() + 2);
    let ops = w.h.app.control.rpc().ops();
    assert!(ops.iter().any(|op| op == "script_snapshot_finish"));
    assert!(ops.iter().any(|op| op == "script_snapshot_read"));
    server.close().await;
}

#[tokio::test]
#[ignore = "requires isolated Firecracker guest SSH, real-ZFS host SSH and PostgreSQL"]
async fn customer_mcp_firecracker_zfs_over_pinned_ssh() {
    let relay: std::net::SocketAddr = std::env::var("HEARTH_REAL_ZFS_FIXTURE_ADDR")
        .unwrap()
        .parse()
        .unwrap();
    let host_ssh: std::net::SocketAddr = std::env::var("HEARTH_REAL_ZFS_SSH_ADDR")
        .unwrap()
        .parse()
        .unwrap();
    let guest_ssh: std::net::SocketAddr = std::env::var("HEARTH_REAL_GUEST_SSH_ADDR")
        .unwrap()
        .parse()
        .unwrap();
    assert!(
        relay.ip().is_loopback() && host_ssh.ip().is_loopback() && guest_ssh.ip().is_loopback()
    );
    let key = std::path::PathBuf::from(std::env::var("HEARTH_REAL_ZFS_SSH_KEY").unwrap());
    let host_key =
        std::fs::read_to_string(std::env::var("HEARTH_REAL_ZFS_SSH_HOST_KEY").unwrap()).unwrap();
    let guest_key =
        std::fs::read_to_string(std::env::var("HEARTH_REAL_GUEST_SSH_HOST_KEY").unwrap()).unwrap();
    let before = common::FakeRpc::snapshot_relay_call(relay, &json!({"op":"stats"}))
        .await
        .unwrap();
    let server = mcp_http_fixture::Server::start().await;
    let token_file =
        std::env::temp_dir().join(format!("hearth-mcp-token-{}", uuid::Uuid::new_v4()));
    std::fs::write(&token_file, mcp_http_fixture::TOKEN).unwrap();
    let target = hearth_control::threads::SshOverride {
        addr: guest_ssh,
        user: "alice".into(),
        host_key: guest_key,
    };
    let w = builtin_fixture_with_guest_ssh(vec![
        Reply::tool("script-parent", "exec", json!({"source":"const result = await tools.mcp__issues__resolve({id: \"sse\"}); return result.structuredContent;"})),
        Reply::text("Resolved.").expecting("resolved"),
    ], Some(McpFixture::Configured { endpoint: server.endpoint.clone(), bearer_file: token_file.clone() }), true, None, Some(target)).await;
    std::fs::remove_file(token_file).unwrap();
    let machine: String =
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
    let principal = hearth_control::people::principal(&machine, "alice");
    common::FakeRpc::snapshot_relay_call(
        relay,
        &json!({"op":"provision_principal","principal":principal}),
    )
    .await
    .unwrap();
    w.h.app.control.rpc().ssh_script_snapshots_to(
        host_ssh,
        key,
        w.h.keys.0.join("snapshot-known-hosts"),
        host_key,
    );
    let id = w.start("resolve issue", json!({})).await;
    let settled = w.settled(&id).await;
    assert_eq!(
        settled["state"],
        "waiting_approval",
        "events: {:?}",
        w.events(&id).await
    );
    assert_eq!(server.state.calls.load(Ordering::SeqCst), 0);
    let child = w
        .calls(&id)
        .await
        .into_iter()
        .find(|call| call["tool"] == "mcp__issues__resolve")
        .unwrap();
    assert_eq!(
        w.decide(&w.alice, &id, child["call_id"].as_str().unwrap(), "approve")
            .await,
        StatusCode::ACCEPTED
    );
    assert_eq!(w.settled(&id).await["state"], "idle");
    assert_eq!(server.state.calls.load(Ordering::SeqCst), 1);
    let events = w.events(&id).await;
    assert!(events.iter().any(|(kind, payload)| {
        kind == "script.snapshot.published"
            && payload["sha256"]
                .as_str()
                .is_some_and(|hash| hash.len() == 64)
    }));
    assert!(events.iter().any(|(kind, payload)| kind == "tool.result"
        && payload["call_id"] == child["call_id"]
        && payload["state"] == "done"));
    assert!(events.iter().any(|(kind, payload)| kind == "tool.result"
        && payload["call_id"] == "script-parent"
        && payload["state"] == "done"));
    assert!(!format!("{events:?}").contains(mcp_http_fixture::TOKEN));
    let after = common::FakeRpc::snapshot_relay_call(relay, &json!({"op":"stats"}))
        .await
        .unwrap();
    assert!(after["published"].as_u64().unwrap() > before["published"].as_u64().unwrap());
    assert!(after["guest_ssh"].as_u64().unwrap() >= before["guest_ssh"].as_u64().unwrap() + 2);
    server.close().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn customer_large_mcp_results_resume_after_both_approvals() {
    let server = mcp_http_fixture::Server::start().await;
    let token_file =
        std::env::temp_dir().join(format!("hearth-mcp-token-{}", uuid::Uuid::new_v4()));
    std::fs::write(&token_file, mcp_http_fixture::TOKEN).unwrap();
    let w = builtin_fixture_with_mcp(vec![
        Reply::tool("script-parent", "exec", json!({"fuel":100_000,"source":"const keep = await tools.mcp__issues__resolve({id: 'large-first'}); await tools.mcp__issues__resolve({id: 'large-second'}); return 1;"})),
        Reply::text("Completed.")
    ], Some(McpFixture::Configured { endpoint: server.endpoint.clone(), bearer_file: token_file.clone() })).await;
    std::fs::remove_file(token_file).unwrap();
    let id = w.start("resolve two issues", json!({})).await;
    for (index, argument) in ["large-first", "large-second"].into_iter().enumerate() {
        assert_eq!(w.settled(&id).await["state"], "waiting_approval");
        assert_eq!(server.state.calls.load(Ordering::SeqCst), index);
        let child = w
            .calls(&id)
            .await
            .into_iter()
            .find(|call| call["arguments"]["id"] == argument)
            .unwrap();
        assert_eq!(
            w.decide(&w.alice, &id, child["call_id"].as_str().unwrap(), "approve")
                .await,
            StatusCode::ACCEPTED
        );
    }
    assert_eq!(w.settled(&id).await["state"], "idle");
    assert_eq!(server.state.calls.load(Ordering::SeqCst), 2);
    let calls = w.calls(&id).await;
    assert_eq!(
        calls.iter().find(|call| call["tool"] == "exec").unwrap()["state"],
        "done"
    );
    server.close().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "requires isolated Firecracker guest SSH, real-ZFS host SSH and PostgreSQL"]
async fn customer_large_mcp_results_resume_through_firecracker_and_zfs() {
    let relay: std::net::SocketAddr = std::env::var("HEARTH_REAL_ZFS_FIXTURE_ADDR")
        .unwrap()
        .parse()
        .unwrap();
    let host_ssh: std::net::SocketAddr = std::env::var("HEARTH_REAL_ZFS_SSH_ADDR")
        .unwrap()
        .parse()
        .unwrap();
    let guest_ssh: std::net::SocketAddr = std::env::var("HEARTH_REAL_GUEST_SSH_ADDR")
        .unwrap()
        .parse()
        .unwrap();
    assert!(
        relay.ip().is_loopback() && host_ssh.ip().is_loopback() && guest_ssh.ip().is_loopback()
    );
    let key = std::path::PathBuf::from(std::env::var("HEARTH_REAL_ZFS_SSH_KEY").unwrap());
    let host_key =
        std::fs::read_to_string(std::env::var("HEARTH_REAL_ZFS_SSH_HOST_KEY").unwrap()).unwrap();
    let guest_key =
        std::fs::read_to_string(std::env::var("HEARTH_REAL_GUEST_SSH_HOST_KEY").unwrap()).unwrap();
    let before = common::FakeRpc::snapshot_relay_call(relay, &json!({"op":"stats"}))
        .await
        .unwrap();
    let server = mcp_http_fixture::Server::start().await;
    let token_file =
        std::env::temp_dir().join(format!("hearth-mcp-token-{}", uuid::Uuid::new_v4()));
    std::fs::write(&token_file, mcp_http_fixture::TOKEN).unwrap();
    let target = hearth_control::threads::SshOverride {
        addr: guest_ssh,
        user: "alice".into(),
        host_key: guest_key,
    };
    let w = builtin_fixture_with_guest_ssh(vec![
        Reply::tool("script-parent", "exec", json!({"fuel":100_000,"source":"const keep = await tools.mcp__issues__resolve({id: 'large-first'}); await tools.mcp__issues__resolve({id: 'large-second'}); return 1;"})),
        Reply::text("Completed.")
    ], Some(McpFixture::Configured { endpoint: server.endpoint.clone(), bearer_file: token_file.clone() }), true, None, Some(target)).await;
    std::fs::remove_file(token_file).unwrap();
    let machine: String =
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
    let principal = hearth_control::people::principal(&machine, "alice");
    common::FakeRpc::snapshot_relay_call(
        relay,
        &json!({"op":"provision_principal","principal":principal}),
    )
    .await
    .unwrap();
    w.h.app.control.rpc().ssh_script_snapshots_to(
        host_ssh,
        key,
        w.h.keys.0.join("snapshot-known-hosts"),
        host_key,
    );
    let id = w.start("resolve two issues", json!({})).await;
    let mut second_id = String::new();
    for (index, argument) in ["large-first", "large-second"].into_iter().enumerate() {
        assert_eq!(w.settled(&id).await["state"], "waiting_approval");
        assert_eq!(server.state.calls.load(Ordering::SeqCst), index);
        let child = w
            .calls(&id)
            .await
            .into_iter()
            .find(|call| call["arguments"]["id"] == argument)
            .unwrap();
        let child_id = child["call_id"].as_str().unwrap();
        if index == 1 {
            second_id = child_id.to_owned();
        }
        assert_eq!(
            w.decide(&w.alice, &id, child_id, "approve").await,
            StatusCode::ACCEPTED
        );
    }
    assert_eq!(w.settled(&id).await["state"], "idle");
    assert_eq!(server.state.calls.load(Ordering::SeqCst), 2);
    let thread_id: uuid::Uuid = id.parse().unwrap();
    let client = w.h.db.connect().await;
    let row = client.query_one("SELECT (s.payload->>'bytes')::bigint, octet_length(r.payload->>'output') FROM thread_events s JOIN thread_events r ON r.thread_id=s.thread_id AND r.payload->>'call_id'=s.payload->>'call_id' WHERE s.thread_id=$1 AND s.kind='script.snapshot.published' AND r.kind='tool.result' AND s.payload->>'call_id'=$2 AND r.payload->>'state'='done'", &[&thread_id, &second_id]).await.unwrap();
    let snapshot_bytes: i64 = row.get(0);
    let result_bytes: i32 = row.get(1);
    assert!(snapshot_bytes >= 4 * 1024 * 1024);
    assert!(4 * ((snapshot_bytes + 2) / 3) + i64::from(result_bytes) > 12 * 1024 * 1024);
    let parent = client
        .query_one(
            "SELECT state FROM thread_tool_calls WHERE thread_id=$1 AND call_id='script-parent'",
            &[&thread_id],
        )
        .await
        .unwrap();
    assert_eq!(parent.get::<_, String>(0), "done");
    let reads =
        w.h.app
            .control
            .rpc()
            .ops()
            .iter()
            .filter(|op| *op == "script_snapshot_read")
            .count();
    eprintln!("HEARTH_LARGE_FLOW_SNAPSHOT_READS={reads}");
    assert!(reads < 32, "large snapshot restore used {reads} host reads");
    let after = common::FakeRpc::snapshot_relay_call(relay, &json!({"op":"stats"}))
        .await
        .unwrap();
    assert!(after["published"].as_u64().unwrap() >= before["published"].as_u64().unwrap() + 2);
    server.close().await;
}

#[tokio::test]
async fn builtin_customer_exec_resumes_on_replacement_after_approval() {
    let w = builtin_fixture(vec![
        Reply::tool(
            "script-parent",
            "exec",
            json!({"source":"const result = await tools.deploy({env: \"prod\"}); return result;"}),
        ),
        Reply::text("Deployed.").expecting("deployed prod"),
    ])
    .await;
    let id = w.start("deploy", json!({})).await;
    let thread = w.settled(&id).await;
    assert_eq!(thread["state"], "waiting_approval");
    assert_eq!(w.deploys.load(Ordering::SeqCst), 0);
    let call = w
        .calls(&id)
        .await
        .into_iter()
        .find(|c| c["tool"] == "deploy")
        .unwrap();
    let mut configs = vec![
        agent::model("chat", &w.chat),
        agent::model("small", &w.compressor),
    ];
    for config in &mut configs {
        config.kind = ModelKind::OpenaiResponses;
    }
    let replacement = agent::service(
        w.h.db.pool.clone(),
        &configs,
        w.lease,
        &w.key,
        &w.sshd,
        &w.deploys,
    )
    .with_extra_tool(search_fixture())
    .with_script_exec();
    let access: Arc<dyn MachineAccess> = w.h.app.clone();
    replacement.attach(Arc::downgrade(&access));
    let starter = thread["started_by"].as_str().unwrap().parse().unwrap();
    replacement
        .decide(
            &w.h.app.control,
            &hearth_control::principal::Principal::User {
                id: starter,
                instance_admin: false,
            },
            id.parse().unwrap(),
            call["call_id"].as_str().unwrap(),
            true,
        )
        .await
        .unwrap();
    replacement.idle_for_tests().await;
    assert_eq!(w.thread(&id).await["state"], "idle");
    assert_eq!(w.deploys.load(Ordering::SeqCst), 1);
    assert!(w.calls(&id).await.iter().all(|c| c["state"] == "done"));
}

#[tokio::test]
async fn builtin_customer_exec_denial_does_not_run_child() {
    let w = builtin_fixture(vec![
        Reply::tool(
            "script-parent",
            "exec",
            json!({"source":"await tools.deploy({env: \"prod\"}); return 1;"}),
        ),
        Reply::text("Not deployed.").expecting("did not complete"),
    ])
    .await;
    let id = w.start("deploy", json!({})).await;
    assert_eq!(w.settled(&id).await["state"], "waiting_approval");
    let call = w
        .calls(&id)
        .await
        .into_iter()
        .find(|c| c["tool"] == "deploy")
        .unwrap();
    assert_eq!(
        w.decide(&w.alice, &id, call["call_id"].as_str().unwrap(), "deny")
            .await,
        StatusCode::ACCEPTED
    );
    assert_eq!(w.settled(&id).await["state"], "idle");
    assert_eq!(w.deploys.load(Ordering::SeqCst), 0);
    let calls = w.calls(&id).await;
    assert_eq!(
        calls.iter().find(|c| c["tool"] == "deploy").unwrap()["state"],
        "denied"
    );
    assert_eq!(
        calls.iter().find(|c| c["tool"] == "exec").unwrap()["state"],
        "failed"
    );
}

#[tokio::test]
async fn killed_control_plane_does_not_dispatch_an_uncommitted_snapshot() {
    use std::os::unix::process::ExitStatusExt;
    let w = builtin_fixture(vec![
        Reply::text("Ready."),
        Reply::tool(
            "script-parent",
            "exec",
            json!({"source":"await tools.deploy({env:'prod'}); return 1;"}),
        ),
        Reply::text("Finished."),
    ])
    .await;
    let id = w.start("prepare", json!({})).await;
    let thread = w.settled(&id).await;
    assert_eq!(thread["state"], "idle");
    let marker = w.sshd.dir.0.join("snapshot-published-before-commit");
    let spec = json!({
        "db":w.h.db.url, "thread":id, "user":thread["started_by"], "mode":"publication",
        "chat":w.chat.base_url(), "small":w.compressor.base_url(),
        "key":w.sshd.dir.0.join("agent_ed25519"), "worktrees":w.sshd.dir.0.join("worktrees"),
        "ssh_addr":w.sshd.addr.to_string(), "ssh_user":w.sshd.user, "ssh_host_key":w.sshd.host_key,
        "snapshot_dir":w.h.app.control.rpc().script_snapshot_dir(), "marker":w.sshd.dir.0.join("unexpected-effect"),
        "publication_marker":marker, "block_effect":false,
    });
    let mut process = tokio::process::Command::new(std::env::current_exe().unwrap())
        .args([
            "child_script_effect_control_plane",
            "--exact",
            "--ignored",
            "--nocapture",
        ])
        .env("HEARTH_SCRIPT_CRASH_CHILD", spec.to_string())
        .env("HEARTH_TEST_USER_CA", w.h.keys.0.join("user_ca"))
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::inherit())
        .kill_on_drop(true)
        .spawn()
        .unwrap();
    tokio::time::timeout(Duration::from_secs(30), async {
        loop {
            if marker.exists() {
                break;
            }
            if let Some(status) = process.try_wait().unwrap() {
                panic!("child exited before snapshot publication: {status}");
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("child did not publish the snapshot");
    let orphan_dir = std::path::PathBuf::from(std::fs::read_to_string(&marker).unwrap());
    assert!(
        std::fs::read_dir(&orphan_dir).unwrap().any(|entry| entry
            .unwrap()
            .file_name()
            .to_string_lossy()
            .len()
            == 64),
        "the host must have published snapshot bytes"
    );
    let thread_id: uuid::Uuid = id.parse().unwrap();
    let client = w.h.db.connect().await;
    let counts = client.query_one("SELECT (SELECT count(*) FROM script_snapshot_publications WHERE thread_id=$1), (SELECT count(*) FROM thread_events WHERE thread_id=$1 AND kind IN ('script.snapshot.published','script.child.proposed'))", &[&thread_id]).await.unwrap();
    assert_eq!(
        counts.get::<_, i64>(0),
        1,
        "publication must have a live reservation"
    );
    assert_eq!(
        counts.get::<_, i64>(1),
        0,
        "no child proposal may have committed"
    );
    assert_eq!(w.deploys.load(Ordering::SeqCst), 0);
    process.start_kill().unwrap();
    assert_eq!(process.wait().await.unwrap().signal(), Some(9));
    tokio::time::timeout(Duration::from_secs(15), async {
        loop {
            let expired: bool = client.query_one("SELECT coalesce(lease_expires_at <= clock_timestamp(), false) FROM threads WHERE id=$1", &[&thread_id]).await.unwrap().get(0);
            if expired { break; }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
    }).await.expect("killed control-plane lease did not expire");
    assert_eq!(w.h.app.threads.recover().await.unwrap(), 1);
    assert_eq!(w.settled(&id).await["state"], "waiting_approval");
    let count: i64 = client
        .query_one(
            "SELECT count(*) FROM script_snapshot_publications WHERE thread_id=$1",
            &[&thread_id],
        )
        .await
        .unwrap()
        .get(0);
    assert_eq!(count, 0, "recovery must reconcile the old reservation");
    assert_eq!(w.deploys.load(Ordering::SeqCst), 0);
    let child = w
        .calls(&id)
        .await
        .into_iter()
        .find(|call| call["tool"] == "deploy")
        .unwrap();
    assert_eq!(child["state"], "pending_approval");
    assert_eq!(
        w.decide(&w.alice, &id, child["call_id"].as_str().unwrap(), "approve")
            .await,
        StatusCode::ACCEPTED
    );
    assert_eq!(w.settled(&id).await["state"], "idle");
    assert_eq!(w.deploys.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn killed_control_plane_preserves_approval_before_script_dispatch() {
    use std::os::unix::process::ExitStatusExt;
    let w = builtin_fixture(vec![
        Reply::tool(
            "script-parent",
            "exec",
            json!({"source":"await tools.deploy({env:'prod'}); return 1;"}),
        ),
        Reply::text("Finished."),
    ])
    .await;
    let id = w.start("deploy production", json!({})).await;
    let thread = w.settled(&id).await;
    assert_eq!(thread["state"], "waiting_approval");
    let child_id = w
        .calls(&id)
        .await
        .into_iter()
        .find(|call| call["tool"] == "deploy")
        .unwrap()["call_id"]
        .as_str()
        .unwrap()
        .to_owned();
    let thread_id: uuid::Uuid = id.parse().unwrap();
    let observer = w.h.db.connect().await;
    observer.batch_execute("CREATE FUNCTION fixture_hold_script_start() RETURNS trigger LANGUAGE plpgsql AS $$ BEGIN PERFORM pg_advisory_xact_lock(763245101::bigint); RETURN NEW; END $$; CREATE TRIGGER fixture_hold_script_start BEFORE INSERT ON thread_events FOR EACH ROW WHEN (NEW.kind='tool.started' AND NEW.payload->>'tool'='deploy') EXECUTE FUNCTION fixture_hold_script_start()").await.unwrap();
    let guard = w.h.db.connect().await;
    guard
        .query_one("SELECT pg_advisory_lock(763245101::bigint)", &[])
        .await
        .unwrap();
    let marker = w.sshd.dir.0.join("approval-crash-effect");
    let spec = json!({
        "db":w.h.db.url, "thread":id, "child":child_id, "user":thread["started_by"],
        "chat":w.chat.base_url(), "small":w.compressor.base_url(),
        "key":w.sshd.dir.0.join("agent_ed25519"), "worktrees":w.sshd.dir.0.join("worktrees"),
        "ssh_addr":w.sshd.addr.to_string(), "ssh_user":w.sshd.user, "ssh_host_key":w.sshd.host_key,
        "snapshot_dir":w.h.app.control.rpc().script_snapshot_dir(), "marker":marker, "block_effect":false,
    });
    let mut process = tokio::process::Command::new(std::env::current_exe().unwrap())
        .args([
            "child_script_effect_control_plane",
            "--exact",
            "--ignored",
            "--nocapture",
        ])
        .env("HEARTH_SCRIPT_CRASH_CHILD", spec.to_string())
        .env("HEARTH_TEST_USER_CA", w.h.keys.0.join("user_ca"))
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::inherit())
        .kill_on_drop(true)
        .spawn()
        .unwrap();
    tokio::time::timeout(Duration::from_secs(30), async {
        loop {
            let row = observer.query_one("SELECT EXISTS (SELECT 1 FROM thread_events WHERE thread_id=$1 AND kind='tool.approved' AND payload->>'call_id'=$2), EXISTS (SELECT 1 FROM pg_locks WHERE locktype='advisory' AND classid=0 AND objid=763245101::oid AND NOT granted)", &[&thread_id, &child_id]).await.unwrap();
            if row.get::<_,bool>(0) && row.get::<_,bool>(1) { break; }
            if let Some(status) = process.try_wait().unwrap() { panic!("child exited before dispatch barrier: {status}"); }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    }).await.expect("approval did not commit before the dispatch barrier");
    assert!(!marker.exists());
    let starts: i64 = observer.query_one("SELECT count(*) FROM thread_events WHERE thread_id=$1 AND kind='tool.started' AND payload->>'call_id'=$2", &[&thread_id, &child_id]).await.unwrap().get(0);
    assert_eq!(starts, 0, "the blocked start must not be committed");
    process.start_kill().unwrap();
    assert_eq!(process.wait().await.unwrap().signal(), Some(9));
    guard
        .query_one("SELECT pg_advisory_unlock(763245101::bigint)", &[])
        .await
        .unwrap();
    tokio::time::timeout(Duration::from_secs(15), async {
        loop {
            let expired: bool = observer.query_one("SELECT coalesce(lease_expires_at <= clock_timestamp(), false) FROM threads WHERE id=$1", &[&thread_id]).await.unwrap().get(0);
            if expired { break; }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
    }).await.expect("killed control-plane lease did not expire");
    assert_eq!(w.h.app.threads.recover().await.unwrap(), 1);
    assert_eq!(w.settled(&id).await["state"], "idle");
    assert!(
        !marker.exists(),
        "the killed process must not run the effect"
    );
    assert_eq!(
        w.deploys.load(Ordering::SeqCst),
        1,
        "the replacement must dispatch exactly once"
    );
    let counts = observer.query_one("SELECT count(*) FILTER (WHERE kind='tool.approved'),count(*) FILTER (WHERE kind='tool.started') FROM thread_events WHERE thread_id=$1 AND payload->>'call_id'=$2", &[&thread_id, &child_id]).await.unwrap();
    assert_eq!(counts.get::<_, i64>(0), 1);
    assert_eq!(counts.get::<_, i64>(1), 1);
}

#[tokio::test]
async fn killed_control_plane_does_not_repeat_an_interrupted_script_effect() {
    exercise_script_process_kill(ScriptCrashBoundary::EffectRunning).await;
}

#[tokio::test]
async fn killed_control_plane_resumes_from_a_committed_script_child_result() {
    exercise_script_process_kill(ScriptCrashBoundary::ResultCommitted).await;
}

#[derive(Clone, Copy)]
enum ScriptCrashBoundary {
    EffectRunning,
    ResultCommitted,
}

struct ReleaseBlockedRunner(std::path::PathBuf);
impl Drop for ReleaseBlockedRunner {
    fn drop(&mut self) {
        let _ = std::fs::write(&self.0, b"release");
    }
}

async fn exercise_script_process_kill(boundary: ScriptCrashBoundary) {
    use std::os::unix::process::ExitStatusExt;
    let w = builtin_fixture(vec![
        Reply::tool(
            "script-parent",
            "exec",
            json!({"source":"await tools.deploy({env:'prod'}); return 1;"}),
        ),
        Reply::text("Finished."),
    ])
    .await;
    let id = w.start("deploy production", json!({})).await;
    let thread = w.settled(&id).await;
    assert_eq!(thread["state"], "waiting_approval");
    let child_id = w
        .calls(&id)
        .await
        .into_iter()
        .find(|call| call["tool"] == "deploy")
        .unwrap()["call_id"]
        .as_str()
        .unwrap()
        .to_owned();
    let marker = w.sshd.dir.0.join("crash-effect-marker");
    let effect_ready = marker.with_extension("ready");
    let resume_started = w.sshd.dir.0.join("crash-resume-started");
    let resume_release = w.sshd.dir.0.join("crash-resume-release");
    let _release_on_drop = matches!(boundary, ScriptCrashBoundary::ResultCommitted)
        .then(|| ReleaseBlockedRunner(resume_release.clone()));
    if matches!(boundary, ScriptCrashBoundary::ResultCommitted) {
        let q = hearth_control::sshexec::quote;
        let wrapper = format!(
            "#!/bin/sh\ncase \"$SSH_ORIGINAL_COMMAND\" in\n  *'/usr/local/libexec/hearth-script 134217728'*) if [ -e {} ] && [ ! -e {} ]; then : > {}; while [ ! -e {} ]; do sleep 0.05; done; fi; exec {} ;;\n  *) exec /bin/sh -c \"$SSH_ORIGINAL_COMMAND\" ;;\nesac\n",
            q(marker.to_str().unwrap()),
            q(resume_release.to_str().unwrap()),
            q(resume_started.to_str().unwrap()),
            q(resume_release.to_str().unwrap()),
            q(env!("CARGO_BIN_EXE_hearth-script-test-runner"))
        );
        std::fs::write(w.sshd.dir.0.join("runner-wrapper.sh"), wrapper).unwrap();
    }
    let spec = json!({
        "db":w.h.db.url, "thread":id, "child":child_id, "user":thread["started_by"],
        "chat":w.chat.base_url(), "small":w.compressor.base_url(),
        "key":w.sshd.dir.0.join("agent_ed25519"), "worktrees":w.sshd.dir.0.join("worktrees"),
        "ssh_addr":w.sshd.addr.to_string(), "ssh_user":w.sshd.user, "ssh_host_key":w.sshd.host_key,
        "snapshot_dir":w.h.app.control.rpc().script_snapshot_dir(), "marker":marker,
        "block_effect":matches!(boundary, ScriptCrashBoundary::EffectRunning),
    });
    let mut process = tokio::process::Command::new(std::env::current_exe().unwrap())
        .args([
            "child_script_effect_control_plane",
            "--exact",
            "--ignored",
            "--nocapture",
        ])
        .env("HEARTH_SCRIPT_CRASH_CHILD", spec.to_string())
        .env("HEARTH_TEST_USER_CA", w.h.keys.0.join("user_ca"))
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::inherit())
        .kill_on_drop(true)
        .spawn()
        .unwrap();
    let thread_id: uuid::Uuid = id.parse().unwrap();
    let client = w.h.db.connect().await;
    let reached = tokio::time::timeout(Duration::from_secs(30), async {
        loop {
            if match boundary {
                ScriptCrashBoundary::EffectRunning => effect_ready.exists(),
                ScriptCrashBoundary::ResultCommitted => resume_started.exists(),
            } {
                break;
            }
            if let Some(status) = process.try_wait().unwrap() {
                panic!("child exited before effect: {status}");
            }
            if marker.exists() && matches!(boundary, ScriptCrashBoundary::ResultCommitted) {
                let state: String = client.query_one("SELECT state FROM thread_tool_calls WHERE thread_id=$1 AND call_id='script-parent'", &[&thread_id]).await.unwrap().get(0);
                if state != "running" {
                    let results: Vec<serde_json::Value> = client.query("SELECT payload FROM thread_events WHERE thread_id=$1 AND kind='tool.result' ORDER BY seq", &[&thread_id]).await.unwrap().iter().map(|row| row.get(0)).collect();
                    panic!("parent settled before resume: {state}, results={results:?}");
                }
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await;
    if reached.is_err() {
        panic!(
            "child did not reach crash boundary: effect={}, resume={}, calls={:?}, events={:?}, ssh={}",
            marker.exists(),
            resume_started.exists(),
            w.calls(&id).await,
            w.events(&id).await,
            std::fs::read_to_string(w.sshd.dir.0.join("sshd.log")).unwrap_or_default()
        );
    }
    if matches!(boundary, ScriptCrashBoundary::ResultCommitted) {
        let result: i64 = client.query_one("SELECT count(*) FROM thread_events WHERE thread_id=$1 AND kind='tool.result' AND payload->>'call_id'=$2 AND payload->>'state'='done'", &[&thread_id, &child_id]).await.unwrap().get(0);
        assert_eq!(result, 1, "the child result must commit before SIGKILL");
    }
    process.start_kill().unwrap();
    let status = process.wait().await.unwrap();
    assert_eq!(
        status.signal(),
        Some(9),
        "the control-plane child must be killed"
    );
    if matches!(boundary, ScriptCrashBoundary::ResultCommitted) {
        std::fs::write(&resume_release, b"resume").unwrap();
    }
    tokio::time::timeout(Duration::from_secs(15), async {
        loop {
            let expired: bool = client.query_one("SELECT coalesce(lease_expires_at <= clock_timestamp(), false) FROM threads WHERE id=$1", &[&thread_id]).await.unwrap().get(0);
            if expired { break; }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
    }).await.expect("killed control-plane lease did not expire");
    assert_eq!(w.h.app.threads.recover().await.unwrap(), 1);
    w.h.app.threads.idle_for_tests().await;
    assert_eq!(std::fs::read_to_string(&marker).unwrap(), "effect\n");
    assert_eq!(
        w.deploys.load(Ordering::SeqCst),
        0,
        "replacement must not repeat the effect"
    );
    let calls = w.calls(&id).await;
    let expected = match boundary {
        ScriptCrashBoundary::EffectRunning => "uncertain",
        ScriptCrashBoundary::ResultCommitted => "done",
    };
    assert_eq!(
        calls.iter().find(|call| call["tool"] == "deploy").unwrap()["state"],
        expected
    );
    assert_eq!(
        calls.iter().find(|call| call["tool"] == "exec").unwrap()["state"],
        expected
    );
    let results: Vec<_> = w
        .events(&id)
        .await
        .into_iter()
        .filter(|(kind, payload)| kind == "tool.result" && payload["call_id"] == child_id)
        .collect();
    assert_eq!(
        results.len(),
        1,
        "recovery must not add a second child result"
    );
    assert_eq!(
        results[0].1["reconciliation_required"],
        matches!(boundary, ScriptCrashBoundary::EffectRunning)
    );
}

#[tokio::test]
#[ignore = "spawned only by the process-kill recovery test"]
async fn child_script_effect_control_plane() {
    use hearth_control::hostrpc::HostRpc;
    use hearth_control::models::{ModelConfig, Models};
    use hearth_control::principal::Principal;
    use hearth_control::threads::{SshOverride, Threads};
    use std::io::Write;
    let Ok(spec) = std::env::var("HEARTH_SCRIPT_CRASH_CHILD") else {
        return;
    };
    let spec: serde_json::Value = serde_json::from_str(&spec).unwrap();
    let text = |key: &str| spec[key].as_str().unwrap().to_owned();
    let configs: Vec<ModelConfig> = serde_json::from_value(json!([
        {"name":"chat","kind":"openai-responses","base_url":text("chat"),"model":"chat-v1","context_window_tokens":32000},
        {"name":"small","kind":"openai-responses","base_url":text("small"),"model":"small-v1","context_window_tokens":32000}
    ])).unwrap();
    let key = AgentKey::ensure(std::path::Path::new(&text("key"))).unwrap();
    let target = SshOverride {
        addr: text("ssh_addr").parse().unwrap(),
        user: text("ssh_user"),
        host_key: text("ssh_host_key"),
    };
    let marker = text("marker");
    let effect_ready = std::path::Path::new(&marker).with_extension("ready");
    let block_effect = spec["block_effect"].as_bool().unwrap();
    let mut deploy = agent::deploy_tool(Arc::new(AtomicUsize::new(0)));
    deploy.run = Arc::new(move |_| {
        let mut file = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(&marker)
            .unwrap();
        file.write_all(b"effect\n").unwrap();
        file.sync_all().unwrap();
        std::fs::write(&effect_ready, b"ready").unwrap();
        if block_effect {
            std::thread::sleep(Duration::from_secs(300));
        }
        Ok("deployed".into())
    });
    let worktrees = text("worktrees");
    let h = Harness::attach(&text("db"), move |pool| {
        Threads::new(
            pool,
            Models::from_config(&configs, Some("chat"), Some("small")).unwrap(),
            Duration::from_secs(2),
        )
        .with_agent_key(key)
        .with_ssh_override(target)
        .with_extra_tool(deploy)
        .with_worktree_root(worktrees)
        .with_script_exec()
    })
    .await;
    h.app.control.rpc().enable_script_snapshots();
    let fixture_client = h.db.connect().await;
    let row = fixture_client.query_one("SELECT m.host_machine_name,m.host_id FROM threads t JOIN machines m ON m.id=t.machine_id WHERE t.id=$1", &[&text("thread").parse::<uuid::Uuid>().unwrap()]).await.unwrap();
    let machine_name: String = row.get(0);
    let host_id: uuid::Uuid = row.get(1);
    let host = hearth_control::registry::host_by_id(&fixture_client, host_id)
        .await
        .unwrap()
        .unwrap();
    h.app.control.rpc().call(&host, &json!({"op":"create", "name":machine_name, "image":"ubuntu", "vcpus":1, "mem_mib":512})).await.unwrap();
    let destination = h.app.control.rpc().script_snapshot_dir();
    for entry in std::fs::read_dir(text("snapshot_dir")).unwrap() {
        let entry = entry.unwrap();
        if entry.file_type().unwrap().is_file() {
            std::fs::copy(entry.path(), destination.join(entry.file_name())).unwrap();
        }
    }
    let who = Principal::User {
        id: text("user").parse().unwrap(),
        instance_admin: false,
    };
    if spec["mode"] == "publication" {
        let pause = Arc::new(common::SnapshotPause::default());
        h.app.control.rpc().pause_snapshot_finish(pause.clone());
        let marker = text("publication_marker");
        tokio::spawn(async move {
            pause.reached.notified().await;
            let marker = std::path::PathBuf::from(marker);
            let temporary = marker.with_extension("pending");
            std::fs::write(&temporary, destination.to_str().unwrap()).unwrap();
            std::fs::rename(temporary, marker).unwrap();
        });
        h.app
            .threads
            .message(
                &h.app.control,
                &who,
                text("thread").parse().unwrap(),
                "deploy production",
            )
            .await
            .unwrap();
    } else {
        h.app
            .threads
            .decide(
                &h.app.control,
                &who,
                text("thread").parse().unwrap(),
                &text("child"),
                true,
            )
            .await
            .unwrap();
    }
    std::future::pending::<()>().await;
}

#[tokio::test]
async fn builtin_recovery_resumes_after_committed_child_without_repeating_effect() {
    let w = builtin_fixture(vec![
        Reply::tool(
            "script-parent",
            "exec",
            json!({"source":"const result = await tools.deploy({env: \"prod\"}); return result;"}),
        ),
        Reply::text("Deployed.").expecting("deployed prod"),
    ])
    .await;
    let id = w.start("deploy", json!({})).await;
    let thread = w.settled(&id).await;
    assert_eq!(thread["state"], "waiting_approval");
    let child = w
        .calls(&id)
        .await
        .into_iter()
        .find(|call| call["tool"] == "deploy")
        .unwrap()["call_id"]
        .as_str()
        .unwrap()
        .to_owned();
    let thread_id: uuid::Uuid = id.parse().unwrap();
    let starter: uuid::Uuid = thread["started_by"].as_str().unwrap().parse().unwrap();
    let mut client = w.h.db.connect().await;
    let tx = client.transaction().await.unwrap();
    tx.execute("UPDATE thread_tool_calls SET state='approved', decided_by=$3, decided_at=clock_timestamp() WHERE thread_id=$1 AND call_id=$2", &[&thread_id, &child, &starter]).await.unwrap();
    tx.execute("UPDATE thread_tool_calls SET state='running', started_at=clock_timestamp() WHERE thread_id=$1 AND call_id=$2", &[&thread_id, &child]).await.unwrap();
    tx.execute("UPDATE thread_tool_calls SET state='done', finished_at=clock_timestamp() WHERE thread_id=$1 AND call_id=$2", &[&thread_id, &child]).await.unwrap();
    let counter = tx.query_one("UPDATE machine_event_counters SET seq=seq+1 WHERE machine_id=(SELECT machine_id FROM threads WHERE id=$1) RETURNING machine_id,seq", &[&thread_id]).await.unwrap();
    let machine: uuid::Uuid = counter.get(0);
    let machine_seq: i64 = counter.get(1);
    let payload = json!({"call_id":child,"tool":"deploy","state":"done","is_error":false,"output":"deployed prod","reconciliation_required":false});
    tx.execute("INSERT INTO thread_events (thread_id,seq,machine_id,machine_seq,actor_kind,kind,payload) VALUES ($1,(SELECT coalesce(max(seq),0)+1 FROM thread_events WHERE thread_id=$1),$2,$3,'system','tool.result',$4)", &[&thread_id,&machine,&machine_seq,&payload]).await.unwrap();
    tx.execute("UPDATE threads SET state='running', lease_owner='crashed-fixture', lease_expires_at=clock_timestamp()-interval '1 second' WHERE id=$1", &[&thread_id]).await.unwrap();
    tx.commit().await.unwrap();
    // The committed result represents one effect completed before the simulated crash.
    w.deploys.store(1, Ordering::SeqCst);

    let mut configs = vec![
        agent::model("chat", &w.chat),
        agent::model("small", &w.compressor),
    ];
    for config in &mut configs {
        config.kind = ModelKind::OpenaiResponses;
    }
    let replacement = agent::service(
        w.h.db.pool.clone(),
        &configs,
        w.lease,
        &w.key,
        &w.sshd,
        &w.deploys,
    )
    .with_extra_tool(search_fixture())
    .with_script_exec();
    let access: Arc<dyn MachineAccess> = w.h.app.clone();
    replacement.attach(Arc::downgrade(&access));
    assert_eq!(replacement.recover().await.unwrap(), 1);
    replacement.idle_for_tests().await;
    assert_eq!(w.thread(&id).await["state"], "idle");
    assert_eq!(
        w.deploys.load(Ordering::SeqCst),
        1,
        "a committed effect must not be repeated"
    );
    let events = w.events(&id).await;
    assert_eq!(
        events
            .iter()
            .filter(|(kind, p)| kind == "tool.result" && p["call_id"] == child)
            .count(),
        1
    );
    assert!(events.iter().any(|(kind, p)| {
        kind == "tool.result"
            && p["call_id"] == "script-parent"
            && p["state"] == "done"
            && p["output"]
                .as_str()
                .is_some_and(|output| output.contains("deployed prod"))
    }));
}

#[tokio::test]
async fn builtin_recovery_preserves_json_looking_text() {
    let w = builtin_fixture(vec![
        Reply::tool(
            "script-parent",
            "exec",
            json!({"source":"const result = await tools.deploy({env: \"prod\"}); return result;"}),
        ),
        Reply::text("Deployed.").expecting("123"),
    ])
    .await;
    let id = w.start("deploy", json!({})).await;
    let thread = w.settled(&id).await;
    assert_eq!(thread["state"], "waiting_approval");
    let child = w
        .calls(&id)
        .await
        .into_iter()
        .find(|call| call["tool"] == "deploy")
        .unwrap()["call_id"]
        .as_str()
        .unwrap()
        .to_owned();
    let thread_id: uuid::Uuid = id.parse().unwrap();
    let starter: uuid::Uuid = thread["started_by"].as_str().unwrap().parse().unwrap();
    let mut client = w.h.db.connect().await;
    let tx = client.transaction().await.unwrap();
    tx.execute("UPDATE thread_tool_calls SET state='approved', decided_by=$3, decided_at=clock_timestamp() WHERE thread_id=$1 AND call_id=$2", &[&thread_id, &child, &starter]).await.unwrap();
    tx.execute("UPDATE thread_tool_calls SET state='running', started_at=clock_timestamp() WHERE thread_id=$1 AND call_id=$2", &[&thread_id, &child]).await.unwrap();
    tx.execute("UPDATE thread_tool_calls SET state='done', finished_at=clock_timestamp() WHERE thread_id=$1 AND call_id=$2", &[&thread_id, &child]).await.unwrap();
    let counter = tx.query_one("UPDATE machine_event_counters SET seq=seq+1 WHERE machine_id=(SELECT machine_id FROM threads WHERE id=$1) RETURNING machine_id,seq", &[&thread_id]).await.unwrap();
    let machine: uuid::Uuid = counter.get(0);
    let machine_seq: i64 = counter.get(1);
    let payload = json!({"call_id":child,"tool":"deploy","state":"done","is_error":false,"output":"123","script_output_format":"text","reconciliation_required":false});
    tx.execute("INSERT INTO thread_events (thread_id,seq,machine_id,machine_seq,actor_kind,kind,payload) VALUES ($1,(SELECT coalesce(max(seq),0)+1 FROM thread_events WHERE thread_id=$1),$2,$3,'system','tool.result',$4)", &[&thread_id,&machine,&machine_seq,&payload]).await.unwrap();
    tx.execute("UPDATE threads SET state='running', lease_owner='crashed-fixture', lease_expires_at=clock_timestamp()-interval '1 second' WHERE id=$1", &[&thread_id]).await.unwrap();
    tx.commit().await.unwrap();
    // The committed result represents one effect completed before the simulated crash.
    w.deploys.store(1, Ordering::SeqCst);

    let mut configs = vec![
        agent::model("chat", &w.chat),
        agent::model("small", &w.compressor),
    ];
    for config in &mut configs {
        config.kind = ModelKind::OpenaiResponses;
    }
    let replacement = agent::service(
        w.h.db.pool.clone(),
        &configs,
        w.lease,
        &w.key,
        &w.sshd,
        &w.deploys,
    )
    .with_extra_tool(search_fixture())
    .with_script_exec();
    let access: Arc<dyn MachineAccess> = w.h.app.clone();
    replacement.attach(Arc::downgrade(&access));
    assert_eq!(replacement.recover().await.unwrap(), 1);
    replacement.idle_for_tests().await;
    assert_eq!(w.thread(&id).await["state"], "idle");
    assert_eq!(
        w.deploys.load(Ordering::SeqCst),
        1,
        "a committed effect must not be repeated"
    );
    let events = w.events(&id).await;
    assert_eq!(
        events
            .iter()
            .filter(|(kind, p)| kind == "tool.result" && p["call_id"] == child)
            .count(),
        1
    );
    assert!(events.iter().any(|(kind, p)| {
        kind == "tool.result"
            && p["call_id"] == "script-parent"
            && p["state"] == "done"
            && p["output"].as_str() == Some("\"123\"")
    }));
}

#[tokio::test]
async fn builtin_recovery_settles_parent_after_uncertain_child_commit() {
    let w = builtin_fixture(vec![Reply::tool(
        "script-parent",
        "exec",
        json!({"source":"await tools.deploy({env: \"prod\"}); return 1;"}),
    )])
    .await;
    let id = w.start("deploy", json!({})).await;
    let thread = w.settled(&id).await;
    assert_eq!(thread["state"], "waiting_approval");
    let child = w
        .calls(&id)
        .await
        .into_iter()
        .find(|c| c["tool"] == "deploy")
        .unwrap()["call_id"]
        .as_str()
        .unwrap()
        .to_owned();
    let thread_id: uuid::Uuid = id.parse().unwrap();
    let mut client = w.h.db.connect().await;
    let tx = client.transaction().await.unwrap();
    let starter: uuid::Uuid = thread["started_by"].as_str().unwrap().parse().unwrap();
    tx.execute("UPDATE thread_tool_calls SET state='approved', decided_by=$3, decided_at=clock_timestamp() WHERE thread_id=$1 AND call_id=$2", &[&thread_id, &child, &starter]).await.unwrap();
    tx.execute("UPDATE thread_tool_calls SET state='running', started_at=clock_timestamp() WHERE thread_id=$1 AND call_id=$2", &[&thread_id, &child]).await.unwrap();
    tx.execute("UPDATE thread_tool_calls SET state='uncertain', finished_at=clock_timestamp() WHERE thread_id=$1 AND call_id=$2", &[&thread_id, &child]).await.unwrap();
    let counter = tx.query_one("UPDATE machine_event_counters SET seq=seq+1 WHERE machine_id=(SELECT machine_id FROM threads WHERE id=$1) RETURNING machine_id,seq", &[&thread_id]).await.unwrap();
    let machine: uuid::Uuid = counter.get(0);
    let machine_seq: i64 = counter.get(1);
    let payload = json!({"call_id":child,"tool":"deploy","state":"uncertain","is_error":true,"output":"interrupted","reconciliation_required":true});
    tx.execute("INSERT INTO thread_events (thread_id,seq,machine_id,machine_seq,actor_kind,kind,payload) VALUES ($1,(SELECT coalesce(max(seq),0)+1 FROM thread_events WHERE thread_id=$1),$2,$3,'system','tool.result',$4)", &[&thread_id,&machine,&machine_seq,&payload]).await.unwrap();
    tx.execute("UPDATE threads SET state='running', lease_owner='crashed-fixture', lease_expires_at=clock_timestamp()-interval '1 second' WHERE id=$1", &[&thread_id]).await.unwrap();
    tx.commit().await.unwrap();
    let mut configs = vec![
        agent::model("chat", &w.chat),
        agent::model("small", &w.compressor),
    ];
    for config in &mut configs {
        config.kind = ModelKind::OpenaiResponses;
    }
    let replacement = agent::service(
        w.h.db.pool.clone(),
        &configs,
        w.lease,
        &w.key,
        &w.sshd,
        &w.deploys,
    )
    .with_extra_tool(search_fixture())
    .with_script_exec();
    let access: Arc<dyn MachineAccess> = w.h.app.clone();
    replacement.attach(Arc::downgrade(&access));
    assert_eq!(replacement.recover().await.unwrap(), 1);
    replacement.idle_for_tests().await;
    let calls = w.calls(&id).await;
    assert_eq!(
        calls.iter().find(|c| c["tool"] == "exec").unwrap()["state"],
        "uncertain"
    );
    assert_eq!(w.deploys.load(Ordering::SeqCst), 0);
    let events = w.events(&id).await;
    assert!(events.iter().any(|(kind, p)| kind == "tool.result"
        && p["call_id"] == "script-parent"
        && p["reconciliation_required"] == true));
}

#[tokio::test]
async fn builtin_customer_cancel_during_runner_settles_parent_without_child() {
    let w = builtin_fixture(vec![Reply::tool(
        "script-parent",
        "exec",
        json!({
            "source":"await tools.deploy({env: \"prod\"}); return 1;"
        }),
    )])
    .await;
    let marker = w.sshd.dir.0.join("script-runner-started");
    let release = w.sshd.dir.0.join("script-runner-release");
    let wrapper = w.sshd.dir.0.join("runner-wrapper.sh");
    let script = format!(
        "#!/bin/sh\ncase \"$SSH_ORIGINAL_COMMAND\" in\n *'/usr/local/libexec/hearth-script 134217728'*) : > {}; i=0; while [ ! -e {} ] && [ \"$i\" -lt 50 ]; do sleep 0.1; i=$((i+1)); done; exec {} ;;\n *) exec /bin/sh -c \"$SSH_ORIGINAL_COMMAND\" ;;\nesac\n",
        hearth_control::sshexec::quote(marker.to_str().unwrap()),
        hearth_control::sshexec::quote(release.to_str().unwrap()),
        hearth_control::sshexec::quote(env!("CARGO_BIN_EXE_hearth-script-test-runner"))
    );
    std::fs::write(wrapper, script).unwrap();
    let id = w.start("deploy", json!({})).await;
    tokio::time::timeout(Duration::from_secs(10), async {
        while !marker.exists() {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("runner started");
    let (status, body) = w
        .call(
            &w.alice,
            "POST",
            &format!("/api/v1/threads/{id}/cancel"),
            None,
        )
        .await;
    std::fs::write(release, "release").unwrap();
    assert_eq!(status, StatusCode::ACCEPTED, "{body}");
    assert_eq!(w.settled(&id).await["state"], "idle");
    assert_eq!(w.deploys.load(Ordering::SeqCst), 0);
    let calls = w.calls(&id).await;
    assert_eq!(calls.len(), 1, "{calls:?}");
    assert_eq!(calls[0]["tool"], "exec");
    assert_eq!(calls[0]["state"], "cancelled");
    let events = w.events(&id).await;
    assert!(
        !events
            .iter()
            .any(|(kind, _)| kind == "script.child.proposed")
    );
    assert!(events.iter().any(|(kind, _)| kind == "turn.cancelled"));
}

#[tokio::test]
async fn builtin_customer_batch_keeps_42_effects_when_43rd_is_denied() {
    let items: Vec<_> = (0..43).map(|id| json!({"env":id.to_string()})).collect();
    let source = format!(
        "const items = {}; for (const item of items) {{ await tools.deploy({{env: item.env}}); }} return items;",
        json!(items)
    );
    let w = builtin_fixture(vec![
        Reply::tool(
            "script-parent",
            "exec",
            json!({"source":source,"fuel":20000}),
        ),
        Reply::text("Stopped after the denied call.").expecting("did not complete"),
    ])
    .await;
    let id = w.start("deploy the batch", json!({})).await;
    let mut ids = std::collections::HashSet::new();
    for index in 0..43 {
        assert_eq!(
            w.settled(&id).await["state"],
            "waiting_approval",
            "call {index}"
        );
        assert_eq!(w.deploys.load(Ordering::SeqCst), index);
        let calls = w.calls(&id).await;
        let child = calls
            .iter()
            .find(|c| c["tool"] == "deploy" && c["state"] == "pending_approval")
            .expect("one pending child");
        let call = child["call_id"].as_str().unwrap();
        assert!(
            ids.insert(call.to_owned()),
            "unique invocation for call {index}"
        );
        assert_eq!(child["arguments"]["env"], index.to_string());
        let decision = if index == 42 { "deny" } else { "approve" };
        assert_eq!(
            w.decide(&w.alice, &id, call, decision).await,
            StatusCode::ACCEPTED
        );
    }
    assert_eq!(w.settled(&id).await["state"], "idle");
    assert_eq!(w.deploys.load(Ordering::SeqCst), 42);
    let calls = w.calls(&id).await;
    assert_eq!(
        calls
            .iter()
            .filter(|c| c["tool"] == "deploy" && c["state"] == "done")
            .count(),
        42
    );
    assert_eq!(
        calls
            .iter()
            .filter(|c| c["tool"] == "deploy" && c["state"] == "denied")
            .count(),
        1
    );
    assert_eq!(
        calls.iter().find(|c| c["tool"] == "exec").unwrap()["state"],
        "failed"
    );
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
            .filter(|(kind, p)| kind == "tool.result" && p["tool"] == "deploy")
            .count(),
        43
    );
}

#[tokio::test]
async fn builtin_approved_child_obeys_new_deny_rule_before_dispatch() {
    let w = builtin_fixture(vec![
        Reply::tool(
            "script-parent",
            "exec",
            json!({"source":"await tools.deploy({env: \"prod\"}); return 1;"}),
        ),
        Reply::text("The deployment was refused.").expecting("did not complete"),
    ])
    .await;
    let id = w.start("deploy", json!({})).await;
    assert_eq!(w.settled(&id).await["state"], "waiting_approval");
    let child = w
        .calls(&id)
        .await
        .into_iter()
        .find(|c| c["tool"] == "deploy")
        .unwrap()["call_id"]
        .as_str()
        .unwrap()
        .to_owned();
    let client = w.h.db.pool.get().await.unwrap();
    let thread_id: uuid::Uuid = id.parse().unwrap();
    let team: uuid::Uuid = client
        .query_one("SELECT team_id FROM threads WHERE id=$1", &[&thread_id])
        .await
        .unwrap()
        .get(0);
    let rule = hearth_control::approval_rules::Rule {
        id: 0,
        decision: hearth_control::approval_rules::Decision::Deny,
        tool: "deploy".into(),
        command: None,
        reason: "deployments paused".into(),
    };
    hearth_control::approval_rules::add(&client, team, &rule, None)
        .await
        .unwrap();
    drop(client);
    assert_eq!(
        w.decide(&w.alice, &id, &child, "approve").await,
        StatusCode::ACCEPTED
    );
    assert_eq!(w.settled(&id).await["state"], "idle");
    assert_eq!(w.deploys.load(Ordering::SeqCst), 0);
    let calls = w.calls(&id).await;
    assert_eq!(
        calls.iter().find(|c| c["tool"] == "deploy").unwrap()["state"],
        "denied"
    );
    assert_eq!(
        calls.iter().find(|c| c["tool"] == "exec").unwrap()["state"],
        "failed"
    );
}

#[tokio::test]
async fn builtin_parked_child_cannot_be_approved_after_starter_access_revocation() {
    let w = builtin_fixture(vec![
        Reply::tool(
            "script-parent",
            "exec",
            json!({"source":"await tools.deploy({env: \"prod\"}); return 1;"}),
        ),
        Reply::text("Not deployed.").expecting("did not complete"),
    ])
    .await;
    let id = w.start_as(&w.bob, "deploy", json!({})).await;
    assert_eq!(w.settled(&id).await["state"], "waiting_approval");
    let child = w
        .calls(&id)
        .await
        .into_iter()
        .find(|c| c["tool"] == "deploy")
        .unwrap()["call_id"]
        .as_str()
        .unwrap()
        .to_owned();
    let (status, _) = w
        .call(
            &w.alice,
            "DELETE",
            "/api/v1/teams/acme/machines/dev/grants/bob@example.test",
            None,
        )
        .await;
    assert!(status.is_success(), "{status}");
    assert_eq!(
        w.decide(&w.alice, &id, &child, "approve").await,
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        w.decide(&w.bob, &id, &child, "approve").await,
        StatusCode::FORBIDDEN
    );
    assert_eq!(w.deploys.load(Ordering::SeqCst), 0);
    assert_eq!(w.settled(&id).await["state"], "waiting_approval");
    w.grant("bob", "editor").await;
    assert_eq!(
        w.decide(&w.bob, &id, &child, "deny").await,
        StatusCode::ACCEPTED
    );
    assert_eq!(w.settled(&id).await["state"], "idle");
    assert_eq!(w.deploys.load(Ordering::SeqCst), 0);
}

#[tokio::test]
async fn scoped_gateway_child_is_journaled_approved_and_dispatched_once() {
    let w = builtin_fixture(vec![
        Reply::tool("script-parent", "exec", json!({"source":"const result = await tools.mcp__remote__archive({id: \"42\"}); return result;"})),
        Reply::text("Archived.").expecting("archived"),
    ]).await;
    let id = w.start("archive issue", json!({})).await;
    assert_eq!(w.settled(&id).await["state"], "waiting_approval");
    assert_eq!(w.deploys.load(Ordering::SeqCst), 0);
    let calls = w.calls(&id).await;
    let child = calls
        .iter()
        .find(|c| c["tool"] == "mcp__remote__archive")
        .unwrap();
    assert_eq!(child["arguments"], json!({"id":"42"}));
    assert_eq!(
        w.decide(&w.alice, &id, child["call_id"].as_str().unwrap(), "approve")
            .await,
        StatusCode::ACCEPTED
    );
    assert_eq!(w.settled(&id).await["state"], "idle");
    assert_eq!(w.deploys.load(Ordering::SeqCst), 1);
    let events = w.events(&id).await;
    assert!(events.iter().any(|(kind,p)| kind == "script.child.proposed" && p["tool"] == "mcp__remote__archive"));
    assert!(events.iter().any(|(kind, p)| kind == "tool.result"
        && p["tool"] == "mcp__remote__archive"
        && p["state"] == "done"));
}

#[tokio::test]
async fn scoped_gateway_rejects_bad_arguments_before_child_publication() {
    let w = builtin_fixture(vec![
        Reply::tool(
            "script-parent",
            "exec",
            json!({"source":"await tools.mcp__remote__archive({id: 7}); return 1;"}),
        ),
        Reply::text("Invalid call.").expecting("arguments are invalid"),
    ])
    .await;
    let id = w.start("archive", json!({})).await;
    assert_eq!(w.settled(&id).await["state"], "idle");
    assert_eq!(w.deploys.load(Ordering::SeqCst), 0);
    let events = w.events(&id).await;
    assert!(!events.iter().any(|(kind,_)| kind == "script.child.proposed" || kind == "script.snapshot.published"));
}

#[tokio::test]
async fn scoped_gateway_does_not_offer_or_dispatch_for_another_starter() {
    let w = builtin_fixture(vec![
        Reply::tool(
            "script-parent",
            "exec",
            json!({"source":"await tools.mcp__remote__archive({id: \"42\"}); return 1;"}),
        ),
        Reply::text("Not available.").expecting("outside its admitted catalog"),
    ])
    .await;
    let id = w.start_as(&w.bob, "archive", json!({})).await;
    assert_eq!(w.settled(&id).await["state"], "idle");
    assert_eq!(w.deploys.load(Ordering::SeqCst), 0);
    assert!(
        !w.chat.requests()[0].body["tools"]
            .to_string()
            .contains("mcp__remote__archive")
    );
    assert!(
        !w.events(&id)
            .await
            .iter()
            .any(|(kind, _)| kind == "script.child.proposed")
    );
}

#[tokio::test]
async fn scoped_gateway_uncertain_result_stops_the_parent() {
    let w = builtin_fixture(vec![Reply::tool(
        "script-parent",
        "exec",
        json!({"source":"await tools.mcp__remote__archive({id: \"uncertain\"}); return 1;"}),
    )])
    .await;
    let id = w.start("archive", json!({})).await;
    assert_eq!(w.settled(&id).await["state"], "waiting_approval");
    let child = w
        .calls(&id)
        .await
        .into_iter()
        .find(|c| c["tool"] == "mcp__remote__archive")
        .unwrap()["call_id"]
        .as_str()
        .unwrap()
        .to_owned();
    assert_eq!(
        w.decide(&w.alice, &id, &child, "approve").await,
        StatusCode::ACCEPTED
    );
    assert_eq!(w.settled(&id).await["state"], "idle");
    assert_eq!(w.deploys.load(Ordering::SeqCst), 1);
    let events = w.events(&id).await;
    assert!(events.iter().any(|(kind, p)| kind == "tool.result"
        && p["call_id"] == child
        && p["reconciliation_required"] == true));
    assert!(events.iter().any(|(kind, p)| kind == "tool.result"
        && p["call_id"] == "script-parent"
        && p["state"] == "uncertain"));
    assert!(!events.iter().any(|(kind, _)| kind == "turn.completed"));
}

#[tokio::test]
async fn scoped_gateway_tool_can_be_denied_by_team_rule() {
    let w = builtin_fixture(vec![
        Reply::tool(
            "script-parent",
            "exec",
            json!({"source":"await tools.mcp__remote__archive({id: \"42\"}); return 1;"}),
        ),
        Reply::text("Denied.").expecting("did not complete"),
    ])
    .await;
    let (status, body) = w.call(&w.admin, "POST", "/api/v1/teams/acme/approval-rules", Some(json!({"decision":"deny", "tool":"mcp__remote__archive", "reason":"archives paused"}))).await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    let id = w.start("archive", json!({})).await;
    assert_eq!(w.settled(&id).await["state"], "idle");
    assert_eq!(w.deploys.load(Ordering::SeqCst), 0);
    assert_eq!(
        w.calls(&id)
            .await
            .iter()
            .find(|c| c["tool"] == "mcp__remote__archive")
            .unwrap()["state"],
        "denied"
    );
}

async fn queued_gateway_pair(
    hold_after_acquire: bool,
) -> (
    World,
    String,
    String,
    Arc<PausedMcpTransport>,
    Arc<ReservationObserver>,
) {
    let transport = Arc::new(PausedMcpTransport::default());
    let observer = Arc::new(ReservationObserver::default());
    observer
        .hold_after_acquire
        .store(hold_after_acquire, Ordering::SeqCst);
    let w = builtin_fixture_with_mcp(
        vec![
            Reply::tool(
                "parent-one",
                "exec",
                json!({"source":"await tools.mcp__issues__resolve({id: \"one\"}); return 1;"}),
            ),
            Reply::tool(
                "parent-two",
                "exec",
                json!({"source":"await tools.mcp__issues__resolve({id: \"two\"}); return 2;"}),
            ),
            Reply::text("Finished."),
            Reply::text("Finished."),
        ],
        Some(McpFixture::Observed {
            host: Box::new(fixture_mcp_host()),
            transport: transport.clone(),
            observer: observer.clone(),
        }),
    )
    .await;
    let first = w.start("resolve first", json!({})).await;
    assert_eq!(w.settled(&first).await["state"], "waiting_approval");
    let second = w.start("resolve second", json!({})).await;
    assert_eq!(w.settled(&second).await["state"], "waiting_approval");
    let first_call = w
        .calls(&first)
        .await
        .into_iter()
        .find(|c| c["tool"] == "mcp__issues__resolve")
        .unwrap()["call_id"]
        .as_str()
        .unwrap()
        .to_owned();
    let second_call = w
        .calls(&second)
        .await
        .into_iter()
        .find(|c| c["tool"] == "mcp__issues__resolve")
        .unwrap()["call_id"]
        .as_str()
        .unwrap()
        .to_owned();
    assert_eq!(
        w.decide(&w.alice, &first, &first_call, "approve").await,
        StatusCode::ACCEPTED
    );
    if tokio::time::timeout(Duration::from_secs(10), transport.started.notified())
        .await
        .is_err()
    {
        transport.release.notify_one();
        w.h.app.threads.idle_for_tests().await;
        panic!("first MCP call never entered the transport");
    }
    assert_eq!(
        w.decide(&w.alice, &second, &second_call, "approve").await,
        StatusCode::ACCEPTED
    );
    if tokio::time::timeout(Duration::from_secs(10), observer.fourth.notified())
        .await
        .is_err()
    {
        transport.release.notify_one();
        w.h.app.threads.idle_for_tests().await;
        panic!("second MCP call never requested its reservation");
    }
    (w, second, second_call, transport, observer)
}

#[tokio::test]
async fn queued_gateway_call_rechecks_a_new_deny_rule_before_start() {
    let (w, second, second_call, transport, _) = queued_gateway_pair(false).await;
    let (status, body) = w.call(&w.admin, "POST", "/api/v1/teams/acme/approval-rules", Some(json!({"decision":"deny", "tool":"mcp__issues__resolve", "reason":"paused while queued"}))).await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    transport.release.notify_one();
    w.h.app.threads.idle_for_tests().await;
    assert_eq!(transport.calls.load(Ordering::SeqCst), 1);
    let second_calls = w.calls(&second).await;
    assert_eq!(
        second_calls
            .iter()
            .find(|c| c["call_id"] == second_call)
            .unwrap()["state"],
        "denied"
    );
    assert!(
        !w.events(&second)
            .await
            .iter()
            .any(|(kind, payload)| kind == "tool.started" && payload["call_id"] == second_call)
    );
}

#[tokio::test]
async fn cancelling_a_queued_gateway_child_is_journaled_without_dispatch() {
    let (w, second, second_call, transport, _) = queued_gateway_pair(false).await;
    let (status, body) = w
        .call(
            &w.alice,
            "POST",
            &format!("/api/v1/threads/{second}/cancel"),
            None,
        )
        .await;
    assert_eq!(status, StatusCode::ACCEPTED, "{body}");
    let completed = tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            if w.calls(&second)
                .await
                .iter()
                .any(|c| c["call_id"] == second_call && c["state"] == "cancelled")
            {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .is_ok();
    transport.release.notify_one();
    w.h.app.threads.idle_for_tests().await;
    assert!(completed, "queued cancellation did not settle");
    assert_eq!(transport.calls.load(Ordering::SeqCst), 1);
    let events = w.events(&second).await;
    assert!(events.iter().any(|(kind, payload)| kind == "tool.result"
        && payload["call_id"] == second_call
        && payload["state"] == "cancelled"));
    assert!(
        !events
            .iter()
            .any(|(kind, payload)| kind == "tool.started" && payload["call_id"] == second_call)
    );
    assert!(!events.iter().any(|(kind, payload)| kind == "tool.result"
        && payload["call_id"] == second_call
        && payload["reconciliation_required"] == true));
}

#[tokio::test]
async fn durable_cancellation_after_reservation_is_journaled_without_dispatch() {
    let (w, second, second_call, transport, observer) = queued_gateway_pair(true).await;
    transport.release.notify_one();
    if tokio::time::timeout(Duration::from_secs(10), observer.acquired.notified())
        .await
        .is_err()
    {
        observer.proceed.notify_one();
        w.h.app.threads.idle_for_tests().await;
        panic!("queued call never acquired the reservation");
    }
    let id: uuid::Uuid = second.parse().unwrap();
    let mut client = w.h.db.connect().await;
    let tx = client.transaction().await.unwrap();
    let machine: uuid::Uuid = tx
        .query_one(
            "SELECT machine_id FROM threads WHERE id=$1 FOR UPDATE",
            &[&id],
        )
        .await
        .unwrap()
        .get(0);
    let sequence: i64 = tx
        .query_one(
            "UPDATE machine_event_counters SET seq=seq+1 WHERE machine_id=$1 RETURNING seq",
            &[&machine],
        )
        .await
        .unwrap()
        .get(0);
    tx.execute("INSERT INTO thread_events(thread_id,seq,machine_id,machine_seq,actor_kind,kind,payload) VALUES ($1,(SELECT coalesce(max(seq),0)+1 FROM thread_events WHERE thread_id=$1),$2,$3,'system','turn.cancel_requested','{}')", &[&id,&machine,&sequence]).await.unwrap();
    tx.commit().await.unwrap();
    drop(client);
    observer.proceed.notify_one();
    w.h.app.threads.idle_for_tests().await;
    assert_eq!(transport.calls.load(Ordering::SeqCst), 1);
    let events = w.events(&second).await;
    assert!(events.iter().any(|(kind, payload)| kind == "tool.result"
        && payload["call_id"] == second_call
        && payload["state"] == "cancelled"));
    assert!(
        !events
            .iter()
            .any(|(kind, payload)| kind == "tool.started" && payload["call_id"] == second_call)
    );
}

#[tokio::test]
async fn scoped_gateway_revalidates_after_approval_before_dispatch() {
    let w = builtin_fixture(vec![
        Reply::tool(
            "script-parent",
            "exec",
            json!({"source":"await tools.mcp__remote__archive({id: \"changed\"}); return 1;"}),
        ),
        Reply::text("The call is no longer valid.").expecting("did not complete"),
    ])
    .await;
    let id = w.start("archive", json!({})).await;
    assert_eq!(w.settled(&id).await["state"], "waiting_approval");
    let child = w
        .calls(&id)
        .await
        .into_iter()
        .find(|c| c["tool"] == "mcp__remote__archive")
        .unwrap()["call_id"]
        .as_str()
        .unwrap()
        .to_owned();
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
            .find(|c| c["call_id"] == child)
            .unwrap()["state"],
        "denied"
    );
}

#[tokio::test]
async fn scoped_gateway_cancellation_after_dispatch_requires_reconciliation() {
    let w = builtin_fixture(vec![Reply::tool(
        "script-parent",
        "exec",
        json!({"source":"await tools.mcp__remote__archive({id: \"hold\"}); return 1;"}),
    )])
    .await;
    let id = w.start("archive", json!({})).await;
    assert_eq!(w.settled(&id).await["state"], "waiting_approval");
    let child = w
        .calls(&id)
        .await
        .into_iter()
        .find(|c| c["tool"] == "mcp__remote__archive")
        .unwrap()["call_id"]
        .as_str()
        .unwrap()
        .to_owned();
    assert_eq!(
        w.decide(&w.alice, &id, &child, "approve").await,
        StatusCode::ACCEPTED
    );
    tokio::time::timeout(Duration::from_secs(10), async {
        while w.deploys.load(Ordering::SeqCst) == 0 {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("gateway dispatch began");
    let (status, body) = w
        .call(
            &w.alice,
            "POST",
            &format!("/api/v1/threads/{id}/cancel"),
            None,
        )
        .await;
    assert_eq!(status, StatusCode::ACCEPTED, "{body}");
    assert_eq!(w.settled(&id).await["state"], "idle");
    assert_eq!(w.deploys.load(Ordering::SeqCst), 1);
    let events = w.events(&id).await;
    assert!(events.iter().any(|(kind, p)| kind == "tool.result"
        && p["call_id"] == child
        && p["reconciliation_required"] == true));
    assert!(events.iter().any(|(kind, p)| kind == "tool.result"
        && p["call_id"] == "script-parent"
        && p["state"] == "uncertain"));
    assert!(!events.iter().any(|(kind, _)| kind == "turn.completed"));
}

#[tokio::test]
async fn customer_script_uses_mcp_protocol_after_journaled_approval() {
    let w = builtin_fixture(vec![
        Reply::tool("script-parent", "exec", json!({"source":"const result = await tools.mcp__issues__resolve({id: \"42\"}); return result.structuredContent;"})),
        Reply::text("Resolved.").expecting("resolved"),
    ]).await;
    let id = w.start("resolve issue", json!({})).await;
    assert_eq!(w.settled(&id).await["state"], "waiting_approval");
    assert_eq!(w.deploys.load(Ordering::SeqCst), 0);
    let child = w
        .calls(&id)
        .await
        .into_iter()
        .find(|c| c["tool"] == "mcp__issues__resolve")
        .unwrap()["call_id"]
        .as_str()
        .unwrap()
        .to_owned();
    assert_eq!(
        w.decide(&w.alice, &id, &child, "approve").await,
        StatusCode::ACCEPTED
    );
    assert_eq!(w.settled(&id).await["state"], "idle");
    assert_eq!(w.deploys.load(Ordering::SeqCst), 1);
    let events = w.events(&id).await;
    assert!(events.iter().any(|(kind, p)| kind == "tool.result"
        && p["call_id"] == child
        && p["state"] == "done"
        && p["output"].as_str().is_some_and(|s| s.contains("resolved"))));
    assert!(events.iter().any(|(kind, p)| kind == "tool.result"
        && p["call_id"] == "script-parent"
        && p["state"] == "done"));
}

#[tokio::test]
async fn customer_script_stops_after_lost_mcp_response() {
    let w = builtin_fixture(vec![Reply::tool(
        "script-parent",
        "exec",
        json!({"source":"await tools.mcp__issues__resolve({id: \"lost\"}); return 1;"}),
    )])
    .await;
    let id = w.start("resolve issue", json!({})).await;
    assert_eq!(w.settled(&id).await["state"], "waiting_approval");
    let child = w
        .calls(&id)
        .await
        .into_iter()
        .find(|c| c["tool"] == "mcp__issues__resolve")
        .unwrap()["call_id"]
        .as_str()
        .unwrap()
        .to_owned();
    assert_eq!(
        w.decide(&w.alice, &id, &child, "approve").await,
        StatusCode::ACCEPTED
    );
    assert_eq!(w.settled(&id).await["state"], "idle");
    assert_eq!(w.deploys.load(Ordering::SeqCst), 1);
    let events = w.events(&id).await;
    assert!(events.iter().any(|(kind, p)| kind == "tool.result"
        && p["call_id"] == child
        && p["reconciliation_required"] == true));
    assert!(events.iter().any(|(kind, p)| kind == "tool.result"
        && p["call_id"] == "script-parent"
        && p["state"] == "uncertain"));
    assert!(!events.iter().any(|(kind, _)| kind == "turn.completed"));
}

#[tokio::test]
async fn customer_script_reaches_real_local_mcp_http_after_approval() {
    let server = mcp_http_fixture::Server::start().await;
    let token_file =
        std::env::temp_dir().join(format!("hearth-mcp-token-{}", uuid::Uuid::new_v4()));
    std::fs::write(&token_file, mcp_http_fixture::TOKEN).unwrap();
    let w=builtin_fixture_with_mcp(vec![
        Reply::tool("script-parent", "exec", json!({"source":"const result = await tools.mcp__issues__resolve({id: \"sse\"}); return result.structuredContent;"})),
        Reply::text("Resolved.").expecting("resolved"),
    ],Some(McpFixture::Configured { endpoint: server.endpoint.clone(), bearer_file: token_file.clone() })).await;
    std::fs::remove_file(token_file).unwrap();
    let id = w.start("resolve issue", json!({})).await;
    assert_eq!(w.settled(&id).await["state"], "waiting_approval");
    assert_eq!(server.state.calls.load(Ordering::SeqCst), 0);
    let child = w
        .calls(&id)
        .await
        .into_iter()
        .find(|c| c["tool"] == "mcp__issues__resolve")
        .unwrap()["call_id"]
        .as_str()
        .unwrap()
        .to_owned();
    assert_eq!(
        w.decide(&w.alice, &id, &child, "approve").await,
        StatusCode::ACCEPTED
    );
    assert_eq!(w.settled(&id).await["state"], "idle");
    assert_eq!(server.state.calls.load(Ordering::SeqCst), 1);
    let events = w.events(&id).await;
    assert!(
        events.iter().any(|(kind, p)| kind == "tool.result"
            && p["call_id"] == child
            && p["state"] == "done")
    );
    assert!(events.iter().any(|(kind, p)| kind == "tool.result"
        && p["call_id"] == "script-parent"
        && p["state"] == "done"));
    assert!(!format!("{events:?}").contains(mcp_http_fixture::TOKEN));
    assert!(!format!("{events:?}").contains(mcp_http_fixture::SESSION));
    server.close().await;
}

#[tokio::test]
async fn customer_script_fences_a_lost_real_local_mcp_http_response() {
    use hearth_control::threads::mcp_http::{McpHttpOptions, McpHttpTransport};
    let server = mcp_http_fixture::Server::start().await;
    let options = McpHttpOptions {
        server: "issues".into(),
        endpoint: server.endpoint.clone(),
        bearer: Some(mcp_http_fixture::TOKEN.into()),
        tools: vec!["resolve".into()],
        timeout: Duration::from_secs(5),
    };
    let (transport, host) = McpHttpTransport::connect_local_for_tests(options)
        .await
        .unwrap_or_else(|_| panic!("local MCP connection"));
    let w = builtin_fixture_with_mcp(
        vec![Reply::tool(
            "script-parent",
            "exec",
            json!({"source":"await tools.mcp__issues__resolve({id: \"lost\"}); return 1;"}),
        )],
        Some(McpFixture::Ready(Box::new(host), transport)),
    )
    .await;
    let id = w.start("resolve issue", json!({})).await;
    assert_eq!(w.settled(&id).await["state"], "waiting_approval");
    let child = w
        .calls(&id)
        .await
        .into_iter()
        .find(|c| c["tool"] == "mcp__issues__resolve")
        .unwrap()["call_id"]
        .as_str()
        .unwrap()
        .to_owned();
    assert_eq!(
        w.decide(&w.alice, &id, &child, "approve").await,
        StatusCode::ACCEPTED
    );
    assert_eq!(w.settled(&id).await["state"], "idle");
    assert_eq!(server.state.calls.load(Ordering::SeqCst), 1);
    let events = w.events(&id).await;
    assert!(events.iter().any(|(kind, p)| kind == "tool.result"
        && p["call_id"] == child
        && p["reconciliation_required"] == true));
    assert!(events.iter().any(|(kind, p)| kind == "tool.result"
        && p["call_id"] == "script-parent"
        && p["state"] == "uncertain"));
    assert!(!format!("{events:?}").contains(mcp_http_fixture::TOKEN));
    server.close().await;
}
