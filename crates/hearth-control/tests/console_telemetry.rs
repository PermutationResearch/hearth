//! Actual producer -> journal/ledger -> authorized HTTP contracts on PostgreSQL.
use crate::common;
use axum::body::Body;
use axum::http::{Request, StatusCode};
use common::agent::world;
use hearth_testmodel::Reply;
use http_body_util::BodyExt;
use serde_json::json;
use std::time::Duration;
use tower::ServiceExt;

#[tokio::test]
async fn reported_tasks_do_not_approve_work_and_accounting_is_person_scoped() {
    let blocked = json!({"phases":[{"id":"account","title":"Account cutover","tasks":[{"id":"proof","text":"Prove guest accounts","state":"blocked","reason":"VM access denied"}]}]});
    let mut done = blocked.clone();
    done["phases"][0]["tasks"][0]["state"] = json!("done");
    done["phases"][0]["tasks"][0]["reason"] = serde_json::Value::Null;
    let dropped = json!({"phases":[{"id":"replacement","title":"Other work","tasks":[{"id":"new","text":"Forget old proof","state":"pending"}]}]});
    let w = world(
        vec![
            Reply::tool("p1", "todo", blocked),
            Reply::tool("p2", "todo", done).expecting("VM access denied"),
            Reply::tool("p3", "todo", dropped),
            Reply::tool("d1", "deploy", json!({"env":"test"}))
                .expecting("Keep all existing task IDs"),
            Reply::text("Checked after approval"),
        ],
        Duration::from_secs(30),
    )
    .await;
    let id = w
        .start(
            "Track this work without bypassing approval",
            json!({"token_budget":50_000}),
        )
        .await;
    assert_eq!(w.settled(&id).await["state"], "waiting_approval");
    let events = w.events(&id).await;
    let progress: Vec<_> = events.iter().filter(|(k, _)| k == "todo.updated").collect();
    assert_eq!(
        progress.len(),
        2,
        "invalid replacement must not erase durable tasks"
    );
    assert_eq!(
        progress[0].1["phases"][0]["tasks"][0]["reason"],
        "VM access denied"
    );
    assert_eq!(progress[1].1["phases"][0]["tasks"][0]["state"], "done");
    assert!(
        !events.iter().any(|(k, _)| k == "turn.completed"),
        "a checklist is not completion or approval"
    );
    let contexts: Vec<_> = events
        .iter()
        .filter(|(k, _)| k == "context.request")
        .collect();
    assert_eq!(contexts.len(), 4);
    for (_, context) in contexts {
        assert_eq!(context["capacity"], 32_000);
        assert_eq!(context["compaction_threshold"], serde_json::Value::Null);
        let call = &context["model_call"];
        assert!(
            events
                .iter()
                .any(|(k, p)| k == "assistant.message" && &p["model_call"] == call)
        );
    }
    let path = "/api/v1/usage?team=acme&scope=me&days=30";
    let (status, mine) = w.call(&w.alice, "GET", path, None).await;
    assert_eq!(status, StatusCode::OK, "{mine}");
    assert_eq!(
        mine["groups"]
            .as_array()
            .unwrap()
            .iter()
            .map(|g| g["requests"].as_i64().unwrap())
            .sum::<i64>(),
        4
    );
    assert_eq!(mine["budgets"][0]["limit"], 50_000);
    let (_, bob) = w.call(&w.bob, "GET", path, None).await;
    assert_eq!(bob["groups"], json!([]));
    assert_eq!(bob["budgets"], json!([]));
    let team_path = "/api/v1/usage?team=acme&scope=team&days=30";
    assert_eq!(
        w.call(&w.alice, "GET", team_path, None).await.0,
        StatusCode::FORBIDDEN
    );
    let (status, team) = w.call(&w.carol, "GET", team_path, None).await;
    assert_eq!(status, StatusCode::OK, "{team}");
    assert_eq!(team["groups"], mine["groups"]);
    assert_eq!(
        w.call(&w.alice, "GET", "/api/v1/usage?days=0", None)
            .await
            .0,
        StatusCode::BAD_REQUEST
    );
    assert_eq!(
        w.call(&w.alice, "GET", "/api/v1/usage?scope=other", None)
            .await
            .0,
        StatusCode::BAD_REQUEST
    );
    assert_eq!(
        w.decide(&w.alice, &id, "d1", "approve").await,
        StatusCode::ACCEPTED
    );
    assert_eq!(w.settled(&id).await["state"], "idle");
}

