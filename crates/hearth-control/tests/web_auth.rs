use crate::common;

use axum::http::{StatusCode, header};
use common::TempDir;
use common::harness::{Harness, ORIGIN};
use hearth_control::console::{CSP, Console};
use hearth_control::http::Web;
use serde_json::json;

fn cookie(token: &str) -> String {
    format!("hearth_session={token}")
}

#[tokio::test]
async fn browser_sign_in_sets_a_locked_down_cookie_and_returns_to_the_page() {
    let h = Harness::new().await;
    let (token, set_cookie, location) = h.web_login("alice", "/machines/acme").await;

    assert_eq!(location, "/machines/acme");
    for part in ["HttpOnly", "SameSite=Lax", "Path=/", "Max-Age=43200"] {
        assert!(set_cookie.contains(part), "{part} missing: {set_cookie}");
    }
    assert!(
        !set_cookie.contains("Secure"),
        "plain-http test origin: {set_cookie}"
    );
    let (status, me, _) = h
        .send("GET", "/api/v1/me", &[("cookie", &cookie(&token))], None)
        .await;
    assert_eq!(status, StatusCode::OK, "{me}");
    assert_eq!(me["user"]["email"], "alice@example.test");
    h.db.drop_db().await;
}

#[test]
fn cookies_are_secure_and_the_origin_exact_under_https() {
    let web = Web::from_public_url("https://hearth.example.org/", Console::Embedded).unwrap();
    assert!(web.secure_cookies);
    assert_eq!(web.origin, "https://hearth.example.org");
    let web = Web::from_public_url("http://127.0.0.1:8080", Console::Embedded).unwrap();
    assert!(!web.secure_cookies);
    assert_eq!(web.origin, "http://127.0.0.1:8080");
}

#[tokio::test]
async fn sign_in_only_returns_to_a_page_on_this_site() {
    let h = Harness::new().await;
    for bad in [
        "//evil.example/x",
        "https://evil.example/",
        "/\\evil.example",
        "javascript:alert(1)",
        "machines",
    ] {
        let uri = format!(
            "/auth/web/login?return_to={}",
            url::form_urlencoded::byte_serialize(bad.as_bytes()).collect::<String>()
        );
        let (status, body, _) = h.send("GET", &uri, &[], None).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{bad} accepted: {body}");
    }
    h.db.drop_db().await;
}

#[tokio::test]
async fn cookie_requests_that_change_state_need_our_origin_and_the_csrf_token() {
    let h = Harness::new().await;
    let (token, _, _) = h.web_login("root-admin", "/").await;
    let c = cookie(&token);
    let (_, csrf, _) = h.send("GET", "/api/v1/csrf", &[("cookie", &c)], None).await;
    let csrf = csrf["csrf"].as_str().unwrap().to_string();
    let team = || Some(json!({"slug": "acme", "name": "Acme"}));

    let cases: [(&str, Vec<(&str, &str)>); 4] = [
        ("no Origin", vec![("cookie", &c), ("x-hearth-csrf", &csrf)]),
        (
            "another site's Origin",
            vec![
                ("cookie", &c),
                ("origin", "https://evil.example"),
                ("x-hearth-csrf", &csrf),
            ],
        ),
        ("no CSRF token", vec![("cookie", &c), ("origin", ORIGIN)]),
        (
            "a wrong CSRF token",
            vec![
                ("cookie", &c),
                ("origin", ORIGIN),
                ("x-hearth-csrf", "0000"),
            ],
        ),
    ];
    for (why, headers) in cases {
        let (status, body, _) = h.send("POST", "/api/v1/teams", &headers, team()).await;
        assert_eq!(status, StatusCode::FORBIDDEN, "{why}: {body}");
    }
    let (status, body, _) = h
        .send(
            "POST",
            "/api/v1/teams",
            &[("cookie", &c), ("origin", ORIGIN), ("x-hearth-csrf", &csrf)],
            team(),
        )
        .await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    // Reads need neither: a cross-site page cannot read the reply anyway.
    let (status, _, _) = h
        .send("GET", "/api/v1/teams", &[("cookie", &c)], None)
        .await;
    assert_eq!(status, StatusCode::OK);
    h.db.drop_db().await;
}

#[tokio::test]
async fn a_tunnel_upgrade_from_another_site_is_refused_before_the_host_is_asked() {
    let h = Harness::new().await;
    let (token, _, _) = h.web_login("alice", "/").await;
    h.app.control.rpc().clear();
    let (status, body, _) = h
        .send(
            "GET",
            "/api/v1/teams/acme/machines/dev/tunnel",
            &[
                ("cookie", &cookie(&token)),
                ("origin", "https://evil.example"),
                ("connection", "upgrade"),
                ("upgrade", "websocket"),
                ("sec-websocket-version", "13"),
                ("sec-websocket-key", "dGhlIHNhbXBsZSBub25jZQ=="),
            ],
            None,
        )
        .await;
    assert_eq!(status, StatusCode::FORBIDDEN, "{body}");
    assert!(body["error"].as_str().unwrap().contains("Origin"), "{body}");
    assert!(h.app.control.rpc().calls().is_empty());
    h.db.drop_db().await;
}

