use crate::common;

use axum::http::StatusCode;
use common::harness::{CLI_VERIFIER, Harness, loopback_code};
use common::idp::{CLIENT_ID, Signer, claims, sign};
use hearth_control::config::Config;
use serde_json::json;

#[tokio::test]
async fn login_yields_a_working_session_and_only_hashes_are_stored() {
    let h = Harness::new().await;
    let token = h.login("alice").await;

    let (status, me, _) = h.call("GET", "/api/v1/me", Some(&token), None).await;
    assert_eq!(status, StatusCode::OK, "{me}");
    assert_eq!(me["user"]["email"], "alice@example.test");
    assert_eq!(me["user"]["instance_admin"], false);
    assert_eq!(
        me["user"]["issuer"],
        common::idp::ISSUER,
        "where they signed in"
    );

    let client = h.db.connect().await;
    let plain: i64 = client
        .query_one(
            "SELECT count(*) FROM sessions WHERE token_sha256 = $1",
            &[&token],
        )
        .await
        .unwrap()
        .get(0);
    assert_eq!(plain, 0, "the session token must not be stored as is");
    h.db.drop_db().await;
}

#[tokio::test]
async fn a_provider_callback_works_once() {
    let h = Harness::new().await;
    let (state, (status, _, _)) = h.sign_in_at_provider("alice", Signer::Provider, None).await;
    assert_eq!(status, StatusCode::SEE_OTHER);
    // Even if the provider would honour the code again, the pending login is
    // gone: only our own single-use check stands in the way here.
    let (_, nonce, _) = h.app.auth.provider.last_authorize();
    h.app
        .auth
        .provider
        .issue("idp-code", sign(&claims("alice", &nonce), Signer::Provider));
    let (again, body, _) = h
        .call(
            "GET",
            &format!("/auth/callback?code=idp-code&state={state}"),
            None,
            None,
        )
        .await;
    assert_eq!(again, StatusCode::BAD_REQUEST, "{body}");
    h.db.drop_db().await;
}

#[tokio::test]
async fn only_ip_loopback_redirects_are_accepted() {
    let h = Harness::new().await;
    for bad in [
        "http://evil.example/callback",
        "http://localhost:43123/callback",
        "https://127.0.0.1:43123/callback",
        "http://127.0.0.1/callback",
        "http://user@127.0.0.1:43123/callback",
        "http://10.0.0.1:43123/callback",
    ] {
        let (status, body, _) = h.call("GET", &Harness::login_uri(bad), None, None).await;
        assert_eq!(
            status,
            StatusCode::BAD_REQUEST,
            "{bad} was accepted: {body}"
        );
    }
    for good in [
        "http://127.0.0.1:43123/callback",
        "http://[::1]:43123/callback",
    ] {
        let (status, body, _) = h.call("GET", &Harness::login_uri(good), None, None).await;
        assert_eq!(status, StatusCode::SEE_OTHER, "{good} was refused: {body}");
    }
    h.db.drop_db().await;
}

#[tokio::test]
async fn a_one_time_code_works_once_and_only_with_the_clis_verifier() {
    let h = Harness::new().await;
    let (_, (_, _, location)) = h.sign_in_at_provider("alice", Signer::Provider, None).await;
    let code = loopback_code(&location.unwrap());

    let wrong = "attacker-verifier-0123456789-abcdefghijklmnopqrstu";
    let (status, _, _) = h
        .call(
            "POST",
            "/auth/token",
            None,
            Some(json!({"code": code, "code_verifier": wrong})),
        )
        .await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    // The failed attempt burned the code: the right verifier is now too late.
    let (status, _, _) = h
        .call(
            "POST",
            "/auth/token",
            None,
            Some(json!({"code": code, "code_verifier": CLI_VERIFIER})),
        )
        .await;
    assert_eq!(status, StatusCode::FORBIDDEN);

    let (_, (_, _, location)) = h.sign_in_at_provider("alice", Signer::Provider, None).await;
    let code = loopback_code(&location.unwrap());
    let ok = h
        .call(
            "POST",
            "/auth/token",
            None,
            Some(json!({"code": code, "code_verifier": CLI_VERIFIER})),
        )
        .await;
    assert_eq!(ok.0, StatusCode::OK);
    let replay = h
        .call(
            "POST",
            "/auth/token",
            None,
            Some(json!({"code": code, "code_verifier": CLI_VERIFIER})),
        )
        .await;
    assert_eq!(
        replay.0,
        StatusCode::FORBIDDEN,
        "a code must not work twice"
    );
    h.db.drop_db().await;
}

