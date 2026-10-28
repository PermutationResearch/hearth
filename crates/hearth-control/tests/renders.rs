//! The server side of the chat console (docs/plans/console-c2-chat.md): pages
//! agents showed in a thread (C2-D3) with the html_render tool, no longer
//! offered while active HTML is disabled, and the sandboxed, historical source
//! route that serves them; the sidebar's thread list (C2-D1);
//! and the composer's models.

mod common;

use std::time::Duration;

use axum::http::StatusCode;
use common::agent::world;
use hearth_testmodel::Reply;
use serde_json::json;

const PAGE: &str = "<!doctype html><html><head><title>t</title></head><body><div id=chart style=\"height:200px\">Build times</div><script>document.getElementById('chart').dataset.ready='1'</script></body></html>";

#[tokio::test]
async fn historical_html_remains_authorized_but_is_served_as_inert_uncached_source() {
    let w = world(vec![Reply::text("ready")], Duration::from_secs(30)).await;
    let t = w.start("ready", json!({})).await;
    w.settled(&t).await;
    let client = w.h.db.connect().await;
    let id:i64=client.query_one("INSERT INTO thread_renders(thread_id,title,height,html) VALUES($1::text::uuid,'legacy',320,$2) RETURNING id",&[&t,&PAGE]).await.unwrap().get(0);
    let url = format!("/api/v1/renders/{id}");
    let (status, body, headers) =
        w.h.send(
            "GET",
            &url,
            &[("authorization", &format!("Bearer {}", w.alice))],
            None,
        )
        .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        body.as_str(),
        Some(PAGE),
        "the retained bytes are readable source, never bootstrapped/executed"
    );
    assert_eq!(headers["content-type"], "text/plain; charset=utf-8");
    assert_eq!(headers["cache-control"], "no-store");
    assert_eq!(
        headers["content-security-policy"],
        hearth_control::renders::CSP
    );
    let erin = w.h.login("erin").await;
    w.call(
        &w.admin,
        "POST",
        "/api/v1/teams/acme/members",
        Some(json!({"email":"erin@example.test","role":"member"})),
    )
    .await;
    let (status, _, _) =
        w.h.send(
            "GET",
            &url,
            &[("authorization", &format!("Bearer {erin}"))],
            None,
        )
        .await;
    assert_eq!(
        status,
        StatusCode::FORBIDDEN,
        "retained source still requires current machine authority"
    );
    let err = client
        .execute(
            "UPDATE thread_renders SET html='changed' WHERE id=$1",
            &[&id],
        )
        .await
        .unwrap_err();
    assert!(format!("{err:?}").contains("append-only"));
}

#[tokio::test]
async fn html_render_is_not_offered_and_a_stray_call_persists_no_page() {
    let w = world(
        vec![
            Reply::tool(
                "r1",
                "html_render",
                json!({"title":"chart","height":320,"html":PAGE}),
            ),
            Reply::text("use a diagram").expecting("There is no tool called html_render."),
        ],
        Duration::from_secs(30),
    )
    .await;
    let t = w.start("show a page", json!({})).await;
    w.settled(&t).await;
    let offered = w.chat.requests()[0].body["tools"].to_string();
    assert!(
        !offered.contains("\"html_render\""),
        "active HTML is disabled, so the tool is not offered: {offered}"
    );
    assert_eq!(w.results(&t).await[0]["is_error"], true);
    assert!(!w.kinds(&t).await.iter().any(|k| k == "render.shown"));
    let count: i64 =
        w.h.db
            .connect()
            .await
            .query_one("SELECT count(*) FROM thread_renders", &[])
            .await
            .unwrap()
            .get(0);
    assert_eq!(count, 0);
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
    let principal: String =
        w.h.db
            .connect()
            .await
            .query_one(
                "SELECT host_machine_name FROM machines WHERE name = 'box'",
                &[],
            )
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
            let (status, body) = w
                .call(&token, "GET", "/api/v1/teams/acme/threads", None)
                .await;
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
        vec![(on_box.clone(), json!("box"))],
        "a team admin sees the threads of machines they hold a role on, and no subagents"
    );
    assert_eq!(
        listed(w.alice.clone()).await,
        vec![(on_dev.clone(), json!("dev"))],
        "alice owns dev only"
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
    assert!(
        single.contains("// https://d3js.org v7.9.0"),
        "either quote style"
    );
}