#[tokio::test]
async fn cli_and_browser_sessions_only_work_on_their_own_path() {
    let h = Harness::new().await;
    let (web_token, _, _) = h.web_login("alice", "/").await;
    let cli_token = h.login_cli("alice").await;

    let (status, _, _) = h
        .send(
            "GET",
            "/api/v1/me",
            &[("authorization", &format!("Bearer {web_token}"))],
            None,
        )
        .await;
    assert_eq!(
        status,
        StatusCode::UNAUTHORIZED,
        "a browser session used as a bearer token"
    );
    let (status, _, _) = h
        .send(
            "GET",
            "/api/v1/me",
            &[("cookie", &cookie(&cli_token))],
            None,
        )
        .await;
    assert_eq!(
        status,
        StatusCode::UNAUTHORIZED,
        "a CLI session used as a cookie"
    );
    let (status, _, _) = h
        .send(
            "GET",
            "/api/v1/csrf",
            &[("authorization", &format!("Bearer {cli_token}"))],
            None,
        )
        .await;
    assert_eq!(
        status,
        StatusCode::UNAUTHORIZED,
        "CSRF tokens are for browser sessions"
    );
    h.db.drop_db().await;
}

#[tokio::test]
async fn browser_sign_out_revokes_the_session_and_clears_the_cookie() {
    let h = Harness::new().await;
    let (token, _, _) = h.web_login("alice", "/").await;
    let c = cookie(&token);
    let (_, csrf, _) = h.send("GET", "/api/v1/csrf", &[("cookie", &c)], None).await;
    let csrf = csrf["csrf"].as_str().unwrap().to_string();

    let (status, _, _) = h
        .send(
            "POST",
            "/auth/web/logout",
            &[("cookie", &c), ("origin", ORIGIN)],
            None,
        )
        .await;
    assert_eq!(
        status,
        StatusCode::FORBIDDEN,
        "sign-out also needs the CSRF token"
    );
    let (status, _, headers) = h
        .send(
            "POST",
            "/auth/web/logout",
            &[("cookie", &c), ("origin", ORIGIN), ("x-hearth-csrf", &csrf)],
            None,
        )
        .await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    let cleared = headers.get(header::SET_COOKIE).unwrap().to_str().unwrap();
    assert!(
        cleared.starts_with("hearth_session=;") && cleared.contains("Max-Age=0"),
        "{cleared}"
    );
    let (status, _, _) = h.send("GET", "/api/v1/me", &[("cookie", &c)], None).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    h.db.drop_db().await;
}

#[tokio::test]
async fn csrf_tokens_differ_per_session() {
    let h = Harness::new().await;
    let (a, _, _) = h.web_login("alice", "/").await;
    let (b, _, _) = h.web_login("alice", "/").await;
    let (_, x, _) = h
        .send("GET", "/api/v1/csrf", &[("cookie", &cookie(&a))], None)
        .await;
    let (_, y, _) = h
        .send("GET", "/api/v1/csrf", &[("cookie", &cookie(&b))], None)
        .await;
    assert_ne!(x["csrf"], y["csrf"]);
    h.db.drop_db().await;
}

#[tokio::test]
async fn the_console_is_served_with_a_strict_policy_and_never_shadows_the_api() {
    let dir = TempDir::new();
    std::fs::create_dir_all(dir.0.join("site/assets")).unwrap();
    std::fs::write(
        dir.0.join("site/index.html"),
        "<!doctype html><title>console</title>",
    )
    .unwrap();
    std::fs::write(dir.0.join("site/assets/app-1a2b.js"), "console.log(1)").unwrap();
    std::fs::write(dir.0.join("secret.txt"), "outside").unwrap();
    std::os::unix::fs::symlink(dir.0.join("secret.txt"), dir.0.join("site/escape.txt")).unwrap();
    let h = Harness::with_console(Console::Dir(dir.0.join("site"))).await;

    let (status, body, headers) = h.send("GET", "/", &[], None).await;
    assert_eq!(
        (status, body.as_str().unwrap().contains("console")),
        (StatusCode::OK, true)
    );
    assert_eq!(headers.get(header::CONTENT_SECURITY_POLICY).unwrap(), CSP);
    assert_eq!(headers.get(header::X_FRAME_OPTIONS).unwrap(), "DENY");
    assert_eq!(headers.get(header::CACHE_CONTROL).unwrap(), "no-cache");

    let (status, body, _) = h.send("GET", "/machines/acme/dev", &[], None).await;
    assert_eq!(status, StatusCode::OK, "client routes get index.html");
    assert!(body.as_str().unwrap().contains("console"));

    let (status, _, headers) = h.send("GET", "/assets/app-1a2b.js", &[], None).await;
    assert_eq!(status, StatusCode::OK);
    assert!(
        headers
            .get(header::CACHE_CONTROL)
            .unwrap()
            .to_str()
            .unwrap()
            .contains("immutable")
    );
    assert!(
        headers
            .get(header::CONTENT_TYPE)
            .unwrap()
            .to_str()
            .unwrap()
            .starts_with("text/javascript")
    );

    for path in ["/escape.txt", "/assets/missing.js"] {
        let (status, _, _) = h.send("GET", path, &[], None).await;
        assert_eq!(status, StatusCode::NOT_FOUND, "{path}");
    }
    assert_eq!(
        Console::Dir(dir.0.join("site"))
            .serve("/../secret.txt")
            .await
            .status(),
        StatusCode::NOT_FOUND
    );

    let (status, body, _) = h.send("GET", "/api/v1/nope", &[], None).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert_eq!(
        body["error"], "no such route",
        "the API never answers with the console page"
    );
    h.db.drop_db().await;
}

#[tokio::test]
async fn without_a_built_console_the_binary_says_so() {
    let h = Harness::new().await;
    let (status, body, headers) = h.send("GET", "/", &[], None).await;
    assert_eq!(status, StatusCode::OK);
    assert!(headers.get(header::CONTENT_SECURITY_POLICY).is_some());
    let text = body.as_str().unwrap();
    assert!(
        text.contains("built without the web console") || text.contains("<div id=\"root\">"),
        "{text}"
    );
    h.db.drop_db().await;
}
