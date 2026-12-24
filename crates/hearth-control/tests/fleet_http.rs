use crate::common;
use axum::http::StatusCode;
use common::agent::world;
use hearth_testmodel::Reply;
use serde_json::json;
use std::time::Duration;

#[tokio::test]
async fn fleet_routes_apply_machine_and_initiator_authority() {
    let w = world(vec![Reply::text("ready")], Duration::from_secs(30)).await;
    let coordinator = w.start("coordinate", json!({})).await;
    w.settled(&coordinator).await;
    let body = json!({"coordinator":coordinator,"repo":"/home/alice/repo","target_ref":"refs/heads/main","verify":["cargo test"],"max_parallel":2,"max_attempts":2,"timeout_secs":60});
    let (status, run) = w
        .call(&w.alice, "POST", "/api/v1/fleets", Some(body.clone()))
        .await;
    assert_eq!(status, StatusCode::CREATED, "{run}");
    let id = run["id"].as_str().unwrap();
    let (status, view) = w
        .call(&w.bob, "GET", &format!("/api/v1/fleets/{id}"), None)
        .await;
    assert_eq!(status, StatusCode::OK, "{view}");
    let (status, _) = w
        .call(&w.bob, "POST", &format!("/api/v1/fleets/{id}/cancel"), None)
        .await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    let (status, list) = w
        .call(
            &w.alice,
            "GET",
            &format!("/api/v1/threads/{coordinator}/fleets"),
            None,
        )
        .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(list.as_array().unwrap().len(), 1);
    let stranger = w.h.login("mallory").await;
    let (status, _) = w
        .call(&stranger, "GET", &format!("/api/v1/fleets/{id}"), None)
        .await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    let (status, cancelled) = w
        .call(
            &w.alice,
            "POST",
            &format!("/api/v1/fleets/{id}/cancel"),
            None,
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{cancelled}");
    assert_eq!(cancelled["state"], "cancelled");
}

#[tokio::test]
async fn retention_route_requires_the_initiators_explicit_discard_decision() {
    use hearth_control::fleet::store::FleetStore;
    use hearth_control::tasks::{self, Actor, NewTask, Scope};
    use uuid::Uuid;
    let w = world(vec![Reply::text("ready")], Duration::from_secs(30)).await;
    let coordinator = w.start("coordinate", json!({})).await;
    w.settled(&coordinator).await;
    let body = json!({"coordinator":coordinator,"repo":"/home/alice/repo","target_ref":"refs/heads/main","verify":["true"],"max_parallel":2,"max_attempts":2,"timeout_secs":60});
    let (status, run) = w.call(&w.alice, "POST", "/api/v1/fleets", Some(body)).await;
    assert_eq!(status, StatusCode::CREATED, "{run}");
    let id: Uuid = run["id"].as_str().unwrap().parse().unwrap();
    let coordinator: Uuid = coordinator.parse().unwrap();
    let mut c = w.h.db.pool.get().await.unwrap();
    let tx = c.transaction().await.unwrap();
    let row = tx
        .query_one(
            "SELECT team_id,machine_id,started_by FROM threads WHERE id=$1",
            &[&coordinator],
        )
        .await
        .unwrap();
    let scope = Scope {
        team: row.get(0),
        machine: row.get(1),
    };
    let user: Uuid = row.get(2);
    let task = tasks::add(
        &tx,
        scope,
        Actor::Person(user),
        NewTask {
            title: "retained",
            detail: "",
            blocked_by: &[],
            parent: None,
        },
    )
    .await
    .unwrap();
    tx.commit().await.unwrap();
    drop(c);
    let store = FleetStore::new(w.h.db.pool.clone());
    let who = hearth_control::principal::Principal::User {
        id: user,
        instance_admin: false,
        via: hearth_control::principal::Via::Internal,
    };
    store
        .enqueue(&who, id, task, vec!["src/a".into()])
        .await
        .unwrap();
    let attempt = store
        .claim_next(id, Uuid::new_v4(), 30)
        .await
        .unwrap()
        .unwrap();
    store
        .reserve_environment(&attempt, "heartbox", "retained-http-worker")
        .await
        .unwrap();
    store
        .environment_ready(&attempt, "job", "retained-http-resource", &"a".repeat(40))
        .await
        .unwrap();
    store
        .mark_uncertain(&attempt, "fixture interrupted work")
        .await
        .unwrap();
    store
        .observe_stopped(&attempt, "retained-http-resource")
        .await
        .unwrap();
    let path = format!("/api/v1/fleets/{id}/attempts/{}/retention", attempt.id);
    let request =
        json!({"resource":"retained-http-resource","retain_hours":24,"acknowledge_discard":true});
    let (status, _) = w.call(&w.bob, "POST", &path, Some(request.clone())).await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    let mut no_consent = request.clone();
    no_consent["acknowledge_discard"] = json!(false);
    let (status, _) = w.call(&w.alice, "POST", &path, Some(no_consent)).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    let (status, view) = w.call(&w.alice, "POST", &path, Some(request)).await;
    assert_eq!(status, StatusCode::OK, "{view}");
    let decision = &view["items"][0]["attempts"][0]["retention"];
    assert_eq!(decision["resource_id"], "retained-http-resource");
    assert_eq!(decision["retain_hours"], 24);
    assert!(
        decision["receipt"].is_null(),
        "authorization is not durable collection or deletion"
    );
    assert!(
        store.begin_destroy(&attempt).await.is_err(),
        "deadline and durable diagnostic receipt still gate deletion"
    );
    w.h.app.threads.crash_for_tests().await;
}
