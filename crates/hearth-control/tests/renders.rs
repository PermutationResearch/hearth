//! The server side of the chat console (docs/plans/console-c2-chat.md): pages
//! agents show in a thread (C2-D3), the html_render tool and the sandboxed,
//! network-free route that serves them; the sidebar's thread list (C2-D1);
//! and the composer's models.

mod common;

use std::time::Duration;

use axum::http::StatusCode;
use common::agent::world;
use hearth_testmodel::Reply;
use serde_json::json;

const PAGE: &str = "<!doctype html><html><head><title>t</title></head><body><div id=chart style=\"height:200px\">Build times</div><script>document.getElementById('chart').dataset.ready='1'</script></body></html>";

#[tokio::test]
async fn an_agent_shows_a_page_that_is_served_sandboxed_and_offline() {
    let w = world(
        vec![
            Reply::tool(
                "r1",
                "html_render",
                json!({"title": "Build times", "html": PAGE, "height": 320}),
            ),
            Reply::text("Thursday is the slow one.")
                .expecting("Don't mention or describe the page"),
        ],
        Duration::from_secs(30),
    )
    .await;
    let t = w.start("chart the build times", json!({})).await;
    assert_eq!(w.settled(&t).await["state"], "idle");
    let shown = w
        .events(&t)
        .await
        .into_iter()
        .find(|(k, _)| k == "render.shown")
        .expect("a render.shown event")
        .1;
    assert_eq!(
        (&shown["title"], &shown["height"]),
        (&json!("Build times"), &json!(320))
    );
    let id = shown["render"].as_i64().unwrap();
    let kinds = w.kinds(&t).await;
    let at = |k: &str| kinds.iter().position(|x| x == k).unwrap();
    assert!(
        at("render.shown") < at("tool.result"),
        "shown with the call: {kinds:?}"
    );

    let (status, body, headers) =
        w.h.send(
            "GET",
            &format!("/api/v1/renders/{id}"),
            &[("authorization", &format!("Bearer {}", w.alice))],
            None,
        )
        .await;
    assert_eq!(status, StatusCode::OK);
    let header = |name: &str| {
        headers
            .get(name)
            .and_then(|v| v.to_str().ok())
            .unwrap_or("")
            .to_owned()
    };
    let csp = header("content-security-policy");
    assert!(csp.starts_with("sandbox allow-scripts;"), "{csp}");
    assert!(
        !csp.contains("allow-same-origin"),
        "an opaque origin: {csp}"
    );
    assert!(
        csp.contains("default-src 'none'") && !csp.contains("connect-src"),
        "no network: {csp}"
    );
    assert!(csp.contains("frame-ancestors 'self'"), "{csp}");
    assert_eq!(header("content-type"), "text/html; charset=utf-8");
    assert_eq!(header("x-content-type-options"), "nosniff");
    let html = body.as_str().unwrap().to_owned();
    let head = html.find("<head>").unwrap();
    assert!(
        html[head..].starts_with("<head><style id=\"hearth-theme\">"),
        "the bootstrap opens the head"
    );
    assert!(
        html.contains("hearth: \"render-size\"") && html.contains("dataset.ready"),
        "both scripts are there"
    );

    // A viewer may see it; someone without the machine may not.
    let (status, _, _) =
        w.h.send(
            "GET",
            &format!("/api/v1/renders/{id}"),
            &[("authorization", &format!("Bearer {}", w.bob))],
            None,
        )
        .await;
    assert_eq!(status, StatusCode::OK, "bob views dev");
    let erin = w.h.login("erin").await;
    w.call(
        &w.admin,
        "POST",
        "/api/v1/teams/acme/members",
        Some(json!({"email": "erin@example.test", "role": "member"})),
    )
    .await;
    let (status, _, _) =
        w.h.send(
            "GET",
            &format!("/api/v1/renders/{id}"),
            &[("authorization", &format!("Bearer {erin}"))],
            None,
        )
        .await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    let (status, _, _) =
        w.h.send(
            "GET",
            "/api/v1/renders/999999",
            &[("authorization", &format!("Bearer {}", w.alice))],
            None,
        )
        .await;
    assert_eq!(status, StatusCode::NOT_FOUND);

    let client = w.h.db.connect().await;
    let error = client
        .execute("UPDATE thread_renders SET html = 'x' WHERE id = $1", &[&id])
        .await
        .unwrap_err();
    assert!(format!("{error:?}").contains("append-only"), "{error:?}");
}

#[tokio::test]
async fn a_page_too_big_or_too_tall_is_refused() {
    let big = "x".repeat(512 * 1024 + 1);
    let w = world(
        vec![
            Reply::tool(
                "r1",
                "html_render",
                json!({"title": "big", "html": big, "height": 300}),
            ),
            Reply::tool(
                "r2",
                "html_render",
                json!({"title": "tall", "html": PAGE, "height": 5000}),
            ),
            Reply::text("could not").expecting("80 to 2000"),
        ],
        Duration::from_secs(30),
    )
    .await;
    let t = w.start("show it", json!({})).await;
    w.settled(&t).await;
    let results = w.results(&t).await;
    assert_eq!(results.len(), 2);
    assert!(results.iter().all(|r| r["is_error"] == true), "{results:?}");
    assert!(
        results[0]["output"]
            .as_str()
            .unwrap()
            .contains("524288 bytes"),
        "{results:?}"
    );
    assert!(!w.kinds(&t).await.iter().any(|k| k == "render.shown"));
}

