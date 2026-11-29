//! Wallet CSP is an explicit console option, separate from API/render policy.
use crate::common;

use std::collections::BTreeMap;

use axum::http::{StatusCode, header};
use common::TempDir;
use common::harness::Harness;
use hearth_control::config::Config;
use hearth_control::console::{CSP, Console, WalletProvider};
use serde_json::json;
use uuid::Uuid;

fn policy(value: &str) -> BTreeMap<&str, Vec<&str>> {
    value
        .split(';')
        .filter(|part| !part.trim().is_empty())
        .map(|part| {
            let mut tokens = part.split_ascii_whitespace();
            (tokens.next().unwrap(), tokens.collect())
        })
        .collect()
}

fn directory() -> TempDir {
    let dir = TempDir::new();
    std::fs::create_dir_all(dir.0.join("assets")).unwrap();
    std::fs::write(
        dir.0.join("index.html"),
        "<!doctype html><title>console</title>",
    )
    .unwrap();
    std::fs::write(dir.0.join("assets/app-abc.js"), "// console").unwrap();
    dir
}

#[tokio::test]
async fn unconfigured_wallets_keep_the_exact_strict_policy_for_both_console_sources() {
    let dir = directory();
    for console in [Console::Embedded, Console::Dir(dir.0.clone())] {
        for path in ["/", "/chat/thread", "/missing.js", "/../outside"] {
            let response = console.serve(path).await;
            assert_eq!(response.headers()[header::CONTENT_SECURITY_POLICY], CSP);
            assert_eq!(response.headers()[header::X_FRAME_OPTIONS], "DENY");
            assert_eq!(
                response.headers()[header::X_CONTENT_TYPE_OPTIONS],
                "nosniff"
            );
            assert_eq!(response.headers()[header::REFERRER_POLICY], "same-origin");
        }
        assert_eq!(
            console
                .with_wallet_provider(None)
                .serve("/")
                .await
                .headers()[header::CONTENT_SECURITY_POLICY],
            CSP
        );
    }
}

#[tokio::test]
async fn the_privy_console_option_allows_only_embedded_email_wallet_and_fixed_rpc_origins() {
    let expected = BTreeMap::from([
        ("default-src", vec!["'self'"]),
        (
            "script-src",
            vec!["'self'", "https://challenges.cloudflare.com"],
        ),
        ("style-src", vec!["'self'", "'unsafe-inline'"]),
        ("img-src", vec!["'self'", "data:", "blob:"]),
        ("font-src", vec!["'self'"]),
        ("object-src", vec!["'none'"]),
        ("base-uri", vec!["'none'"]),
        ("frame-ancestors", vec!["'none'"]),
        ("form-action", vec!["'self'"]),
        ("child-src", vec!["https://auth.privy.io"]),
        (
            "frame-src",
            vec!["https://auth.privy.io", "https://challenges.cloudflare.com"],
        ),
        (
            "connect-src",
            vec![
                "'self'",
                "https://auth.privy.io",
                "https://mainnet.base.org",
                "https://sepolia.base.org",
                "https://rpc.tempo.xyz",
                "https://rpc.moderato.tempo.xyz",
            ],
        ),
        ("worker-src", vec!["'self'"]),
        ("manifest-src", vec!["'self'"]),
    ]);
    let dir = directory();
    for console in [Console::Embedded, Console::Dir(dir.0.clone())] {
        let response = console
            .with_wallet_provider(Some(WalletProvider::Privy))
            .serve("/")
            .await;
        assert_eq!(response.status(), StatusCode::OK);
        assert_eq!(
            policy(
                response.headers()[header::CONTENT_SECURITY_POLICY]
                    .to_str()
                    .unwrap()
            ),
            expected
        );
    }
}

