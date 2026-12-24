//! `GET .../machines/{machine}/egress`: who may see a machine's outbound list,
//! and what the query asks for. Real HTTP, real PostgreSQL.
use crate::common;

use std::time::Duration;

use axum::http::StatusCode;
use common::agent::world;
use uuid::Uuid;

const PATH: &str = "/api/v1/teams/acme/machines/dev/egress";

#[tokio::test]
async fn those_who_may_view_the_machine_see_refusals_unless_they_ask_for_everything() {
    let w = world(vec![], Duration::from_secs(60)).await;
    let client = w.h.db.connect().await;
    let machine: Uuid = client
        .query_one("SELECT id FROM machines WHERE name = 'dev'", &[])
        .await
        .unwrap()
        .get(0);
    let host: Uuid = client
        .query_one("SELECT host_id FROM machines WHERE name = 'dev'", &[])
        .await
        .unwrap()
        .get(0);
    for (offset, name, denied) in [
        (0_i64, "ok.example", None),
        (100, "refused.example", Some("allowlist")),
    ] {
        client
            .execute(
                "INSERT INTO egress_requests (host_id, slot, machine_id, at, kind, method, host,
                     port, status, bytes_up, bytes_down, ms, denied_reason, file_identity, byte_offset)
                 VALUES ($1, 7, $2, clock_timestamp(), 'request', 'CONNECT', $3,
                     443, 200, 1, 2, 3, $4, 'id', $5)",
                &[&host, &machine, &name, &denied, &offset],
            )
            .await
            .unwrap();
    }

    let (status, body, _) = w.h.call("GET", PATH, Some(&w.bob), None).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let requests = body["requests"].as_array().unwrap();
    assert_eq!(requests.len(), 1, "{body}");
    assert_eq!(requests[0]["host"], "refused.example");
    assert_eq!(requests[0]["denied"], "allowlist");

    let (_, body, _) =
        w.h.call("GET", &format!("{PATH}?all=true"), Some(&w.bob), None)
            .await;
    assert_eq!(body["requests"].as_array().unwrap().len(), 2, "{body}");

    let (_, body, _) =
        w.h.call(
            "GET",
            &format!("{PATH}?all=true&limit=1"),
            Some(&w.bob),
            None,
        )
        .await;
    assert_eq!(body["requests"].as_array().unwrap().len(), 1, "{body}");

    let stranger = w.h.login("stranger").await;
    let (status, body, _) = w.h.call("GET", PATH, Some(&stranger), None).await;
    assert!(
        status == StatusCode::FORBIDDEN || status == StatusCode::NOT_FOUND,
        "someone with no access to the machine got {status}: {body}"
    );
    let (status, _, _) = w.h.call("GET", PATH, None, None).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
}

#[tokio::test]
async fn a_member_asks_and_only_an_instance_admin_decides_over_http() {
    let w = world(vec![], Duration::from_secs(60)).await;
    let client = w.h.db.connect().await;
    let row = client
        .query_one("SELECT id, host_id FROM machines WHERE name = 'dev'", &[])
        .await
        .unwrap();
    let (machine, host): (Uuid, Uuid) = (row.get(0), row.get(1));
    client
        .execute(
            "INSERT INTO egress_requests (host_id, slot, machine_id, at, kind, method, host, port,
                 status, bytes_up, bytes_down, ms, denied_reason, file_identity, byte_offset)
             VALUES ($1, 7, $2, clock_timestamp(), 'request', 'CONNECT', 'api.example.com', 443,
                 403, 0, 0, 0, 'allowlist', 'id', 0)",
            &[&host, &machine],
        )
        .await
        .unwrap();
    let ask = serde_json::json!({"name": "api.example.com"});
    let asks = format!("{PATH}/allow-requests");

    let stranger = w.h.login("stranger").await;
    let (status, body, _) =
        w.h.call("POST", &asks, Some(&stranger), Some(ask.clone()))
            .await;
    assert!(
        status == StatusCode::FORBIDDEN || status == StatusCode::NOT_FOUND,
        "{status}: {body}"
    );

    let (status, asked, _) = w.h.call("POST", &asks, Some(&w.bob), Some(ask)).await;
    assert_eq!(status, StatusCode::CREATED, "{asked}");
    assert_eq!(asked["state"], "pending");
    let (_, listed, _) = w.h.call("GET", PATH, Some(&w.bob), None).await;
    assert_eq!(
        listed["allow_states"]["api.example.com"], "pending",
        "{listed}"
    );

    let decision = format!(
        "/api/v1/egress/allow-requests/{}",
        asked["id"].as_str().unwrap()
    );
    let yes = serde_json::json!({"allow": true});
    for not_admin in [&w.alice, &w.bob] {
        let (status, body, _) =
            w.h.call("POST", &decision, Some(not_admin), Some(yes.clone()))
                .await;
        assert_eq!(status, StatusCode::FORBIDDEN, "{body}");
        let (status, body, _) =
            w.h.call(
                "GET",
                "/api/v1/egress/allow-requests",
                Some(not_admin),
                None,
            )
            .await;
        assert_eq!(status, StatusCode::FORBIDDEN, "{body}");
    }

    let (status, page, _) =
        w.h.call("GET", "/api/v1/egress/allow-requests", Some(&w.admin), None)
            .await;
    assert_eq!(status, StatusCode::OK, "{page}");
    assert_eq!(page["pending"][0]["name"], "api.example.com", "{page}");

    let (status, decided, _) = w.h.call("POST", &decision, Some(&w.admin), Some(yes)).await;
    assert_eq!(status, StatusCode::OK, "{decided}");
    assert_eq!(decided["state"], "allowed");

    let remove = format!("/api/v1/egress/hosts/{host}/allowed/api.example.com");
    let (status, body, _) = w.h.call("DELETE", &remove, Some(&w.alice), None).await;
    assert_eq!(status, StatusCode::FORBIDDEN, "{body}");
    let (status, removed, _) = w.h.call("DELETE", &remove, Some(&w.admin), None).await;
    assert_eq!(status, StatusCode::OK, "{removed}");
    assert_eq!(removed["state"], "removed");
}
