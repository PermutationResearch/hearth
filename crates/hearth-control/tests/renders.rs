//! The server side of the chat console (docs/plans/console-c2-chat.md): pages
//! agents showed in a thread (C2-D3) with the html_render tool, drawn once
//! with no network and served as static snapshots
//! (docs/plans/html-render-static-snapshots.md), and older pages served as
//! inert source; the sidebar's thread list (C2-D1); and the composer's
//! models.

use crate::common;

use std::os::unix::net::UnixListener;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::http::StatusCode;
use common::agent::{World, world, world_rendered};
use hearth_control::renders::{Renderer, STATIC_CSP};
use hearth_render::{Drawn, Reply as Drawing, Request, Scheme, read_frame, write_frame};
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
async fn without_a_renderer_html_render_is_not_offered_and_a_stray_call_persists_no_page() {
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
        "no renderer is configured, so the tool is not offered: {offered}"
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
fn a_page_is_drawn_with_its_schemes_theme_and_d3_only_where_it_asks() {
    use hearth_control::renders::page_for;
    let page = r#"<!doctype html><html><head><title>t</title></head><body><script src="hearth:d3"></script><script src="https://cdn.example/d3.js"></script><script>d3.select("body")</script></body></html>"#;
    let dark = page_for(page, Scheme::Dark, 728);
    assert!(
        dark.contains("// https://d3js.org v7.9.0"),
        "the vendored d3 is inlined"
    );
    assert!(!dark.contains("hearth:d3"), "in place of the marker");
    assert!(
        dark.contains(r#"<script src="https://cdn.example/d3.js"></script>"#),
        "any other source stays as written; the renderer cannot load it"
    );
    let head = dark.find("<head>").unwrap();
    assert!(
        dark[head..].starts_with("<head><style id=\"hearth-theme\">"),
        "the theme opens the head"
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
        assert!(dark.contains(name), "{name} is defined");
    }
    assert!(
        dark.contains("a { color: var(--foreground);"),
        "links take the theme's text colour, as in the console, not the browser's blue"
    );
    assert!(dark.contains("color-scheme: dark;") && dark.contains("--background: #060606;"));
    assert!(
        !dark.contains("#ffffff") && !dark.contains("prefers-color-scheme"),
        "a dark page carries only the dark colours"
    );
    let light = page_for(page, Scheme::Light, 320);
    assert!(light.contains("color-scheme: light;") && light.contains("--background: #ffffff;"));
    assert!(
        !light.contains("#060606"),
        "a light page carries only the light colours"
    );
    assert!(
        !dark.contains("postMessage") && !light.contains("postMessage"),
        "no bridge to the console: the reader never runs the page"
    );
    let frames = dark
        .find("window.requestAnimationFrame = function")
        .expect("frames on timers");
    assert!(
        frames < dark.find("d3js.org").unwrap(),
        "animation frames run on timers before any of the page's scripts"
    );
    assert!(
        dark.contains("html { width: 728px; }"),
        "the page is laid out at its width"
    );
    assert!(
        light.contains("html { width: 320px; }"),
        "whatever the window"
    );
    let plain = page_for("<p>no chart here</p>", Scheme::Light, 728);
    assert!(!plain.contains("d3js.org"), "d3 only when a page asks");
    let single = page_for("<script src='hearth:d3'></script>", Scheme::Light, 728);
    assert!(
        single.contains("// https://d3js.org v7.9.0"),
        "either quote style"
    );
}

/// An agent's page with a script, a handler and a link.
const CHART: &str = r#"<!doctype html><html><head><title>c</title></head><body><div id="c" onclick="alert(1)">Build times</div><script>document.getElementById('c').dataset.ready='1'</script><a href="https://example.org/runs">runs</a></body></html>"#;

/// What the stand-in renderer does with each page.
#[derive(Clone, Copy)]
enum Fake {
    /// Answers with the page as given (as if its scripts left it as it
    /// was) after a line naming the width it was drawn at. At the desktop
    /// width it is 300 px tall in light and 340 px in dark; at the phone
    /// width, 200 px taller.
    Draw,
    /// Answers with an error, as when Chromium fails.
    Refuse,
    /// Never answers.
    Hang,
}

/// A stand-in for `hearth-render.socket`: one thread per connection, each
/// request kept for the test to read.
fn fake_renderer(
    name: &str,
    fake: Fake,
    timeout: Duration,
) -> (Renderer, Arc<Mutex<Vec<Request>>>) {
    let socket: PathBuf =
        std::env::temp_dir().join(format!("hr-{}-{name}.sock", std::process::id()));
    let _ = std::fs::remove_file(&socket);
    let listener = UnixListener::bind(&socket).expect("bind the stand-in renderer");
    let seen = Arc::new(Mutex::new(Vec::new()));
    let kept = seen.clone();
    std::thread::spawn(move || {
        for conn in listener.incoming() {
            let Ok(mut conn) = conn else { return };
            let kept = kept.clone();
            std::thread::spawn(move || {
                let asked: Request = read_frame(&mut conn).expect("a request");
                kept.lock().unwrap().push(asked.clone());
                let reply = match fake {
                    Fake::Draw => {
                        let scheme = asked.schemes()[0];
                        let height = if scheme == Scheme::Dark { 340 } else { 300 }
                            + if asked.width() < 728 { 200 } else { 0 };
                        Drawing::Drawn(vec![Drawn {
                            scheme,
                            dom: format!("<p>drawn at {}</p>{}", asked.width(), asked.html()),
                            height,
                        }])
                    }
                    Fake::Refuse => Drawing::Error("zygote could not start".into()),
                    Fake::Hang => {
                        std::thread::sleep(Duration::from_secs(5));
                        return;
                    }
                };
                write_frame(&mut conn, &reply).expect("a reply");
            });
        }
    });
    (Renderer { socket, timeout }, seen)
}

async fn count(w: &World, table: &str) -> i64 {
    w.h.db
        .connect()
        .await
        .query_one(&format!("SELECT count(*) FROM {table}"), &[])
        .await
        .unwrap()
        .get(0)
}

async fn get_render(w: &World, url: &str) -> (StatusCode, String, axum::http::HeaderMap) {
    let (status, body, headers) =
        w.h.send(
            "GET",
            url,
            &[("authorization", &format!("Bearer {}", w.alice))],
            None,
        )
        .await;
    let body = match body {
        serde_json::Value::String(text) => text,
        other => other.to_string(),
    };
    (status, body, headers)
}

#[tokio::test]
async fn a_page_is_drawn_in_both_schemes_at_both_widths_and_kept_with_its_snapshots_and_one_event()
{
    let (renderer, seen) = fake_renderer("draw", Fake::Draw, Duration::from_secs(10));
    let w = world_rendered(
        vec![
            Reply::tool(
                "r1",
                "html_render",
                json!({"title": "build times", "html": CHART}),
            ),
            Reply::text("done").expecting("Shown to the reader above your reply."),
        ],
        Duration::from_secs(30),
        renderer,
    )
    .await;
    let t = w.start("show the build times", json!({})).await;
    w.settled(&t).await;
    let offered = w.chat.requests()[0].body["tools"].to_string();
    assert!(offered.contains("\"html_render\""), "{offered}");
    assert_eq!(w.results(&t).await[0]["is_error"], false);

    // Drawn once per scheme at each width (the desktop's reply column and
    // a phone's), each with its scheme's theme.
    let asked = seen.lock().unwrap().clone();
    assert_eq!(asked.len(), 4, "one drawing per scheme and width");
    for width in [728, 320] {
        for (scheme, colour) in [(Scheme::Light, "#ffffff"), (Scheme::Dark, "#060606")] {
            let page = asked
                .iter()
                .find(|r| r.schemes() == [scheme] && r.width() == width)
                .unwrap_or_else(|| panic!("no {scheme:?} drawing at {width}"));
            assert!(page.html().contains(&format!("--background: {colour};")));
            assert!(page.html().contains("Build times"));
            assert!(
                page.html()
                    .contains(&format!("html {{ width: {width}px; }}"))
            );
        }
    }

    // One page, both snapshots and one event, together.
    let shown: Vec<_> = w
        .events(&t)
        .await
        .into_iter()
        .filter(|(k, _)| k == "render.shown")
        .map(|(_, p)| p)
        .collect();
    assert_eq!(shown.len(), 1, "{shown:?}");
    let shown = &shown[0];
    assert_eq!(shown["static"], true);
    assert_eq!(shown["title"], "build times");
    assert_eq!(
        shown["sizes"],
        json!([
            {"scheme": "light", "width": 728, "height": 300},
            {"scheme": "dark", "width": 728, "height": 340},
            {"scheme": "light", "width": 320, "height": 500},
            {"scheme": "dark", "width": 320, "height": 540},
        ])
    );
    assert_eq!(
        shown["height"], 340,
        "the page's height is its taller desktop drawing"
    );
    assert_eq!(count(&w, "thread_renders").await, 1);
    assert_eq!(count(&w, "thread_render_snapshots").await, 4);
    let id = shown["render"].as_i64().unwrap();

    // The reader gets the snapshot of the scheme and width asked for (light
    // and the desktop's by default), with no script.
    for (query, colour, other, width) in [
        ("?scheme=dark", "#060606", "#ffffff", 728),
        ("?scheme=light", "#ffffff", "#060606", 728),
        ("", "#ffffff", "#060606", 728),
        ("?scheme=dark&width=320", "#060606", "#ffffff", 320),
        ("?width=320", "#ffffff", "#060606", 320),
    ] {
        let (status, body, headers) = get_render(&w, &format!("/api/v1/renders/{id}{query}")).await;
        assert_eq!(status, StatusCode::OK, "{query}: {body}");
        assert_eq!(headers["content-type"], "text/html; charset=utf-8");
        assert_eq!(headers["content-security-policy"], STATIC_CSP);
        assert_eq!(headers["cache-control"], "no-store");
        assert_eq!(headers["x-content-type-options"], "nosniff");
        assert!(body.contains("Build times"), "{query}: {body}");
        assert!(
            body.contains(&format!("drawn at {width}")),
            "{query}: {body}"
        );
        assert!(
            body.contains(&format!("--background: {colour};")),
            "{query}: {body}"
        );
        assert!(!body.contains(other), "{query}: only its scheme's colours");
        let lower = body.to_ascii_lowercase();
        assert!(
            !lower.contains("<script") && !lower.contains("onclick"),
            "{body}"
        );
        assert!(
            body.contains(r#"target="_blank""#),
            "links open a new tab: {body}"
        );
    }
    for bad in ["?scheme=purple", "?width=500"] {
        let (status, _, _) = get_render(&w, &format!("/api/v1/renders/{id}{bad}")).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{bad}");
    }

    let err =
        w.h.db
            .connect()
            .await
            .execute(
                "UPDATE thread_render_snapshots SET html = 'changed' WHERE render_id = $1",
                &[&id],
            )
            .await
            .unwrap_err();
    assert!(format!("{err:?}").contains("append-only"), "{err:?}");
}

/// A page the renderer does not draw leaves no page, no snapshot and no
/// event, and the agent hears why.
async fn nothing_is_kept(fake: Fake, name: &str, timeout: Duration, reason: &str) {
    let (renderer, seen) = fake_renderer(name, fake, timeout);
    let w = world_rendered(
        vec![
            Reply::tool(
                "r1",
                "html_render",
                json!({"title": "build times", "html": CHART}),
            ),
            Reply::text("drew it as a table instead").expecting("The page could not be drawn"),
        ],
        Duration::from_secs(30),
        renderer,
    )
    .await;
    let t = w.start("show the build times", json!({})).await;
    w.settled(&t).await;
    assert!(!seen.lock().unwrap().is_empty(), "the renderer was asked");
    let result = &w.results(&t).await[0];
    assert_eq!(result["is_error"], true, "{result}");
    assert!(result.to_string().contains(reason), "{result}");
    assert!(!w.kinds(&t).await.iter().any(|k| k == "render.shown"));
    assert_eq!(count(&w, "thread_renders").await, 0);
    assert_eq!(count(&w, "thread_render_snapshots").await, 0);
}

#[tokio::test]
async fn a_page_the_renderer_refuses_keeps_nothing() {
    nothing_is_kept(
        Fake::Refuse,
        "refuse",
        Duration::from_secs(10),
        "zygote could not start",
    )
    .await;
}

#[tokio::test]
async fn a_page_the_renderer_does_not_finish_keeps_nothing() {
    nothing_is_kept(
        Fake::Hang,
        "hang",
        Duration::from_secs(1),
        "the renderer did not answer",
    )
    .await;
}

#[tokio::test]
async fn a_stored_snapshot_that_fails_the_check_is_served_as_source() {
    let w = world(vec![Reply::text("ready")], Duration::from_secs(30)).await;
    let t = w.start("ready", json!({})).await;
    w.settled(&t).await;
    let client = w.h.db.connect().await;
    let id: i64 = client
        .query_one(
            "INSERT INTO thread_renders (thread_id, title, height, html)
             VALUES ($1::text::uuid, 'chart', 320, $2) RETURNING id",
            &[&t, &CHART],
        )
        .await
        .unwrap()
        .get(0);
    // Written past the sanitizer, as a hand edit or a bad redaction could.
    client
        .execute(
            "INSERT INTO thread_render_snapshots (render_id, scheme, width, thread_id, html, height, policy)
             VALUES ($1, 'light', 728, $2::text::uuid,
                     '<!doctype html><html><head></head><body><p onclick=\"x()\">hi</p></body></html>',
                     320, 'static-v1')",
            &[&id, &t],
        )
        .await
        .unwrap();
    for query in ["?scheme=light", "?scheme=dark"] {
        let (status, body, headers) = get_render(&w, &format!("/api/v1/renders/{id}{query}")).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(body, CHART, "{query}: the source, as text");
        assert_eq!(
            headers["content-type"], "text/plain; charset=utf-8",
            "{query}"
        );
        assert_eq!(
            headers["content-security-policy"],
            hearth_control::renders::CSP,
            "{query}"
        );
    }
}