#[tokio::test]
async fn tokens_from_another_login_or_another_key_create_no_user() {
    let h = Harness::new().await;
    let (_, (status, _, _)) = h
        .sign_in_at_provider("mallory", Signer::Provider, Some("a-different-login"))
        .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    let (_, (status, _, _)) = h
        .sign_in_at_provider("mallory", Signer::Attacker, None)
        .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);

    let client = h.db.connect().await;
    let users: i64 = client
        .query_one("SELECT count(*) FROM users", &[])
        .await
        .unwrap()
        .get(0);
    assert_eq!(users, 0);
    h.db.drop_db().await;
}

#[tokio::test]
async fn the_api_needs_a_live_session() {
    let h = Harness::new().await;
    assert_eq!(
        h.call("GET", "/api/v1/teams", None, None).await.0,
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(
        h.call("GET", "/api/v1/teams", Some("made-up"), None)
            .await
            .0,
        StatusCode::UNAUTHORIZED
    );

    // `/auth/logout` ends a CLI session, which only a bearer presents. A token
    // from `login` has a browser behind it, so `call` would send its cookie.
    let token = h.login_cli("alice").await;
    assert_eq!(
        h.call("GET", "/api/v1/teams", Some(&token), None).await.0,
        StatusCode::OK
    );
    assert_eq!(
        h.call("POST", "/auth/logout", Some(&token), None).await.0,
        StatusCode::NO_CONTENT
    );
    assert_eq!(
        h.call("GET", "/api/v1/teams", Some(&token), None).await.0,
        StatusCode::UNAUTHORIZED
    );
    h.db.drop_db().await;
}

#[tokio::test]
async fn admins_named_in_config_create_teams_and_members_run_machines() {
    let h = Harness::new().await;
    let admin = h.login("root-admin").await;
    let alice = h.login("alice").await;
    let bob = h.login("bob").await;

    let (status, _, _) = h
        .call(
            "POST",
            "/api/v1/teams",
            Some(&alice),
            Some(json!({"slug": "acme", "name": "Acme"})),
        )
        .await;
    assert_eq!(
        status,
        StatusCode::FORBIDDEN,
        "only instance admins create teams"
    );
    let (status, me, _) = h.call("GET", "/api/v1/me", Some(&admin), None).await;
    assert_eq!(
        (status, me["user"]["instance_admin"].clone()),
        (StatusCode::OK, json!(true))
    );
    let (status, body, _) = h
        .call(
            "POST",
            "/api/v1/teams",
            Some(&admin),
            Some(json!({"slug": "acme", "name": "Acme"})),
        )
        .await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    let (status, body, _) = h
        .call(
            "POST",
            "/api/v1/teams/acme/members",
            Some(&admin),
            Some(json!({"email": "alice@example.test", "role": "member"})),
        )
        .await;
    assert_eq!(status, StatusCode::NO_CONTENT, "{body}");

    let (status, m, _) = h
        .call(
            "POST",
            "/api/v1/teams/acme/machines",
            Some(&alice),
            Some(json!({"name": "dev", "image": "ubuntu"})),
        )
        .await;
    assert_eq!(status, StatusCode::CREATED, "{m}");
    assert_eq!(m["state"], "stopped");
    let (status, m, _) = h
        .call(
            "POST",
            "/api/v1/teams/acme/machines/dev/start",
            Some(&alice),
            None,
        )
        .await;
    assert_eq!(
        (status, m["state"].clone()),
        (StatusCode::OK, json!("running"))
    );

    let (status, _, _) = h
        .call("GET", "/api/v1/teams/acme/machines/dev", Some(&bob), None)
        .await;
    assert_eq!(status, StatusCode::FORBIDDEN, "a non-member sees nothing");
    let (status, _, _) = h
        .call("GET", "/api/v1/teams/acme/audit", Some(&alice), None)
        .await;
    assert_eq!(
        status,
        StatusCode::FORBIDDEN,
        "members do not read the audit log"
    );
    let key = common::user_key(&h.keys, "alice");
    let (status, issued, _) = h
        .call(
            "POST",
            "/api/v1/teams/acme/machines/dev/ssh-cert",
            Some(&alice),
            Some(json!({"public_key": key})),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{issued}");
    assert!(
        issued["certificate"]
            .as_str()
            .unwrap()
            .starts_with("ssh-ed25519-cert-v01@openssh.com ")
    );
    assert_eq!(issued["host_alias"], "dev.acme.hearth");
    let (status, _, _) = h
        .call(
            "POST",
            "/api/v1/teams/acme/machines/dev/ssh-cert",
            Some(&bob),
            Some(json!({"public_key": key})),
        )
        .await;
    assert_eq!(
        status,
        StatusCode::FORBIDDEN,
        "a non-member gets no certificate"
    );

    let (status, rows, _) = h
        .call("GET", "/api/v1/teams/acme/audit", Some(&admin), None)
        .await;
    assert_eq!(status, StatusCode::OK);
    assert!(
        rows["rows"]
            .as_array()
            .unwrap()
            .iter()
            .any(|r| r["action"] == "machine.start" && r["actor_email"] == "alice@example.test"),
        "{rows}"
    );
    h.db.drop_db().await;
}

#[test]
fn serving_refuses_configs_that_would_leak_sessions() {
    let parse = |extra: &str| -> Config {
        toml::from_str(&format!(
            "state_dir = \"/tmp/x\"\ndatabase_url = \"host=/tmp\"\n{extra}\n[oidc]\nissuer = \"https://idp.test\"\nclient_id = \"{CLIENT_ID}\"\nclient_secret_file = \"/tmp/s\"\n"
        ))
        .unwrap()
    };
    assert!(
        parse("public_url = \"http://127.0.0.1:8080\"")
            .check_serving()
            .is_ok()
    );
    assert!(
        parse("public_url = \"https://hearth.example.org\"\nlisten = \"0.0.0.0:8080\"")
            .check_serving()
            .is_ok()
    );
    assert!(
        parse("public_url = \"http://hearth.example.org\"")
            .check_serving()
            .is_err()
    );
    assert!(
        parse("public_url = \"http://127.0.0.1:8080\"\nlisten = \"0.0.0.0:8080\"")
            .check_serving()
            .is_err()
    );
    assert!(
        parse("public_url = \"http://hearth.example.org\"\nallow_insecure_http = true")
            .check_serving()
            .is_ok()
    );
}

#[tokio::test]
async fn creation_recovery_endpoint_is_authorized_and_reports_host_observation() {
    let h = Harness::new().await;
    let admin = h.login("root-admin").await;
    let alice = h.login("alice").await;
    let bob = h.login("bob").await;
    assert_eq!(
        h.call(
            "POST",
            "/api/v1/teams",
            Some(&admin),
            Some(json!({"slug":"acme", "name":"Acme"}))
        )
        .await
        .0,
        StatusCode::CREATED
    );
    assert_eq!(
        h.call(
            "POST",
            "/api/v1/teams/acme/members",
            Some(&admin),
            Some(json!({"email":"alice@example.test", "role":"member"}))
        )
        .await
        .0,
        StatusCode::NO_CONTENT
    );
    let (status, machine, _) = h
        .call(
            "POST",
            "/api/v1/teams/acme/machines",
            Some(&alice),
            Some(json!({"name":"dev", "image":"ubuntu"})),
        )
        .await;
    assert_eq!(status, StatusCode::CREATED, "{machine}");
    let launch = "/api/v1/teams/acme/machines/dev/launch-recovery";
    let (status, launch_view, _) = h.call("GET", launch, Some(&alice), None).await;
    assert_eq!(status, StatusCode::OK, "{launch_view}");
    assert_eq!(launch_view["incomplete"], false);
    assert_eq!(
        h.call("POST", launch, Some(&bob), None).await.0,
        StatusCode::FORBIDDEN
    );
    let owners = "/api/v1/teams/acme/machines/dev/owners";
    let (status, contacts, _) = h.call("GET", owners, Some(&alice), None).await;
    assert_eq!(status, StatusCode::OK, "{contacts}");
    assert_eq!(contacts[0]["email"], "alice@example.test");
    assert_eq!(
        h.call("GET", owners, Some(&bob), None).await.0,
        StatusCode::FORBIDDEN
    );
    h.db.connect()
        .await
        .execute("UPDATE machines SET state='creating' WHERE name='dev'", &[])
        .await
        .unwrap();
    let path = "/api/v1/teams/acme/machines/dev/creation-recovery";
    let (status, body, _) = h.call("GET", path, Some(&alice), None).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["status"], "recovering");
    assert_eq!(body["host_machine_name"], machine["host_machine_name"]);
    assert_eq!(
        h.call("GET", path, Some(&bob), None).await.0,
        StatusCode::FORBIDDEN
    );
}
