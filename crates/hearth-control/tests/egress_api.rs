//! `GET .../machines/{machine}/egress`: who may see a machine's outbound list,
//! and what the query asks for. Real HTTP, real PostgreSQL.
mod common;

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
