//! Published apps (docs/plans/permanent-hosting.md, acceptance). Real PostgreSQL, the
//! real router and a real sshd: the "guest" server is a listener on this host's
//! loopback, reached through `ssh -W` as a guest's would be.
mod common;

use std::io::{BufRead, BufReader, Write};
use std::net::TcpListener;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::http::{StatusCode, header};
use common::agent::{HOSTING_DOMAIN, World, world_hosted};
use hearth_testmodel::Reply;
use serde_json::{Value, json};

/// Keeps each request's head, and answers 200.
struct Guest {
    port: u16,
    heads: Arc<Mutex<Vec<String>>>,
}

impl Guest {
    fn start() -> Guest {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let heads = Arc::new(Mutex::new(Vec::new()));
        let kept = heads.clone();
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                let Ok(mut stream) = stream else { return };
                let kept = kept.clone();
                std::thread::spawn(move || {
                    let mut reader = BufReader::new(stream.try_clone().unwrap());
                    loop {
                        let mut head = String::new();
                        loop {
                            let mut line = String::new();
                            if reader.read_line(&mut line).unwrap_or(0) == 0 {
                                return;
                            }
                            let end = line == "\r\n";
                            head.push_str(&line);
                            if end {
                                break;
                            }
                        }
                        kept.lock().unwrap().push(head);
                        let reply = "HTTP/1.1 200 OK\r\ncontent-length: 2\r\n\r\nok";
                        if stream.write_all(reply.as_bytes()).is_err() {
                            return;
                        }
                    }
                });
            }
        });
        Guest { port, heads }
    }
}

fn publish(port: u16, name: &str, visibility: &str) -> Reply {
    Reply::tool(
        "p0",
        "publish_port",
        json!({"port": port, "name": name, "visibility": visibility}),
    )
}

async fn published(port: u16, name: &str, visibility: &str) -> (World, String) {
    let replies = vec![publish(port, name, visibility), Reply::text("published")];
    let w = world_hosted(replies, Duration::from_secs(30)).await;
    let id = w.start("publish it", json!({"mode": "auto"})).await;
    approve(&w, &id, "p0").await;
    (w, id)
}

/// A person answers for the call, as `Class::Outside` needs in every mode.
async fn approve(w: &World, id: &str, call: &str) {
    let thread = w.settled(id).await;
    assert_eq!(thread["state"], "waiting_approval", "{thread}");
    w.decide(&w.alice, id, call, "approve").await;
    w.settled(id).await;
}

fn host(name: &str) -> String {
    format!("{name}.{HOSTING_DOMAIN}")
}

async fn fetch(
    w: &World,
    name: &str,
    path: &str,
    cookie: Option<&str>,
) -> (StatusCode, Value, axum::http::HeaderMap) {
    let host = host(name);
    let mut headers = vec![("host", host.as_str())];
    if let Some(cookie) = cookie {
        headers.push(("cookie", cookie));
    }
    w.h.send("GET", path, &headers, None).await
}

#[tokio::test]
async fn an_app_is_reachable_with_no_sign_in_and_sees_its_public_host() {
    let guest = Guest::start();
    let (w, _) = published(guest.port, "nextcloud", "public").await;

    let (status, _, _) = fetch(&w, "nextcloud", "/", None).await;

    assert_eq!(status, StatusCode::OK);
    let heads = guest.heads.lock().unwrap();
    let head = heads.last().unwrap().to_ascii_lowercase();
    assert!(
        head.contains(&format!("host: {}", host("nextcloud"))),
        "{head}"
    );
    assert!(head.contains("x-forwarded-proto:"), "{head}");
}

#[tokio::test]
async fn publishing_waits_for_a_person_in_ask_mode() {
    let guest = Guest::start();
    let replies = vec![publish(guest.port, "app", "public"), Reply::text("done")];
    let w = world_hosted(replies, Duration::from_secs(30)).await;

    let id = w.start("publish it", json!({"mode": "ask"})).await;
    let thread = w.settled(&id).await;

    assert_eq!(thread["state"], "waiting_approval", "{thread}");
    let (status, _, _) = fetch(&w, "app", "/", None).await;
    assert_eq!(
        status,
        StatusCode::NOT_FOUND,
        "nothing is public before approval"
    );
}