#[tokio::test]
async fn usage_distinguishes_pending_failed_unpriced_and_priced_attempts() {
    use hearth_control::ledger;
    use hearth_control::models::Usage;
    let w = world(vec![Reply::text("ready")], Duration::from_secs(30)).await;
    let id = w.start("create an accounting owner", json!({})).await;
    w.settled(&id).await;
    let client = w.h.db.connect().await;
    // Exercise the public accounting writer: providers can omit usage and old
    // ledger rows can contain zero pricing. Neither means a free request.
    let row = client
        .query_one(
            "SELECT id, team_id, machine_id, started_by FROM threads WHERE id = $1::text::uuid",
            &[&id],
        )
        .await
        .unwrap();
    let call_for = ledger::CallFor {
        thread: row.get(0),
        team: row.get(1),
        machine: row.get(2),
        user: row.get(3),
        purpose: "turn",
        model: "accounting-fixture",
        owner: "test-provider",
    };
    let pending = ledger::start(&client, call_for).await.unwrap();
    let failed = ledger::start(&client, call_for).await.unwrap();
    ledger::finish(
        &client,
        failed,
        ledger::Outcome::Error,
        None,
        Some("provider unavailable"),
    )
    .await
    .unwrap();
    let unpriced = ledger::start(&client, call_for).await.unwrap();
    let usage = Usage {
        input_tokens: Some(10),
        output_tokens: Some(2),
        cache_read_tokens: Some(0),
        cache_write_tokens: Some(0),
        total_tokens: 12,
        cost_micros: Some(0),
    };
    ledger::finish(&client, unpriced, ledger::Outcome::Ok, Some(&usage), None)
        .await
        .unwrap();
    let priced = ledger::start(&client, call_for).await.unwrap();
    ledger::finish(
        &client,
        priced,
        ledger::Outcome::Ok,
        Some(&Usage {
            cost_micros: Some(42),
            ..usage
        }),
        None,
    )
    .await
    .unwrap();
    let (status, data) = w
        .call(&w.alice, "GET", "/api/v1/usage?team=acme", None)
        .await;
    assert_eq!(status, StatusCode::OK, "{data}");
    let group = data["groups"]
        .as_array()
        .unwrap()
        .iter()
        .find(|g| g["model"] == "accounting-fixture")
        .expect("all accounting attempts are visible at the response snapshot");
    assert_eq!(group["requests"], 4);
    assert_eq!(group["unsettled"], 1);
    assert_eq!(group["usage_unknown"], 2);
    assert_eq!(group["failed"], 1);
    assert_eq!(group["usage_unknown_failed"], 1);
    assert_eq!(group["unpriced_measured"], 1);
    assert_eq!(group["input_tokens"], 20);
    assert_eq!(group["output_tokens"], 4);
    assert_eq!(group["known_cost_micros"], 42);
    assert_eq!(group["cost_unknown"], 3);
    let calls = data["calls"].as_array().unwrap();
    for id in [pending, failed, unpriced] {
        let call = calls.iter().find(|c| c["id"] == id).unwrap();
        assert!(
            call["cost_micros"].is_null(),
            "unknown price must not appear free: {call}"
        );
    }
    assert_eq!(
        calls.iter().find(|c| c["id"] == pending).unwrap()["outcome"],
        serde_json::Value::Null
    );
    assert_eq!(
        calls.iter().find(|c| c["id"] == failed).unwrap()["outcome"],
        "error"
    );
    assert_eq!(
        calls.iter().find(|c| c["id"] == failed).unwrap()["failure_reason"],
        "provider_error"
    );
    assert_eq!(
        calls.iter().find(|c| c["id"] == priced).unwrap()["cost_micros"],
        42
    );
    let as_of = data["as_of_unix"].as_i64().unwrap();
    assert_eq!(as_of - data["since_unix"].as_i64().unwrap(), 30 * 86400);
    assert!(data["quota"].is_null());
    assert!(data["team_budget"].is_null());
    assert!(
        data["cost_basis"]
            .as_str()
            .unwrap()
            .contains("Not a provider invoice")
    );
    let (_, bob) = w.call(&w.bob, "GET", "/api/v1/usage?team=acme", None).await;
    assert_eq!(
        bob["calls"],
        json!([]),
        "viewer access to a machine does not reveal another person's accounting"
    );
    let outsider = w.h.login("outsider").await;
    assert_eq!(
        w.call(&outsider, "GET", "/api/v1/usage?team=acme&scope=team", None)
            .await
            .0,
        StatusCode::FORBIDDEN
    );
    for path in [
        "/api/v1/usage?scope=team",
        "/api/v1/usage?days=367",
        "/api/v1/usage?before=0",
    ] {
        assert_eq!(
            w.call(&w.alice, "GET", path, None).await.0,
            StatusCode::BAD_REQUEST,
            "{path}"
        );
    }
}