#[tokio::test]
async fn opting_in_changes_only_console_csp_including_not_found_and_invalid_paths() {
    let dir = directory();
    for console in [Console::Embedded, Console::Dir(dir.0.clone())] {
        let paths = [
            "/",
            "/chat/thread",
            "/assets/app-abc.js",
            "/missing.js",
            "/../outside",
        ];
        let mut strict = Vec::new();
        for path in &paths {
            strict.push(console.serve(path).await);
        }
        let opted = console.with_wallet_provider(Some(WalletProvider::Privy));
        for (path, previous) in paths.into_iter().zip(strict) {
            let response = opted.serve(path).await;
            assert_eq!(response.status(), previous.status(), "{path}");
            assert_ne!(
                response.headers()[header::CONTENT_SECURITY_POLICY],
                previous.headers()[header::CONTENT_SECURITY_POLICY],
                "explicit policy applies even to console 404: {path}"
            );
            let mut before = previous.headers().clone();
            let mut after = response.headers().clone();
            before.remove(header::CONTENT_SECURITY_POLICY);
            after.remove(header::CONTENT_SECURITY_POLICY);
            assert_eq!(
                after, before,
                "all other response headers stay intact: {path}"
            );
        }
    }
}

#[test]
fn console_wallet_configuration_defaults_absent_and_rejects_unknown_providers() {
    let input =
        json!({"state_dir":"/tmp/hearth-console-config", "database_url":"postgresql:///hearth"});
    let default: Config = serde_json::from_value(input.clone()).unwrap();
    assert_eq!(default.console_wallet_provider, None);
    let mut enabled = input.clone();
    enabled["console_wallet_provider"] = "privy".into();
    let config: Config = serde_json::from_value(enabled).unwrap();
    assert_eq!(config.console_wallet_provider, Some(WalletProvider::Privy));
    for name in [
        "",
        "PRIVY",
        "metamask",
        "walletconnect",
        "https://wallet.example",
    ] {
        let mut invalid = input.clone();
        invalid["console_wallet_provider"] = name.into();
        assert!(serde_json::from_value::<Config>(invalid).is_err(), "{name}");
    }
}

#[tokio::test]
async fn an_opted_in_console_preserves_api_and_historical_render_responses() {
    let h =
        Harness::with_console(Console::Embedded.with_wallet_provider(Some(WalletProvider::Privy)))
            .await;
    let (status, body, headers) = h.send("GET", "/api/v1/nope", &[], None).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert_eq!(body["error"], "no such route");
    assert!(!headers.contains_key(header::CONTENT_SECURITY_POLICY));
    let token = h.login("root-admin").await;
    let (status, team, _) = h
        .call(
            "POST",
            "/api/v1/teams",
            Some(&token),
            Some(json!({"slug":"csp", "name":"CSP"})),
        )
        .await;
    assert_eq!(status, StatusCode::CREATED, "{team}");
    let (status, machine, _) = h
        .call(
            "POST",
            "/api/v1/teams/csp/machines",
            Some(&token),
            Some(json!({"name":"dev", "image":"ubuntu", "vcpus":1, "mem_mib":256})),
        )
        .await;
    assert_eq!(status, StatusCode::CREATED, "{machine}");
    let (_, me, _) = h.call("GET", "/api/v1/me", Some(&token), None).await;
    let person: Uuid = serde_json::from_value(me["user"]["id"].clone()).unwrap();
    let team: Uuid = serde_json::from_value(team["id"].clone()).unwrap();
    let machine: Uuid = serde_json::from_value(machine["id"].clone()).unwrap();
    let thread = Uuid::new_v4();
    let client = h.db.connect().await;
    client.execute("INSERT INTO threads(id,team_id,machine_id,started_by,title,model,profile_digest,workdir) VALUES($1,$2,$3,$4,'CSP fixture','fixture','fixture','/home/root-admin')",&[&thread,&team,&machine,&person]).await.unwrap();
    let html = "<script>historical source stays inert</script>";
    let id: i64 = client.query_one("INSERT INTO thread_renders(thread_id,title,height,html) VALUES($1,'legacy',320,$2) RETURNING id",&[&thread,&html]).await.unwrap().get(0);
    let (status, body, headers) = h
        .send(
            "GET",
            &format!("/api/v1/renders/{id}"),
            &[("authorization", &format!("Bearer {token}"))],
            None,
        )
        .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body.as_str(), Some(html));
    assert_eq!(headers[header::CONTENT_TYPE], "text/plain; charset=utf-8");
    assert_eq!(headers[header::CACHE_CONTROL], "no-store");
    assert_eq!(
        headers[header::CONTENT_SECURITY_POLICY],
        hearth_control::renders::CSP
    );
    assert_eq!(headers[header::REFERRER_POLICY], "no-referrer");
    drop(client);
    h.db.drop_db().await;
}
