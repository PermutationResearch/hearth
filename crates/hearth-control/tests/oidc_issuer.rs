//! A16: the issuer is an identifier, compared exactly as the provider states
//! it (OpenID Connect Discovery §4.3, Core §3.1.3.7). Providers whose issuer
//! ends in a slash must be able to sign people in; only the discovery URL is
//! built without a doubled slash. A real HTTP provider on loopback, signing
//! with the test key.
mod common;

use axum::{Json, Router, routing::get, routing::post};
use common::idp::{CLIENT_ID, Signer, claims, jwks, sign};
use hearth_control::oidc::Oidc;
use serde_json::json;

/// A provider at `http://127.0.0.1:<port>/` whose stated issuer is
/// `stated(base)`; its tokens carry that issuer too.
async fn provider(stated: fn(&str) -> String) -> String {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let issuer = stated(&base);
    let discovery = json!({
        "issuer": issuer,
        "authorization_endpoint": format!("{base}/authorize"),
        "token_endpoint": format!("{base}/token"),
        "jwks_uri": format!("{base}/jwks"),
    });
    let mut token = claims("slash-person", "n-1");
    token["iss"] = json!(issuer);
    let id_token = sign(&token, Signer::Provider);
    let app = Router::new()
        .route(
            "/.well-known/openid-configuration",
            get(move || async move { Json(discovery) }),
        )
        .route(
            "/jwks",
            get(|| async { Json(serde_json::to_value(jwks()).unwrap()) }),
        )
        .route(
            "/token",
            post(move || async move { Json(json!({"id_token": id_token})) }),
        );
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    base
}

#[tokio::test]
async fn an_issuer_ending_in_a_slash_signs_people_in() {
    let base = provider(|base| format!("{base}/")).await;
    let oidc = Oidc::new(
        &format!("{base}/"),
        CLIENT_ID,
        "secret",
        "http://127.0.0.1:9/cb",
    )
    .unwrap();
    let identity = oidc
        .complete("code", "verifier", "n-1")
        .await
        .expect("a correctly issued token from a slash issuer is accepted");
    assert_eq!(identity.issuer, format!("{base}/"));
    assert_eq!(identity.subject, "slash-person");
}

#[tokio::test]
async fn an_issuer_without_a_slash_still_signs_people_in() {
    let base = provider(|base| base.to_owned()).await;
    let oidc = Oidc::new(&base, CLIENT_ID, "secret", "http://127.0.0.1:9/cb").unwrap();
    let identity = oidc.complete("code", "verifier", "n-1").await.unwrap();
    assert_eq!(identity.issuer, base);
}

#[tokio::test]
async fn a_configured_issuer_that_differs_from_the_stated_one_is_named() {
    let base = provider(|base| format!("{base}/")).await;
    let oidc = Oidc::new(&base, CLIENT_ID, "secret", "http://127.0.0.1:9/cb").unwrap();
    let error = oidc
        .complete("code", "verifier", "n-1")
        .await
        .expect_err("the issuer must be configured exactly as the provider states it")
        .to_string();
    assert!(
        error.contains(&format!("{base}/")) && error.contains("exactly"),
        "the operator is told the exact value: {error}"
    );
}
