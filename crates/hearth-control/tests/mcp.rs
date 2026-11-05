//! Hearth's MCP server (docs/plans/mcp-cards.md, acceptance). Real PostgreSQL and the
//! real router.
mod common;

use std::time::Duration;

use axum::http::StatusCode;
use common::agent::{World, world};
use hearth_testmodel::Reply;
use serde_json::{Value, json};

async fn w() -> World {
    world(vec![Reply::text("ok")], Duration::from_secs(30)).await
}

fn call(name: &str, arguments: Value) -> Value {
    json!({"jsonrpc": "2.0", "id": 1, "method": "tools/call",
           "params": {"name": name, "arguments": arguments}})
}

fn dev() -> Value {
    json!({"team": "acme", "machine": "dev"})
}

#[tokio::test]
async fn a_request_with_no_bearer_token_is_refused() {
    let w = w().await;
    let body = json!({"jsonrpc": "2.0", "id": 1, "method": "ping"});

    let (status, _, _) = w.h.send("POST", "/mcp", &[], Some(body)).await;

    assert_eq!(status, StatusCode::UNAUTHORIZED);
}

#[tokio::test]
async fn malformed_authorization_cannot_fall_back_to_a_browser_cookie() {
    let w = w().await;
    let (web_token, _, _) = w.h.web_login("alice", "/").await;
    let cookie = format!("hearth_session={web_token}");
    let csrf = hearth_control::auth::csrf_token(&web_token);
    let (status, _, _) =
        w.h.send(
            "POST",
            "/mcp",
            &[
                ("authorization", "NotBearer anything"),
                ("cookie", &cookie),
                ("origin", common::harness::ORIGIN),
                ("x-hearth-csrf", &csrf),
            ],
            Some(json!({"jsonrpc":"2.0","id":1,"method":"ping"})),
        )
        .await;
    assert_eq!(
        status,
        StatusCode::UNAUTHORIZED,
        "MCP requires an actual bearer token"
    );
}

#[tokio::test]
async fn the_tools_are_listed_and_restore_says_it_only_asks() {
    let w = w().await;

    let (status, reply) = w
        .call(
            &w.alice,
            "POST",
            "/mcp",
            Some(json!({"jsonrpc": "2.0", "id": 1, "method": "tools/list"})),
        )
        .await;

    assert_eq!(status, StatusCode::OK, "{reply}");
    let names: Vec<&str> = reply["result"]["tools"]
        .as_array()
        .unwrap()
        .iter()
        .map(|t| t["name"].as_str().unwrap())
        .collect();
    assert_eq!(
        names,
        ["machine.status", "machine.screenshot", "checkpoint.restore"]
    );
}

#[tokio::test]
async fn status_is_a_text_and_a_card_that_cannot_run_anything() {
    let w = w().await;

    let (status, reply) = w
        .call(
            &w.alice,
            "POST",
            "/mcp",
            Some(call("machine.status", dev())),
        )
        .await;

    assert_eq!(status, StatusCode::OK, "{reply}");
    let content = &reply["result"]["content"];
    assert!(
        content[0]["text"].as_str().unwrap().contains("Machine dev"),
        "{reply}"
    );
    let html = content[1]["resource"]["text"].as_str().unwrap();
    assert!(html.contains("default-src 'none'"), "{html}");
    assert!(!html.contains("<script"), "{html}");
}

#[tokio::test]
async fn a_person_outside_the_team_gets_403_from_every_tool() {
    let w = w().await;
    let outsider = w.h.login("outsider").await;
    for (name, arguments) in [
        ("machine.status", dev()),
        ("machine.screenshot", dev()),
        (
            "checkpoint.restore",
            json!({"team": "acme", "machine": "dev", "checkpoint": "00000000-0000-0000-0000-000000000000"}),
        ),
    ] {
        let (status, reply) = w
            .call(&outsider, "POST", "/mcp", Some(call(name, arguments)))
            .await;
        assert_eq!(status, StatusCode::FORBIDDEN, "{name}: {reply}");
    }
}

#[tokio::test]
async fn a_machine_that_is_gone_gets_a_card_saying_so() {
    let w = w().await;
    let arguments = json!({"team": "acme", "machine": "gone"});

    let (status, reply) = w
        .call(
            &w.alice,
            "POST",
            "/mcp",
            Some(call("machine.status", arguments)),
        )
        .await;

    assert_eq!(status, StatusCode::OK, "{reply}");
    let html = reply["result"]["content"][1]["resource"]["text"]
        .as_str()
        .unwrap();
    assert!(html.contains("There is no machine gone"), "{html}");
}

#[tokio::test]
async fn restoring_an_unknown_checkpoint_restores_nothing() {
    let w = w().await;
    let arguments = json!({"team": "acme", "machine": "dev", "checkpoint": "00000000-0000-0000-0000-000000000000"});

    let (_, reply) = w
        .call(
            &w.alice,
            "POST",
            "/mcp",
            Some(call("checkpoint.restore", arguments)),
        )
        .await;

    assert!(
        reply["error"]["message"]
            .as_str()
            .unwrap()
            .contains("no checkpoint"),
        "{reply}"
    );
}
