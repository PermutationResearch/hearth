//! Configuration reload through the served API, real journal, and model/tool
//! boundaries. Reload is a same-model successor, never an in-place mutation.
use crate::common;

use axum::http::StatusCode;
use common::agent::{World, world, world_integrated};
use hearth_control::threads::ReloadConfiguration;
use hearth_testmodel::Reply;
use serde_json::{Value, json};
use std::sync::atomic::Ordering;
use std::time::Duration;

const LEASE: Duration = Duration::from_secs(30);

async fn reload(w: &World, token: &str, id: &str, body: Value) -> (StatusCode, Value) {
    w.call(
        token,
        "POST",
        &format!("/api/v1/threads/{id}/configuration/reload"),
        Some(body),
    )
    .await
}

async fn count(w: &World) -> i64 {
    w.h.db
        .connect()
        .await
        .query_one("SELECT count(*) FROM threads", &[])
        .await
        .unwrap()
        .get(0)
}

#[tokio::test]
async fn reload_refreshes_private_prompt_fragments_and_journals_a_new_version() {
    let w = world(
        vec![
            Reply::text("remembered 42"),
            Reply::text("refreshed"),
            Reply::text("original"),
        ],
        LEASE,
    )
    .await;
    let id = w
        .start("remember this number", json!({"token_budget": 50_000}))
        .await;
    let before = w.settled(&id).await;
    let note = "Use short answers after this reload.";
    assert_eq!(
        w.call(
            &w.alice,
            "POST",
            "/api/v1/me/notes",
            Some(json!({"text": note}))
        )
        .await
        .0,
        StatusCode::CREATED
    );
    let (status, next) = reload(
        &w,
        &w.alice,
        &id,
        json!({"message": "continue with the current notes"}),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{next}");
    let sid = next["id"].as_str().unwrap();
    let after = w.settled(sid).await;
    assert_eq!(after["state"], "idle", "{after}");
    assert_ne!(next["id"], before["id"]);
    for field in [
        "model",
        "provider_binding",
        "started_by",
        "machine_id",
        "mode",
        "workdir",
        "verify",
    ] {
        assert_eq!(after[field], before[field], "reload preserves {field}");
    }
    assert_eq!(after["predecessor_thread_id"], before["id"]);
    assert!(
        after["token_budget"].is_null(),
        "reload shares its predecessor's budget"
    );
    assert_eq!(after["configuration"]["version"], next["id"]);
    assert_ne!(
        after["configuration"]["sha256"],
        before["configuration"]["sha256"]
    );
    let requests = w.chat.requests();
    let prompt = requests[1].body["messages"].to_string();
    assert!(
        prompt.contains(note),
        "reloaded prompt must include accepted fragments"
    );
    assert!(
        prompt.contains("remembered 42"),
        "reload must retain OptChat history"
    );
    assert!(!requests[0].body["messages"].to_string().contains(note));
    let events = w.events(sid).await;
    assert_eq!(events[0].1["configuration_reload"], true);
    assert_eq!(events[0].1["configuration"], after["configuration"]);
    assert!(
        !events[0].1.to_string().contains(note),
        "configuration metadata must not disclose private fragments"
    );
    let old = w.events(&id).await;
    let transfer = old
        .iter()
        .find(|(kind, _)| kind == "thread.succeeded")
        .unwrap();
    assert_eq!(transfer.1["configuration_version"], next["id"]);
    assert_eq!(
        transfer.1["configuration_sha256"],
        after["configuration"]["sha256"]
    );
    assert_eq!(
        w.thread(&id).await["configuration"],
        before["configuration"]
    );
    assert_eq!(
        w.call(
            &w.alice,
            "POST",
            &format!("/api/v1/threads/{id}/messages"),
            Some(json!({"text": "resume original"}))
        )
        .await
        .0,
        StatusCode::ACCEPTED
    );
    w.settled(&id).await;
    assert!(
        !w.chat.requests()[2].body["messages"]
            .to_string()
            .contains(note),
        "predecessor must retain its prompt"
    );
}

#[tokio::test]
async fn disabled_tools_are_not_offered_or_executed_and_the_selection_is_inherited() {
    let w = world(
        vec![
            Reply::text("ready"),
            Reply::tool("forged", "deploy", json!({"env": "prod"})),
            Reply::text("refused"),
            Reply::text("still restricted"),
        ],
        LEASE,
    )
    .await;
    let id = w.start("begin", json!({"mode": "auto"})).await;
    w.settled(&id).await;
    let (status, next) = reload(
        &w,
        &w.alice,
        &id,
        json!({"message": "read only", "tools": ["read_file", "read_file"]}),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{next}");
    let sid = next["id"].as_str().unwrap();
    assert_eq!(w.settled(sid).await["state"], "idle");
    let tools = w.chat.requests()[1].body["tools"].clone();
    assert_eq!(
        tools.as_array().unwrap().len(),
        1,
        "disabled tools must not be offered"
    );
    assert_eq!(tools[0]["function"]["name"], "read_file");
    assert_eq!(
        w.deploys.load(Ordering::SeqCst),
        0,
        "disabled tool must never execute"
    );
    let events = w.events(sid).await;
    assert!(
        events.iter().any(|(kind, p)| kind == "tool.result"
            && p.to_string().contains("There is no tool called deploy")),
        "forged disabled call must fail: {events:?}"
    );
    let (status, inherited) = reload(
        &w,
        &w.alice,
        sid,
        json!({"message": "retain this selection"}),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{inherited}");
    w.settled(inherited["id"].as_str().unwrap()).await;
    assert_eq!(inherited["configuration"]["tools"], json!(["read_file"]));
}

#[tokio::test]
async fn reload_requires_the_starter_and_refuses_open_turns_or_unknown_configuration() {
    let w = world(
        vec![
            Reply::tool("pending", "deploy", json!({"env": "prod"})),
            Reply::text("denied"),
        ],
        LEASE,
    )
    .await;
    let id = w.start("begin", json!({})).await;
    assert_eq!(w.settled(&id).await["state"], "waiting_approval");
    let (status, body) = reload(&w, &w.alice, &id, json!({"message": "reload"})).await;
    assert_eq!(status, StatusCode::CONFLICT, "{body}");
    assert_eq!(
        w.decide(&w.alice, &id, "pending", "deny").await,
        StatusCode::ACCEPTED
    );
    w.settled(&id).await;
    w.grant("bob", "editor").await;
    for token in [&w.bob, &w.carol] {
        assert_eq!(
            reload(&w, token, &id, json!({"message": "reload"})).await.0,
            StatusCode::FORBIDDEN
        );
    }
    let (status, body) = reload(
        &w,
        &w.alice,
        &id,
        json!({"message": "reload", "tools": ["supervisor_restart"]}),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    assert_eq!(
        reload(
            &w,
            &w.alice,
            &id,
            json!({"message": "reload", "binary": "/tmp/new-control"})
        )
        .await
        .0,
        StatusCode::UNPROCESSABLE_ENTITY
    );
    assert_eq!(
        count(&w).await,
        1,
        "a refused reload must not create a successor"
    );
}

#[tokio::test]
async fn an_empty_tool_selection_survives_a_model_successor() {
    let w = world(vec![Reply::text("ready"), Reply::text("no tools")], LEASE).await;
    let id = w.start("begin", json!({})).await;
    w.settled(&id).await;
    let (status, next) = reload(
        &w,
        &w.alice,
        &id,
        json!({"message": "disable tools", "tools": []}),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{next}");
    let sid = next["id"].as_str().unwrap();
    w.settled(sid).await;
    let (status, switched) = w
        .call(
            &w.alice,
            "POST",
            &format!("/api/v1/threads/{sid}/successor"),
            Some(json!({"message": "continue", "model": "small"})),
        )
        .await;
    assert_eq!(status, StatusCode::CREATED, "{switched}");
    w.settled(switched["id"].as_str().unwrap()).await;
    assert_eq!(
        switched["configuration"]["tools"],
        json!([]),
        "model switching must preserve disabled tools"
    );
    assert!(
        w.compressor.requests().iter().all(|r| r
            .body
            .get("tools")
            .is_none_or(|tools| tools.as_array().unwrap().is_empty())),
        "successor must offer no tools"
    );
}

#[tokio::test]
async fn a_new_runner_reads_the_recorded_tool_selection() {
    let w = world(
        vec![
            Reply::text("ready"),
            Reply::text("restricted"),
            Reply::text("after restart"),
        ],
        LEASE,
    )
    .await;
    let id = w.start("begin", json!({})).await;
    w.settled(&id).await;
    let (status, next) = reload(
        &w,
        &w.alice,
        &id,
        json!({"message": "restrict", "tools": ["date"]}),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{next}");
    let sid = next["id"].as_str().unwrap();
    w.settled(sid).await;
    let runner = common::agent::service(
        w.h.db.pool.clone(),
        &[
            common::agent::model("chat", &w.chat),
            common::agent::model("small", &w.compressor),
        ],
        LEASE,
        &w.key,
        &w.sshd,
        &w.deploys,
    );
    let person: uuid::Uuid =
        w.h.db
            .connect()
            .await
            .query_one("SELECT id FROM users WHERE oidc_subject='alice'", &[])
            .await
            .unwrap()
            .get(0);
    runner
        .message(
            &w.h.app.control,
            &hearth_control::principal::Principal::User {
                id: person,
                instance_admin: false,
                via: hearth_control::principal::Via::Internal,
            },
            sid.parse().unwrap(),
            "continue after restart",
        )
        .await
        .unwrap();
    runner.idle_for_tests().await;
    let requests = w.chat.requests();
    let tools = requests.last().unwrap().body["tools"].as_array().unwrap();
    assert_eq!(
        tools.len(),
        1,
        "a new runner must load the pinned selection from the journal"
    );
    assert_eq!(tools[0]["function"]["name"], "date");
    assert_eq!(w.thread(sid).await["configuration"], next["configuration"]);
}

#[tokio::test]
async fn an_inherited_selection_drops_a_tool_the_operator_turned_off() {
    let w = world_integrated(vec![Reply::text("ready"), Reply::text("reloaded")], LEASE).await;
    let id = w.start("begin", json!({})).await;
    w.settled(&id).await;
    assert!(
        w.thread(&id).await["configuration"]["tools"]
            .as_array()
            .unwrap()
            .iter()
            .any(|name| name == "integration_run"),
        "the thread was started while a factory was configured"
    );
    // The operator then removes `[tools] integration_factory`.
    let runner = common::agent::service(
        w.h.db.pool.clone(),
        &[
            common::agent::model("chat", &w.chat),
            common::agent::model("small", &w.compressor),
        ],
        LEASE,
        &w.key,
        &w.sshd,
        &w.deploys,
    );
    let person: uuid::Uuid =
        w.h.db
            .connect()
            .await
            .query_one("SELECT id FROM users WHERE oidc_subject='alice'", &[])
            .await
            .unwrap()
            .get(0);
    let next = runner
        .reload_configuration(
            &w.h.app.control,
            &hearth_control::principal::Principal::User {
                id: person,
                instance_admin: false,
                via: hearth_control::principal::Via::Internal,
            },
            id.parse().unwrap(),
            ReloadConfiguration {
                message: "carry on".into(),
                tools: None,
                turn_id: None,
            },
        )
        .await
        .expect("a successor keeps the tools that are still offered");
    runner.idle_for_tests().await;
    let tools = next.configuration.as_ref().unwrap()["tools"].to_string();
    assert!(tools.contains("\"read_file\""), "{tools}");
    assert!(!tools.contains("integration_run"), "{tools}");
    let offered = w.chat.requests().last().unwrap().body["tools"].to_string();
    assert!(!offered.contains("integration_run"), "{offered}");
}

#[tokio::test]
async fn a_child_inherits_its_parents_selected_tools() {
    let w = world(
        vec![
            Reply::text("ready"),
            Reply::tool(
                "spawn",
                "spawn_agent",
                json!({"task": "child task", "wait": true}),
            ),
            Reply::text("child completed"),
            Reply::text("parent completed"),
        ],
        LEASE,
    )
    .await;
    let id = w.start("begin", json!({"mode": "auto"})).await;
    w.settled(&id).await;
    let (status, next) = reload(
        &w,
        &w.alice,
        &id,
        json!({"message": "delegate", "tools": ["date", "spawn_agent"]}),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{next}");
    let sid = next["id"].as_str().unwrap();
    assert_eq!(w.settled(sid).await["state"], "idle");
    let requests = w.chat.requests();
    let child = requests
        .iter()
        .find(|r| {
            r.body["messages"].to_string().contains("child task")
                && !r.body["messages"].to_string().contains("delegate")
        })
        .expect("child model request");
    let tools = child.body["tools"].as_array().unwrap();
    assert_eq!(tools.len(), 2, "child must inherit the selected tools");
    assert!(
        tools
            .iter()
            .all(|t| ["date", "spawn_agent"].contains(&t["function"]["name"].as_str().unwrap()))
    );
}
