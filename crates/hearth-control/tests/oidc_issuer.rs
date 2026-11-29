//! A16: the issuer is an identifier, compared exactly as the provider states
//! it (OpenID Connect Discovery §4.3, Core §3.1.3.7). Providers whose issuer
//! ends in a slash must be able to sign people in; only the discovery URL is
//! built without a doubled slash. A real HTTP provider on loopback, signing
//! with the test key.
use crate::common;

use axum::routing::{get, post};
use axum::{Json, Router};
use common::idp::{CLIENT_ID, Signer, claims, jwks, sign};
use hearth_control::oidc::Oidc;
use serde_json::json;
use std::time::Duration;

struct Provider {
    base: String,
    stop: Option<tokio::sync::oneshot::Sender<()>>,
    task: Option<tokio::task::JoinHandle<std::io::Result<()>>>,
}

impl Provider {
    async fn close(mut self) {
        let _ = self.stop.take().unwrap().send(());
        let mut task = self.task.take().unwrap();
        match tokio::time::timeout(Duration::from_secs(5), &mut task).await {
            Ok(result) => result.unwrap().unwrap(),
            Err(_) => {
                task.abort();
                let _ = task.await;
                panic!("OIDC test provider did not stop");
            }
        }
    }
}

impl Drop for Provider {
    fn drop(&mut self) {
        if let Some(task) = self.task.take() {
            task.abort();
        }
    }
}

/// A provider at `http://127.0.0.1:<port>/` whose stated issuer is
/// `stated(base)`; its tokens carry that issuer too.
async fn provider(stated: fn(&str) -> String) -> Provider {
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
    let (stop, stopped) = tokio::sync::oneshot::channel();
    let task = tokio::spawn(async move {
        axum::serve(listener, app)
            .with_graceful_shutdown(async {
                let _ = stopped.await;
            })
            .await
    });
    Provider {
        base,
        stop: Some(stop),
        task: Some(task),
    }
}

#[tokio::test]
async fn an_issuer_ending_in_a_slash_signs_people_in() {
    let provider = provider(|base| format!("{base}/")).await;
    let base = &provider.base;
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
    provider.close().await;
}

#[tokio::test]
async fn an_issuer_without_a_slash_still_signs_people_in() {
    let provider = provider(|base| base.to_owned()).await;
    let base = &provider.base;
    let oidc = Oidc::new(base, CLIENT_ID, "secret", "http://127.0.0.1:9/cb").unwrap();
    let identity = oidc.complete("code", "verifier", "n-1").await.unwrap();
    assert_eq!(identity.issuer, *base);
    provider.close().await;
}

#[tokio::test]
async fn a_configured_issuer_that_differs_from_the_stated_one_is_named() {
    let provider = provider(|base| format!("{base}/")).await;
    let base = &provider.base;
    let oidc = Oidc::new(base, CLIENT_ID, "secret", "http://127.0.0.1:9/cb").unwrap();
    let error = oidc
        .complete("code", "verifier", "n-1")
        .await
        .expect_err("the issuer must be configured exactly as the provider states it")
        .to_string();
    assert!(
        error.contains(&format!("{base}/")) && error.contains("exactly"),
        "the operator is told the exact value: {error}"
    );
    provider.close().await;
}
