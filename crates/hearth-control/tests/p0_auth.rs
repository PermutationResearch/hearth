//! Behavioral guards for P0 identity and browser-login boundaries.
use crate::common;

use axum::http::{StatusCode, header};
use common::harness::{CLI_REDIRECT, CLI_VERIFIER, Harness, loopback_code};
use common::idp::{Signer, claims, sign};
use hearth_control::Error;
use serde_json::json;

#[tokio::test]
async fn omitted_email_verified_cannot_identify_a_permission_recipient() {
    let h = Harness::new().await;
    let (status, _, _) = h
        .call("GET", &Harness::login_uri(CLI_REDIRECT), None, None)
        .await;
    assert_eq!(status, StatusCode::SEE_OTHER);
    let (state, nonce, _) = h.app.auth.provider.last_authorize();
    let mut token_claims = claims("unverified-recipient", &nonce);
    token_claims
        .as_object_mut()
        .unwrap()
        .remove("email_verified");
    h.app
        .auth
        .provider
        .issue("unverified-code", sign(&token_claims, Signer::Provider));
    let (status, body, redirect) = h
        .call(
            "GET",
            &format!("/auth/callback?code=unverified-code&state={state}"),
            None,
            None,
        )
        .await;
    assert_eq!(
        status,
        StatusCode::SEE_OTHER,
        "subject login still works: {body}"
    );
    let code = loopback_code(&redirect.unwrap());
    let (status, body, _) = h
        .call(
            "POST",
            "/auth/token",
            None,
            Some(json!({"code": code, "code_verifier": CLI_VERIFIER})),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let session = body["token"].as_str().unwrap();
    let (status, me, _) = h.call("GET", "/api/v1/me", Some(session), None).await;
    assert_eq!(status, StatusCode::OK);
    assert!(
        me["user"]["email"].is_null(),
        "an omitted verification claim must not become an authorized email: {me}"
    );
    assert!(
        matches!(
            h.app
                .control
                .user_by_email("unverified-recipient@example.test")
                .await,
            Err(Error::NotFound(_))
        ),
        "unverified email cannot resolve a team/grant recipient"
    );
    h.db.drop_db().await;
}

#[tokio::test]
async fn a_web_callback_requires_its_initiating_browser_without_consuming_other_browsers_login() {
    let h = Harness::new().await;
    let (status, body, started) = h
        .send(
            "GET",
            "/auth/web/login?return_to=%2Faccount%2Fsecurity",
            &[],
            None,
        )
        .await;
    assert_eq!(status, StatusCode::SEE_OTHER, "{body}");
    let (state, nonce, _) = h.app.auth.provider.last_authorize();
    h.app.auth.provider.issue(
        "browser-code",
        sign(&claims("alice", &nonce), Signer::Provider),
    );
    let callback = format!("/auth/callback?code=browser-code&state={state}");

    let (status, _, headers) = h.send("GET", &callback, &[], None).await;
    assert_eq!(
        status,
        StatusCode::BAD_REQUEST,
        "a copied callback must not create a session in another browser"
    );
    assert!(
        headers
            .get_all(header::SET_COOKIE)
            .iter()
            .all(|cookie| !cookie.to_str().unwrap().starts_with("hearth_session=")),
        "refusal must not issue a session"
    );

    let (status, _, _) = h
        .send(
            "GET",
            &callback,
            &[("cookie", "hearth_login_state=another-browser")],
            None,
        )
        .await;
    assert_eq!(
        status,
        StatusCode::BAD_REQUEST,
        "another login cookie cannot authorize this callback"
    );
    let binding = started
        .get_all(header::SET_COOKIE)
        .iter()
        .map(|value| value.to_str().unwrap())
        .find(|value| value.starts_with("hearth_login_state="))
        .expect("web login must bind the initiating browser");
    assert!(
        binding.contains("HttpOnly")
            && binding.contains("SameSite=Lax")
            && binding.contains("Max-Age="),
        "short-lived protected binding: {binding}"
    );
    let cookie = binding.split(';').next().unwrap();
    let (status, body, completed) = h.send("GET", &callback, &[("cookie", cookie)], None).await;
    assert_eq!(
        status,
        StatusCode::SEE_OTHER,
        "a failed cross-browser attempt must not consume the rightful login: {body}"
    );
    assert_eq!(
        completed.get(header::LOCATION).unwrap(),
        "/account/security"
    );
    assert!(
        completed
            .get_all(header::SET_COOKIE)
            .iter()
            .any(|value| value.to_str().unwrap().starts_with("hearth_session=")),
        "rightful browser receives its session"
    );
    assert!(
        completed.get_all(header::SET_COOKIE).iter().any(|value| {
            let value = value.to_str().unwrap();
            value.starts_with("hearth_login_state=;") && value.contains("Max-Age=0")
        }),
        "successful callback clears the browser binding"
    );
    let (status, _, _) = h.send("GET", &callback, &[("cookie", cookie)], None).await;
    assert_eq!(
        status,
        StatusCode::BAD_REQUEST,
        "the bound callback remains one-use"
    );
    h.db.drop_db().await;
}

#[tokio::test]
async fn historical_email_cannot_resolve_a_recipient_until_verified_login() {
    let h = Harness::new().await;
    let user = seed_historical_identity(&h, "historical-recipient").await;
    assert!(
        matches!(
            h.app
                .control
                .user_by_email("historical-recipient@example.test")
                .await,
            Err(Error::NotFound(_))
        ),
        "an address persisted without verification provenance cannot resolve a permission recipient"
    );

    let token = h.login("historical-recipient").await;
    assert_eq!(
        h.app
            .control
            .user_by_email("HISTORICAL-RECIPIENT@example.test")
            .await
            .unwrap(),
        user,
        "verified reauthentication restores recipient lookup for the same durable identity"
    );
    let (status, me, _) = h.call("GET", "/api/v1/me", Some(&token), None).await;
    assert_eq!(status, StatusCode::OK, "{me}");
    assert_eq!(me["user"]["id"], user.to_string());
    h.db.drop_db().await;
}

#[tokio::test]
async fn historical_email_is_hidden_from_existing_session_until_verified_login() {
    let h = Harness::new().await;
    let user = seed_historical_identity(&h, "historical-session").await;
    let token = "historical-session-token";
    let client = h.db.connect().await;
    client
        .execute(
            "INSERT INTO sessions (id, user_id, token_sha256, expires_at)
         VALUES ($1, $2, $3, clock_timestamp() + interval '1 hour')",
            &[
                &uuid::Uuid::new_v4(),
                &user,
                &hearth_control::secret::sha256_hex(token),
            ],
        )
        .await
        .unwrap();
    let (status, me, _) = h.call("GET", "/api/v1/me", Some(token), None).await;
    assert_eq!(
        status,
        StatusCode::OK,
        "subject session remains valid: {me}"
    );
    assert!(
        me["user"]["email"].is_null(),
        "an existing session must not present an address without verification provenance as trusted: {me}"
    );
    assert_eq!(me["user"]["id"], user.to_string());

    h.login("historical-session").await;
    let (status, me, _) = h.call("GET", "/api/v1/me", Some(token), None).await;
    assert_eq!(status, StatusCode::OK, "{me}");
    assert_eq!(
        me["user"]["email"], "historical-session@example.test",
        "verified reauthentication restores the current address for the durable subject"
    );
    h.db.drop_db().await;
}

async fn seed_historical_identity(h: &Harness, subject: &str) -> uuid::Uuid {
    let user = uuid::Uuid::new_v4();
    h.db.connect()
        .await
        .execute(
            "INSERT INTO users (id, oidc_issuer, oidc_subject, email)
         VALUES ($1, $2, $3, $4)",
            &[
                &user,
                &common::idp::ISSUER,
                &subject,
                &format!("{subject}@example.test"),
            ],
        )
        .await
        .unwrap();
    user
}