#[tokio::test]
async fn the_composer_can_list_the_models() {
    let w = world(vec![], Duration::from_secs(30)).await;
    let (status, body) = w.call(&w.alice, "GET", "/api/v1/models", None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        body,
        json!({"models": ["chat", "small"], "default": "chat"})
    );
}

#[tokio::test]
async fn the_sidebar_lists_the_team_threads_a_person_may_see() {
    let w = world(
        vec![
            Reply::tool(
                "s1",
                "spawn_agent",
                json!({"task": "count the files", "title": "counter", "wait": true}),
            ),
            Reply::text("there are 3 files").expecting("count the files"),
            Reply::text("3 files").expecting("there are 3 files"),
            Reply::text("nothing on box"),
        ],
        Duration::from_secs(30),
    )
    .await;
    let on_dev = w.start("how many files?", json!({})).await;
    w.settled(&on_dev).await;
    // A machine bob holds no grant on, with a thread of its own.
    let (status, m) = w
        .call(
            &w.carol,
            "POST",
            "/api/v1/teams/acme/machines",
            Some(json!({"name": "box", "image": "ubuntu"})),
        )
        .await;
    assert_eq!(status, StatusCode::CREATED, "{m}");
    let principal: String = w
        .h
        .db
        .connect()
        .await
        .query_one("SELECT host_machine_name FROM machines WHERE name = 'box'", &[])
        .await
        .unwrap()
        .get(0);
    w.sshd.allow(&principal);
    let (status, on_box) = w
        .call(
            &w.carol,
            "POST",
            "/api/v1/teams/acme/machines/box/threads",
            Some(json!({"message": "look around"})),
        )
        .await;
    assert_eq!(status, StatusCode::CREATED, "{on_box}");
    let on_box = on_box["id"].as_str().unwrap().to_owned();
    w.h.app.threads.idle_for_tests().await;

    let listed = |token: String| {
        let w = &w;
        async move {
            let (status, body) = w.call(&token, "GET", "/api/v1/teams/acme/threads", None).await;
            assert_eq!(status, StatusCode::OK, "{body}");
            body.as_array()
                .unwrap()
                .iter()
                .map(|t| (t["id"].as_str().unwrap().to_owned(), t["machine"].clone()))
                .collect::<Vec<_>>()
        }
    };
    assert_eq!(
        listed(w.carol.clone()).await,
        vec![
            (on_box.clone(), json!("box")),
            (on_dev.clone(), json!("dev"))
        ],
        "a team admin sees every machine's threads, newest first, and no subagents"
    );
    assert_eq!(
        listed(w.bob.clone()).await,
        vec![(on_dev.clone(), json!("dev"))],
        "bob views dev only"
    );
    let erin = w.h.login("erin").await;
    w.call(
        &w.admin,
        "POST",
        "/api/v1/teams/acme/members",
        Some(json!({"email": "erin@example.test", "role": "member"})),
    )
    .await;
    assert_eq!(listed(erin).await, vec![], "no grants, no threads");
    let outsider = w.h.login("olga").await;
    let (status, _) = w
        .call(&outsider, "GET", "/api/v1/teams/acme/threads", None)
        .await;
    assert!(status.is_client_error(), "not a member: {status}");
}

#[test]
fn a_page_gets_the_theme_and_d3_only_where_it_asks() {
    use hearth_control::renders::with_bootstrap;
    let page = r#"<!doctype html><html><head><title>t</title></head><body><script src="hearth:d3"></script><script src="https://cdn.example/d3.js"></script><script>d3.select("body")</script></body></html>"#;
    let served = with_bootstrap(page);
    assert!(
        served.contains("// https://d3js.org v7.9.0"),
        "the vendored d3 is inlined"
    );
    assert!(!served.contains("hearth:d3"), "in place of the marker");
    assert!(
        served.contains(r#"<script src="https://cdn.example/d3.js"></script>"#),
        "any other source stays as written, for the CSP to block"
    );
    let head = served.find("<head>").unwrap();
    assert!(
        served[head..].starts_with("<head><style id=\"hearth-theme\">"),
        "the theme still opens the head"
    );
    for name in [
        "--background:",
        "--foreground:",
        "--muted-foreground:",
        "--card:",
        "--border:",
        "--chart-1:",
        "--chart-8:",
        "--radius:",
        "--font-sans:",
        "--hearth-text:",
    ] {
        assert!(served.contains(name), "{name} is defined");
    }
    assert!(
        served.contains("hearth: \"open-link\""),
        "links go to the console"
    );
    let plain = with_bootstrap("<p>no chart here</p>");
    assert!(!plain.contains("d3js.org"), "d3 only when a page asks");
    let single = with_bootstrap("<script src='hearth:d3'></script>");
    assert!(single.contains("// https://d3js.org v7.9.0"), "either quote style");
}
