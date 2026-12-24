//! A17: endpoints addressed by email must not tell someone without rights on
//! the team or machine whether an address belongs to a Hearth user. They
//! authorize first, then resolve the email. Real routes and PostgreSQL.
use crate::common;

use std::time::Duration;

use axum::http::StatusCode;
use common::agent::world;
use serde_json::json;

#[tokio::test]
async fn people_without_rights_learn_nothing_about_who_is_registered() {
    let w = world(vec![], Duration::from_secs(30)).await;
    // bob is a plain member with a viewer grant on dev: no member management,
    // no sharing. carol@example.test exists; nobody@example.test does not.
    let cases = |email: &str| {
        vec![
            (
                "POST",
                "/api/v1/teams/acme/members".to_owned(),
                Some(json!({"email": email, "role": "member"})),
            ),
            (
                "PATCH",
                format!("/api/v1/teams/acme/members/{email}"),
                Some(json!({"role": "admin"})),
            ),
            (
                "DELETE",
                format!("/api/v1/teams/acme/members/{email}"),
                None,
            ),
            (
                "PUT",
                format!("/api/v1/teams/acme/machines/dev/grants/{email}"),
                Some(json!({"role": "editor"})),
            ),
            (
                "DELETE",
                format!("/api/v1/teams/acme/machines/dev/grants/{email}"),
                None,
            ),
        ]
    };
    for (known, unknown) in cases("carol@example.test")
        .into_iter()
        .zip(cases("nobody@example.test"))
    {
        let (known_status, known_body) = w.call(&w.bob, known.0, &known.1, known.2).await;
        let (unknown_status, unknown_body) = w.call(&w.bob, unknown.0, &unknown.1, unknown.2).await;
        assert_eq!(
            known_status, unknown_status,
            "{} {}: a registered address answered {known_body}, an unregistered one {unknown_body}",
            known.0, known.1
        );
        assert_eq!(
            known_status,
            StatusCode::FORBIDDEN,
            "{} {}",
            known.0,
            known.1
        );
        assert!(
            !unknown_body.to_string().contains("sign in once"),
            "{}: the refusal names the registration rule: {unknown_body}",
            unknown.1
        );
    }
}

#[tokio::test]
async fn people_with_rights_still_hear_that_an_address_is_unknown() {
    let w = world(vec![], Duration::from_secs(30)).await;
    let (status, body) = w
        .call(
            &w.carol,
            "POST",
            "/api/v1/teams/acme/members",
            Some(json!({"email": "nobody@example.test", "role": "member"})),
        )
        .await;
    assert_eq!(status, StatusCode::NOT_FOUND, "{body}");
    assert!(body.to_string().contains("sign in once"), "{body}");
}