#[tokio::test]
async fn bounded_progress_is_durable_and_replays_after_a_cursor() {
    let progress = json!({"phases":[{"id":"build","title":"Build","tasks":[{"id":"proof","text":"Prove the build","state":"in_progress","reason":null}]}]});
    let mut oversized = progress.clone();
    oversized["phases"][0]["tasks"][0]["text"] = json!("x".repeat(501));
    let mut forged = progress.clone();
    forged["phases"][0]["tasks"][0]["state"] = json!("verified");
    let mut duplicate = progress.clone();
    duplicate["phases"][0]["tasks"]
        .as_array_mut()
        .unwrap()
        .push(progress["phases"][0]["tasks"][0].clone());
    let w = world(
        vec![
            Reply::tool("large", "todo", oversized),
            Reply::tool("forged", "todo", forged),
            Reply::tool("duplicate", "todo", duplicate),
            Reply::tool("valid", "todo", progress.clone()),
            Reply::text("Work continues; proof is still pending"),
        ],
        Duration::from_secs(30),
    )
    .await;
    let id = w.start("Track the build", json!({})).await;
    assert_eq!(w.settled(&id).await["state"], "idle");
    let events = w.events(&id).await;
    let updates: Vec<_> = events
        .iter()
        .filter(|(kind, _)| kind == "todo.updated")
        .collect();
    assert_eq!(
        updates.len(),
        1,
        "invalid updates must leave no durable progress behind"
    );
    assert_eq!(updates[0].1["call_id"], "valid");
    assert_eq!(updates[0].1["source"], "agent_report");
    assert_eq!(updates[0].1["phases"], progress["phases"]);
    let client = w.h.db.connect().await;
    let seq: i64 = client.query_one("SELECT seq FROM thread_events WHERE thread_id = $1::text::uuid AND kind = 'todo.updated'", &[&id]).await.unwrap().get(0);
    // Reconnect through the public SSE endpoint; stop at the terminal event so
    // this test owns and completes its stream, without relying on timing.
    let read = |after| {
        let router = w.h.router.clone();
        let token = w.alice.clone();
        let uri = format!("/api/v1/threads/{id}/events?after={after}");
        async move {
            let response = router
                .oneshot(
                    Request::builder()
                        .uri(uri)
                        .header("authorization", format!("Bearer {token}"))
                        .body(Body::empty())
                        .unwrap(),
                )
                .await
                .unwrap();
            assert_eq!(response.status(), StatusCode::OK);
            let mut body = response.into_body();
            let mut buffer = String::new();
            let mut replay = Vec::new();
            loop {
                let frame = tokio::time::timeout(Duration::from_secs(5), body.frame())
                    .await
                    .expect("replay stalled")
                    .expect("replay ended before completion")
                    .unwrap();
                if let Ok(data) = frame.into_data() {
                    buffer.push_str(std::str::from_utf8(&data).unwrap());
                }
                while let Some(end) = buffer.find("\n\n") {
                    let block: String = buffer.drain(..end + 2).collect();
                    if !block.lines().any(|line| line == "event: event") {
                        continue;
                    }
                    let data = block
                        .lines()
                        .filter_map(|line| line.strip_prefix("data: "))
                        .collect::<String>();
                    let event: serde_json::Value = serde_json::from_str(&data).unwrap();
                    let done = event["kind"] == "turn.completed";
                    replay.push(event);
                    if done {
                        return replay;
                    }
                }
            }
        }
    };
    let replay = read(seq - 1).await;
    assert_eq!(
        replay
            .iter()
            .filter(|event| event["kind"] == "todo.updated")
            .count(),
        1
    );
    assert_eq!(replay[0]["seq"], seq);
    assert_eq!(replay[0]["payload"], updates[0].1);
    assert!(
        !read(seq)
            .await
            .iter()
            .any(|event| event["kind"] == "todo.updated"),
        "a consumed cursor must not replay the same update"
    );
}