#[tokio::test]
async fn a_name_nobody_published_is_a_plain_404_and_gets_no_certificate() {
    let w = world_hosted(vec![Reply::text("nothing")], Duration::from_secs(30)).await;

    let (status, _, _) = fetch(&w, "made-up", "/", None).await;
    assert_eq!(status, StatusCode::NOT_FOUND);

    let path = format!("/api/internal/tls/ask?domain={}", host("made-up"));
    let (ask, _, _) = w.h.send("GET", &path, &[], None).await;
    assert_eq!(ask, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn revoking_stops_serving_and_stops_certificates_and_is_journaled() {
    let guest = Guest::start();
    let (w, id) = published(guest.port, "app", "public").await;
    let ask = format!("/api/internal/tls/ask?domain={}", host("app"));
    assert_eq!(
        w.h.send("GET", &ask, &[], None).await.0,
        StatusCode::NO_CONTENT
    );
    let (_, listed) = w
        .call(
            &w.alice,
            "GET",
            "/api/v1/teams/acme/machines/dev/routes",
            None,
        )
        .await;
    let route = listed["routes"][0]["id"].as_str().unwrap().to_owned();

    let path = format!("/api/v1/teams/acme/machines/dev/routes/{route}");
    let (status, _) = w.call(&w.alice, "DELETE", &path, None).await;

    assert_eq!(status, StatusCode::NO_CONTENT);
    assert_eq!(fetch(&w, "app", "/", None).await.0, StatusCode::NOT_FOUND);
    assert_eq!(
        w.h.send("GET", &ask, &[], None).await.0,
        StatusCode::NOT_FOUND
    );
    let kinds = w.kinds(&id).await;
    assert!(kinds.iter().any(|k| k == "host.published"), "{kinds:?}");
    assert!(kinds.iter().any(|k| k == "host.revoked"), "{kinds:?}");
}

#[tokio::test]
async fn a_link_app_needs_its_link_and_its_secret_is_in_no_event() {
    let guest = Guest::start();
    let (w, id) = published(guest.port, "demo", "link").await;
    assert_eq!(
        fetch(&w, "demo", "/", None).await.0,
        StatusCode::NOT_FOUND,
        "no link"
    );
    assert_eq!(
        fetch(&w, "demo", "/?k=wrong", None).await.0,
        StatusCode::NOT_FOUND,
        "a wrong link"
    );

    let (_, listed) = w
        .call(
            &w.alice,
            "GET",
            "/api/v1/teams/acme/machines/dev/routes",
            None,
        )
        .await;
    let route = listed["routes"][0]["id"].as_str().unwrap().to_owned();
    let path = format!("/api/v1/teams/acme/machines/dev/routes/{route}/links");
    let (minted, link) = w.call(&w.alice, "POST", &path, None).await;
    assert_eq!(minted, StatusCode::OK, "{link}");
    let secret = link["url"]
        .as_str()
        .unwrap()
        .split("?k=")
        .nth(1)
        .unwrap()
        .to_owned();

    let (status, _, headers) = fetch(&w, "demo", &format!("/?k={secret}"), None).await;
    assert!(status.is_redirection(), "{status}");
    assert_eq!(
        headers.get(header::LOCATION).unwrap(),
        "/",
        "the URL loses the secret"
    );
    let cookie = headers
        .get(header::SET_COOKIE)
        .unwrap()
        .to_str()
        .unwrap()
        .split(';')
        .next()
        .unwrap()
        .to_owned();
    assert_eq!(
        fetch(&w, "demo", "/", Some(&cookie)).await.0,
        StatusCode::OK
    );

    {
        let heads = guest.heads.lock().unwrap();
        assert!(
            !heads.last().unwrap().contains(&secret),
            "the app never sees the capability"
        );
    }
    let client = w.h.db.connect().await;
    let journaled: i64 = client
        .query_one(
            "SELECT count(*) FROM thread_events WHERE payload::text LIKE '%' || $1 || '%'",
            &[&secret],
        )
        .await
        .unwrap()
        .get(0);
    assert_eq!(journaled, 0, "the secret is in no event");
}

/// Answers with a cookie that tries to reach beyond its own host.
fn cookie_guest() -> u16 {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(mut stream) = stream else { return };
            let mut reader = BufReader::new(stream.try_clone().unwrap());
            let mut line = String::new();
            while reader.read_line(&mut line).unwrap_or(0) > 0 && line != "\r\n" {
                line.clear();
            }
            let reply = "HTTP/1.1 200 OK\r\ncontent-length: 2\r\n\
                set-cookie: mine=1; Domain=apps.localhost; Path=/\r\n\
                set-cookie: hearth_session=stolen; Domain=localhost; Path=/\r\n\r\nok";
            let _ = stream.write_all(reply.as_bytes());
        }
    });
    port
}

#[tokio::test]
async fn an_apps_cookies_stay_on_its_own_host() {
    let (w, _) = published(cookie_guest(), "app", "public").await;

    let (status, _, headers) = fetch(&w, "app", "/", None).await;

    assert_eq!(status, StatusCode::OK);
    let cookies: Vec<&str> = headers
        .get_all(header::SET_COOKIE)
        .iter()
        .map(|v| v.to_str().unwrap())
        .collect();
    assert_eq!(
        cookies,
        ["mine=1; Path=/"],
        "Domain goes, and Hearth's name is dropped"
    );
}

#[tokio::test]
async fn a_link_cannot_be_used_to_redirect_to_another_site() {
    let guest = Guest::start();
    let (w, _) = published(guest.port, "demo", "link").await;
    let (_, listed) = w
        .call(
            &w.alice,
            "GET",
            "/api/v1/teams/acme/machines/dev/routes",
            None,
        )
        .await;
    let route = listed["routes"][0]["id"].as_str().unwrap().to_owned();
    let path = format!("/api/v1/teams/acme/machines/dev/routes/{route}/links");
    let (_, link) = w.call(&w.alice, "POST", &path, None).await;
    let secret = link["url"]
        .as_str()
        .unwrap()
        .split("?k=")
        .nth(1)
        .unwrap()
        .to_owned();

    let (_, _, headers) = fetch(&w, "demo", &format!("//evil.example/?k={secret}"), None).await;

    let location = headers.get(header::LOCATION).unwrap().to_str().unwrap();
    assert!(!location.starts_with("//"), "{location}");
}

#[tokio::test]
async fn a_name_is_taken_while_its_row_exists() {
    let guest = Guest::start();
    let replies = vec![
        publish(guest.port, "app", "public"),
        Reply::tool(
            "p1",
            "publish_port",
            json!({"port": guest.port, "name": "app", "visibility": "public"}),
        ),
        Reply::text("done"),
    ];
    let w = world_hosted(replies, Duration::from_secs(30)).await;
    let id = w.start("publish twice", json!({"mode": "auto"})).await;
    approve(&w, &id, "p0").await;
    approve(&w, &id, "p1").await;

    let second = w
        .results(&id)
        .await
        .into_iter()
        .find(|r| r["call_id"] == "p1")
        .unwrap();
    assert!(
        second["output"].as_str().unwrap().contains("taken"),
        "{second}"
    );
}