#[tokio::test]
async fn a_worker_that_loses_its_lease_cannot_publish_progress() {
    let progress = json!({"phases":[{"id":"proof","title":"Proof","tasks":[{"id":"delivery","text":"Verify delivery","state":"done"}]}]});
    let slow = Reply::text("still working ".repeat(80))
        .and_tool("stale-progress", "todo", progress)
        .slow(30);
    let w = world(
        vec![slow, Reply::text("must not run")],
        Duration::from_secs(30),
    )
    .await;
    let id = w.start("Track delivery", json!({})).await;
    tokio::time::timeout(Duration::from_secs(5), async {
        while w.chat.requests().is_empty() {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("model never began the leased request");
    // Model a control-plane takeover while the old provider response is in
    // flight. The old task is joined before inspecting its durable effects.
    let client = w.h.db.connect().await;
    assert_eq!(client.execute(
        "UPDATE threads SET lease_owner = 'replacement-control', lease_expires_at = clock_timestamp() + interval '1 minute' WHERE id = $1::text::uuid",
        &[&id],
    ).await.unwrap(), 1);
    w.h.app.threads.idle_for_tests().await;
    let events = w.events(&id).await;
    assert!(
        !events.iter().any(|(kind, _)| kind == "todo.updated"),
        "the stale worker published progress after another owner took its lease"
    );
    assert!(
        !events.iter().any(|(kind, _)| kind == "turn.completed"),
        "the stale worker cannot complete the replacement owner's run"
    );
    assert_eq!(
        w.chat.requests().len(),
        1,
        "a stale worker must not start another model request"
    );
}

#[tokio::test]
async fn recovery_keeps_committed_progress_once_and_supplies_it_to_the_next_request() {
    let progress = json!({"phases":[{"id":"delivery","title":"Delivery","tasks":[{"id":"proof","text":"Prove artifact delivery","state":"blocked","reason":"Await remote builder"}]}]});
    let lease = Duration::from_millis(1500);
    let w = world(
        vec![
            Reply::tool("durable-progress", "todo", progress),
            Reply::text("unfinished answer ".repeat(100)).slow(100),
            Reply::text("The remote builder is still required").expecting("Await remote builder"),
        ],
        lease,
    )
    .await;
    let id = w.start("Record delivery progress", json!({})).await;
    tokio::time::timeout(Duration::from_secs(5), async {
        while w.chat.requests().len() < 2 {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("the request following committed progress never began");
    w.h.app.threads.crash_for_tests().await;
    let configs = vec![
        common::agent::model("chat", &w.chat),
        common::agent::model("small", &w.compressor),
    ];
    let next = common::agent::service(
        w.h.db.pool.clone(),
        &configs,
        lease,
        &w.key,
        &w.sshd,
        &w.deploys,
    );
    assert_eq!(
        next.recover().await.unwrap(),
        0,
        "an unexpired lease cannot be stolen"
    );
    tokio::time::sleep(lease + Duration::from_millis(300)).await;
    assert_eq!(next.recover().await.unwrap(), 1);
    next.idle_for_tests().await;
    assert_eq!(
        next.recover().await.unwrap(),
        0,
        "the recovered run is claimed once"
    );
    assert_eq!(
        w.chat.requests().len(),
        2,
        "the interrupted answer must not be reissued"
    );
    assert_eq!(w.events(&id).await.last().unwrap().0, "turn.failed");
    let (status, body) = w
        .call(
            &w.alice,
            "POST",
            &format!("/api/v1/threads/{id}/messages"),
            Some(json!({"text":"start new work after reviewing the interrupted answer"})),
        )
        .await;
    assert_eq!(status, axum::http::StatusCode::ACCEPTED, "{body}");
    w.settled(&id).await;
    let events = w.events(&id).await;
    let updates: Vec<_> = events
        .iter()
        .filter(|(kind, _)| kind == "todo.updated")
        .collect();
    assert_eq!(
        updates.len(),
        1,
        "a completed progress call must not be repeated by recovery"
    );
    assert_eq!(updates[0].1["call_id"], "durable-progress");
    assert_eq!(
        updates[0].1["phases"][0]["tasks"][0]["reason"],
        "Await remote builder"
    );
    assert_eq!(w.thread(&id).await["state"], "idle");
    assert_eq!(
        w.chat.remaining(),
        0,
        "the recovered request accepted durable task context"
    );
}

#[tokio::test]
async fn usage_snapshot_includes_attempts_started_in_the_current_subsecond() {
    use hearth_control::ledger;
    let w = world(vec![Reply::text("ready")], Duration::from_secs(30)).await;
    let id = w.start("create the usage owner", json!({})).await;
    w.settled(&id).await;
    let client = w.h.db.connect().await;
    let row = client
        .query_one(
            "SELECT id, team_id, machine_id, started_by FROM threads WHERE id = $1::text::uuid",
            &[&id],
        )
        .await
        .unwrap();
    let call_for = ledger::CallFor {
        thread: row.get(0),
        team: row.get(1),
        machine: row.get(2),
        user: row.get(3),
        purpose: "turn",
        model: "fresh-subsecond",
        owner: "test-provider",
    };
    // Position the public ledger write and HTTP read early in the same database
    // second. An integer-rounded snapshot excludes the fresh row in this window.
    // Confirm the window afterwards and retry scheduling misses, never silently
    // accepting a run that failed to exercise the regression.
    for _ in 0..5 {
        let now: f64 = client
            .query_one(
                "SELECT extract(epoch FROM clock_timestamp())::double precision",
                &[],
            )
            .await
            .unwrap()
            .get(0);
        let wait = if now.fract() > 0.15 {
            1.05 - now.fract()
        } else {
            (0.05 - now.fract()).max(0.0)
        };
        tokio::time::sleep(Duration::from_secs_f64(wait)).await;
        let start: f64 = client
            .query_one(
                "SELECT extract(epoch FROM clock_timestamp())::double precision",
                &[],
            )
            .await
            .unwrap()
            .get(0);
        let call = ledger::start(&client, call_for).await.unwrap();
        let (status, data) = w
            .call(&w.alice, "GET", "/api/v1/usage?team=acme", None)
            .await;
        let end: f64 = client
            .query_one(
                "SELECT extract(epoch FROM clock_timestamp())::double precision",
                &[],
            )
            .await
            .unwrap()
            .get(0);
        if start.floor() == end.floor() && start.fract() > 0.0 && end.fract() < 0.45 {
            assert_eq!(status, StatusCode::OK, "{data}");
            assert!(
                data["calls"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .any(|attempt| attempt["id"] == call),
                "a ledger attempt started before the request must be included even within the snapshot's current second: {data}"
            );
            return;
        }
    }
    panic!("could not obtain a bounded subsecond database/HTTP probe in five attempts");
}

#[cfg(feature = "synthetic-provider")]
#[tokio::test]
async fn usage_proves_paired_gateway_zero_without_calling_legacy_zero_or_partial_cost_known() {
    use hearth_control::gateway_accounting::{
        Admission, CallOutcome, FinalizationKind, GatewayAccounting,
    };
    use hearth_control::ledger;
    use hearth_control::models::Usage;
    use hearth_control::service::Control;
    use hearth_control::threads::ProviderSessions;
    use hearth_provider_registry::*;
    use std::collections::BTreeSet;
    use uuid::Uuid;
    let db = common::TestDb::new().await;
    let c = db.connect().await;
    let (team, person, host, machine, thread) = (
        Uuid::new_v4(),
        Uuid::new_v4(),
        Uuid::new_v4(),
        Uuid::new_v4(),
        Uuid::new_v4(),
    );
    c.execute("INSERT INTO users(id,oidc_issuer,oidc_subject,unix_name,unix_uid) VALUES($1,'test','usage-person','alice',2000)",&[&person]).await.unwrap();
    c.execute(
        "INSERT INTO teams(id,slug,name) VALUES($1,'usage-zero','Usage zero')",
        &[&team],
    )
    .await
    .unwrap();
    c.execute(
        "INSERT INTO team_members(team_id,user_id,role) VALUES($1,$2,'owner')",
        &[&team, &person],
    )
    .await
    .unwrap();
    c.execute("INSERT INTO hosts(id,name,ssh_user,ssh_address,ssh_port,ssh_host_key,region,arch) VALUES($1,'host','operator','localhost',22,'fixture','test','aarch64')",&[&host]).await.unwrap();
    c.execute("INSERT INTO machines(id,team_id,name,host_id,host_machine_name,image,vcpus,mem_mib,state) VALUES($1,$2,'dev',$3,'m-0123456789ab','ubuntu',1,512,'running')",&[&machine,&team,&host]).await.unwrap();
    c.execute(
        "INSERT INTO machine_grants(machine_id,user_id,role) VALUES($1,$2,'owner')",
        &[&machine, &person],
    )
    .await
    .unwrap();
    c.execute("INSERT INTO machine_accounts(machine_id,user_id,last_written_at) VALUES($1,$2,clock_timestamp())",&[&machine,&person]).await.unwrap();
    let registry = ProviderRegistry::synthetic_fixture();
    let binding = registry
        .resolve(&SelectionRequest {
            provider: Some(ProviderId::Synthetic),
            platform: Platform::LINUX_AARCH64,
            route: ModelRoute {
                id: "zero-cost-fixture".into(),
                api: ModelApi::OpenaiResponses,
                authorized: true,
            },
            authorized_providers: BTreeSet::from([ProviderId::Synthetic]),
            negotiated: Some(CapabilitySet::all()),
            policy: PolicySnapshot::new("usage-policy", CapabilitySet::all()).unwrap(),
            required: CapabilitySet::from([Capability::TextPrompt]),
        })
        .unwrap();
    let binding: serde_json::Value = serde_json::from_str(&binding.encode().unwrap()).unwrap();
    c.execute("INSERT INTO threads(id,team_id,machine_id,started_by,title,model,profile_digest,provider,provider_binding,workdir,state,lease_owner,lease_expires_at)
        VALUES($1,$2,$3,$4,'usage','zero-cost-fixture','fixture','synthetic',$5,'/home/alice/project','running','usage-tests',clock_timestamp()+interval '5 minutes')",
        &[&thread,&team,&machine,&person,&binding]).await.unwrap();
    c.execute(
        "INSERT INTO machine_event_counters(machine_id,seq) VALUES($1,1)",
        &[&machine],
    )
    .await
    .unwrap();
    c.execute("INSERT INTO thread_events(thread_id,seq,machine_id,machine_seq,actor_kind,actor_user,kind,payload)
        VALUES($1,1,$2,1,'user',$3,'user.message',$4)",&[&thread,&machine,&person,&json!({"text":"measure"})]).await.unwrap();
    c.execute(
        "UPDATE machine_event_counters SET seq=seq+1 WHERE machine_id=$1",
        &[&machine],
    )
    .await
    .unwrap();
    c.execute(
        "INSERT INTO thread_events(thread_id,seq,machine_id,machine_seq,actor_kind,kind,payload)
        VALUES($1,2,$2,2,'system','turn.started','{}')",
        &[&thread, &machine],
    )
    .await
    .unwrap();
    let sessions = ProviderSessions::new(
        db.pool.clone(),
        "usage-tests",
        registry,
        Duration::from_secs(30),
    )
    .unwrap();
    let lease = sessions.begin(thread).await.unwrap();
    let accounting = GatewayAccounting::new(db.pool.clone(), "usage-tests").unwrap();
    let who = common::user(person);
    accounting.set_limit(&who, team, None, 100).await.unwrap();
    accounting
        .set_limit(&who, team, Some(person), 100)
        .await
        .unwrap();
    let scope = accounting.authorize_scope(&lease, machine).await.unwrap();
    let reservation = match accounting
        .reserve(&scope, Uuid::new_v4(), 60, Duration::from_secs(30))
        .await
        .unwrap()
    {
        Admission::Reserved(reservation) => reservation,
        other => panic!("expected accounting reservation, got {other:?}"),
    };
    let complete = Usage {
        input_tokens: Some(10),
        output_tokens: Some(2),
        cache_read_tokens: Some(0),
        cache_write_tokens: Some(0),
        total_tokens: 12,
        cost_micros: Some(0),
    };
    let exact = accounting
        .settle(&reservation, CallOutcome::Ok, Some(complete))
        .await
        .unwrap();
    assert_eq!(
        (exact.kind, exact.charged_micros),
        (FinalizationKind::Exact, 0)
    );
    let call_for = ledger::CallFor {
        thread,
        team,
        machine,
        user: person,
        purpose: "turn",
        model: "zero-cost-fixture",
        owner: "legacy-control",
    };
    let legacy = ledger::start(&c, call_for).await.unwrap();
    ledger::finish(&c, legacy, ledger::Outcome::Ok, Some(&complete), None)
        .await
        .unwrap();
    let partial = ledger::start(&c, call_for).await.unwrap();
    ledger::finish(
        &c,
        partial,
        ledger::Outcome::Ok,
        Some(&Usage {
            output_tokens: None,
            total_tokens: 10,
            cost_micros: Some(25),
            ..complete
        }),
        None,
    )
    .await
    .unwrap();
    let control = Control::new(db.pool.clone(), common::FakeRpc::new());
    let usage = control
        .usage(&who, Some("usage-zero"), false, 30, None)
        .await
        .unwrap();
    let groups = usage["groups"].as_array().unwrap();
    let gateway = groups
        .iter()
        .find(|g| g["purpose"] == "gateway")
        .expect("measured gateway group");
    assert_eq!(
        gateway["known_cost_micros"], 0,
        "durably proven zero is a known amount, not absent pricing"
    );
    assert_eq!(gateway["cost_unknown"], 0);
    let history = groups
        .iter()
        .find(|g| g["purpose"] == "turn")
        .expect("legacy history group");
    assert!(history["known_cost_micros"].is_null());
    assert_eq!(
        history["cost_unknown"], 2,
        "legacy zero and partial priced measurements remain uncertain"
    );
    let calls = usage["calls"].as_array().unwrap();
    assert_eq!(
        calls
            .iter()
            .find(|c| c["id"] == reservation.model_call())
            .unwrap()["cost_micros"],
        0
    );
    for id in [legacy, partial] {
        assert!(
            calls.iter().find(|c| c["id"] == id).unwrap()["cost_micros"].is_null(),
            "uncertain history must not appear as a known charge"
        );
    }
}

#[tokio::test]
async fn dropped_tasks_keep_their_reason_and_added_tasks_stay_counted() {
    let first = json!({"phases":[{"id":"verify","title":"Verify","tasks":[
        {"id":"old","text":"Rerun the old smoke","state":"in_progress"}]}]});
    let replaced = json!({"phases":[{"id":"verify","title":"Verify","tasks":[
        {"id":"old","text":"Rerun the old smoke","state":"dropped","reason":"Replaced by the new smoke"},
        {"id":"new","text":"Run the new smoke","state":"in_progress","detail":"scripts/smoke-slice2.sh"}]}]});
    let mut unexplained = replaced.clone();
    unexplained["phases"][0]["tasks"][0]["reason"] = serde_json::Value::Null;
    let mut finished = replaced.clone();
    finished["phases"][0]["tasks"][1]["state"] = json!("done");
    let w = world(
        vec![
            Reply::tool("p1", "todo", first),
            Reply::tool("p2", "todo", replaced),
            Reply::tool("p3", "todo", unexplained),
            Reply::tool("p4", "todo", finished).expecting("need a reason"),
            Reply::text("Smoke replaced"),
        ],
        Duration::from_secs(30),
    )
    .await;
    let id = w.start("Replace the old smoke", json!({})).await;
    assert_eq!(w.settled(&id).await["state"], "idle");
    let events = w.events(&id).await;
    let progress: Vec<_> = events
        .iter()
        .filter(|(k, _)| k == "todo.updated")
        .map(|(_, p)| p)
        .collect();
    assert_eq!(progress.len(), 3, "a drop without a reason is refused");
    assert_eq!(
        progress[0]["added"],
        json!([]),
        "the first list is the baseline"
    );
    let old = &progress[1]["phases"][0]["tasks"][0];
    assert_eq!(old["state"], "dropped");
    assert_eq!(old["reason"], "Replaced by the new smoke");
    assert_eq!(
        progress[1]["phases"][0]["tasks"][1]["detail"],
        "scripts/smoke-slice2.sh"
    );
    assert_eq!(progress[1]["added"], json!(["new"]));
    assert_eq!(
        progress[2]["added"],
        json!(["new"]),
        "a task stays added after a later list repeats it"
    );
}

#[tokio::test]
async fn usage_exposes_safe_failure_reasons_without_provider_error_bodies() {
    use hearth_control::ledger;
    let w = world(vec![Reply::text("ready")], Duration::from_secs(30)).await;
    let id = w.start("create an accounting owner", json!({})).await;
    w.settled(&id).await;
    let client = w.h.db.connect().await;
    let row = client
        .query_one(
            "SELECT id,team_id,machine_id,started_by FROM threads WHERE id=$1::text::uuid",
            &[&id],
        )
        .await
        .unwrap();
    let call_for = ledger::CallFor {
        thread: row.get(0),
        team: row.get(1),
        machine: row.get(2),
        user: row.get(3),
        purpose: "turn",
        model: "failure-fixture",
        owner: "test-provider",
    };
    let mut expected = Vec::new();
    for (error, reason) in [
        (
            "provider stream error: The ChatGPT user has reached their Subscription Sharing usage limit. test-only-private-upstream-detail",
            "plan_limit",
        ),
        (
            "provider accepted the request but the response was unreadable: test-only-private-upstream-detail",
            "invalid_response",
        ),
        (
            "provider accepted the request but the response stream was invalid: test-only-private-upstream-detail",
            "invalid_stream",
        ),
        (
            "provider unavailable: test-only-private-upstream-detail",
            "provider_error",
        ),
    ] {
        let call = ledger::start(&client, call_for).await.unwrap();
        ledger::finish(&client, call, ledger::Outcome::Error, None, Some(error))
            .await
            .unwrap();
        expected.push((call, reason));
    }
    let cancelled = ledger::start(&client, call_for).await.unwrap();
    ledger::finish(&client, cancelled, ledger::Outcome::Cancelled, None, None)
        .await
        .unwrap();
    expected.push((cancelled, "cancelled"));
    let (status, data) = w
        .call(&w.alice, "GET", "/api/v1/usage?team=acme", None)
        .await;
    assert_eq!(status, StatusCode::OK, "{data}");
    let calls = data["calls"].as_array().unwrap();
    for (id, reason) in expected {
        let call = calls.iter().find(|call| call["id"] == id).unwrap();
        assert_eq!(call["failure_reason"], reason, "safe reason for call {id}");
        assert!(
            call.get("error").is_none(),
            "raw provider error must stay private"
        );
    }
    assert!(
        !data
            .to_string()
            .contains("test-only-private-upstream-detail")
    );
}

#[tokio::test]
async fn progress_task_text_rejects_line_breaks_before_journaling() {
    let progress = |text: &str| json!({"phases":[{"id":"build","title":"Build","tasks":[{"id":"proof","text":text,"state":"pending"}]}]});
    let w = world(
        vec![
            Reply::tool("lf", "todo", progress("first\nsecond")),
            Reply::tool("cr", "todo", progress("first\rsecond")),
            Reply::tool("separator", "todo", progress("first\u{2028}second")),
            Reply::tool("valid", "todo", progress("One line")),
            Reply::text("done"),
        ],
        Duration::from_secs(30),
    )
    .await;
    let id = w.start("track progress", json!({})).await;
    w.settled(&id).await;
    let updates: Vec<_> = w
        .events(&id)
        .await
        .into_iter()
        .filter(|(kind, _)| kind == "todo.updated")
        .collect();
    assert_eq!(
        updates.len(),
        1,
        "multiline updates must not be journaled: {updates:?}"
    );
    assert_eq!(updates[0].1["call_id"], "valid");
    let results = w.results(&id).await;
    for call in ["lf", "cr", "separator"] {
        let result = results.iter().find(|r| r["call_id"] == call).unwrap();
        assert_eq!(result["is_error"], true, "{call} must be rejected");
    }
}
