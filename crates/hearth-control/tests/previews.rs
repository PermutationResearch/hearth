//! `expose_port` previews (docs/plans/machine-aware-tools.md, slice 3, rows
//! T9 to T11): a server on a guest port, opened to the people who may view
//! the machine at `<token>.<preview domain>`, forwarded over `ssh -W` as the
//! thread's starter.
//!
//! Real PostgreSQL, the real router and a real sshd: every machine's SSH goes
//! to the local test sshd, so the "guest" server is a listener on this host's
//! loopback, reached through `ssh -W 127.0.0.1:<port>` exactly as a guest's
//! would be.

mod common;

use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpListener;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::http::{HeaderMap, StatusCode, header};
use common::agent::{PREVIEW_DOMAIN, World, world, world_previewed};
use futures_util::{SinkExt, StreamExt};
use hearth_testmodel::Reply;
use serde_json::{Value, json};
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::tungstenite::client::IntoClientRequest;

/// A plain HTTP/1.1 server standing for a dev server in the guest. It keeps
/// each request's head, and answers every request on a connection.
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
                let Ok(stream) = stream else { continue };
                let kept = kept.clone();
                std::thread::spawn(move || {
                    let mut reader = BufReader::new(stream.try_clone().unwrap());
                    let mut writer = stream;
                    loop {
                        let mut head = String::new();
                        loop {
                            let mut line = String::new();
                            match reader.read_line(&mut line) {
                                Ok(0) | Err(_) => return,
                                Ok(_) => {}
                            }
                            if line == "\r\n" {
                                break;
                            }
                            head.push_str(&line);
                        }
                        let length = head
                            .lines()
                            .find_map(|l| {
                                let (name, value) = l.split_once(':')?;
                                name.eq_ignore_ascii_case("content-length")
                                    .then(|| value.trim().parse::<usize>().ok())?
                            })
                            .unwrap_or(0);
                        let mut body = vec![0; length];
                        if reader.read_exact(&mut body).is_err() {
                            return;
                        }
                        kept.lock().unwrap().push(head);
                        let reply = "hello from the guest";
                        let answer = format!(
                            "HTTP/1.1 200 OK\r\nContent-Type: text/plain\r\nContent-Length: {}\r\n\
                             Set-Cookie: __Host-hearth-preview=forged; Path=/; Secure\r\n\
                             Set-Cookie: app=1; Path=/\r\n\r\n{reply}",
                            reply.len()
                        );
                        if writer.write_all(answer.as_bytes()).is_err() {
                            return;
                        }
                    }
                });
            }
        });
        Guest { port, heads }
    }

    fn heads(&self) -> Vec<String> {
        self.heads.lock().unwrap().clone()
    }
}

/// The URL of each preview the thread opened, in call order, from its
/// `port.exposed` events.
async fn urls(w: &World, id: &str) -> Vec<String> {
    w.events(id)
        .await
        .into_iter()
        .filter(|(kind, _)| kind == "port.exposed")
        .map(|(_, payload)| payload["url"].as_str().unwrap().to_owned())
        .collect()
}

/// The preview host of `url`: `<token>.preview.localhost`.
fn host_of(url: &str) -> String {
    url.strip_prefix("http://")
        .unwrap()
        .trim_end_matches('/')
        .to_owned()
}

fn token_of(host: &str) -> String {
    host.strip_suffix(&format!(".{PREVIEW_DOMAIN}"))
        .unwrap()
        .to_owned()
}

fn location(headers: &HeaderMap) -> String {
    headers
        .get(header::LOCATION)
        .map(|v| v.to_str().unwrap().to_owned())
        .unwrap_or_default()
}

/// What a browser does to enter a preview with the console session `web`:
/// the console mints a code, the preview host trades it for its cookie.
/// Returns the preview cookie's value.
async fn enter(w: &World, web: &str, host: &str) -> String {
    let token = token_of(host);
    let (status, body, headers) =
        w.h.send(
            "GET",
            &format!("/preview/{token}"),
            &[("cookie", &format!("hearth_session={web}"))],
            None,
        )
        .await;
    assert_eq!(status, StatusCode::SEE_OTHER, "{body}");
    let to = location(&headers);
    let path = to
        .strip_prefix(&format!("http://{host}"))
        .unwrap_or_else(|| panic!("the console sends the browser to the preview host: {to}"));
    assert!(path.starts_with("/__hearth/enter?code="), "{path}");
    let (status, body, headers) = w.h.send("GET", path, &[("host", host)], None).await;
    assert_eq!(status, StatusCode::SEE_OTHER, "{body}");
    assert_eq!(location(&headers), "/");
    let cookie = headers
        .get(header::SET_COOKIE)
        .expect("entering sets the preview cookie")
        .to_str()
        .unwrap()
        .to_owned();
    assert!(
        cookie.contains("; Secure") && cookie.contains("; HttpOnly"),
        "{cookie}"
    );
    cookie
        .split(';')
        .next()
        .unwrap()
        .strip_prefix("__Host-hearth-preview=")
        .unwrap()
        .to_owned()
}

/// A request on the preview host with the preview cookie `cookie` and any
/// other `cookies`.
async fn get(
    w: &World,
    host: &str,
    path: &str,
    cookie: &str,
    extra: &[(&str, &str)],
) -> (StatusCode, Value, HeaderMap) {
    let cookies = format!("__Host-hearth-preview={cookie}");
    let mut headers = vec![("host", host), ("cookie", cookies.as_str())];
    headers.extend_from_slice(extra);
    w.h.send("GET", path, &headers, None).await
}

/// A world whose thread opened previews of `ports`, one call each.
async fn opened(ports: &[u16]) -> (World, String, Vec<String>) {
    let mut replies: Vec<Reply> = ports
        .iter()
        .enumerate()
        .map(|(i, port)| Reply::tool(format!("p{i}"), "expose_port", json!({"port": port})))
        .collect();
    replies.push(Reply::text("opened"));
    let w = world_previewed(replies, Duration::from_secs(30)).await;
    let id = w
        .start("open the dev server", json!({"mode": "auto"}))
        .await;
    let thread = w.settled(&id).await;
    assert_eq!(thread["state"], "idle", "{thread}");
    let urls = urls(&w, &id).await;
    assert_eq!(urls.len(), ports.len(), "{:?}", w.kinds(&id).await);
    (w, id, urls)
}

#[tokio::test]
async fn the_call_returns_the_preview_link_and_the_journal_shows_it() {
    let guest = Guest::start();
    let (w, id, urls) = opened(&[guest.port]).await;
    let result = w
        .results(&id)
        .await
        .into_iter()
        .find(|r| r["call_id"] == "p0")
        .unwrap();
    let text = result["output"].as_str().unwrap();
    assert_eq!(w.call_state(&id, "p0").await, "done", "{text}");
    assert!(
        text.contains(&urls[0]) && text.contains(&format!("Port {} on dev", guest.port)),
        "{text}"
    );
    assert!(
        urls[0].ends_with(&format!(".{PREVIEW_DOMAIN}/")),
        "{}",
        urls[0]
    );
    let (status, listed) = w
        .call(
            &w.bob,
            "GET",
            "/api/v1/teams/acme/machines/dev/previews",
            None,
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{listed}");
    assert_eq!(listed["previews"][0]["url"], urls[0], "{listed}");
    assert_eq!(listed["previews"][0]["port"], guest.port, "{listed}");
}

#[tokio::test]
async fn ask_mode_waits_before_a_port_is_opened() {
    let w = world_previewed(
        vec![
            Reply::tool("p0", "expose_port", json!({"port": 5173})),
            Reply::text("opened"),
        ],
        Duration::from_secs(30),
    )
    .await;
    let id = w.start("open it", json!({"mode": "ask"})).await;
    let thread = w.settled(&id).await;
    assert_eq!(thread["state"], "waiting_approval", "{thread}");
    assert!(
        urls(&w, &id).await.is_empty(),
        "nothing opens before approval"
    );
}

#[tokio::test]
async fn without_a_preview_domain_the_tool_is_not_offered() {
    let w = world(vec![Reply::text("hi")], Duration::from_secs(30)).await;
    assert!(
        !w.h.app
            .threads
            .tool_names()
            .iter()
            .any(|name| name == "expose_port"),
        "no [preview] domain, no expose_port"
    );
    let with = world_previewed(vec![Reply::text("hi")], Duration::from_secs(30)).await;
    assert!(
        with.h
            .app
            .threads
            .tool_names()
            .iter()
            .any(|name| name == "expose_port")
    );
}

/// T9: the guest's server never receives Hearth's cookies, nor a Hearth
/// session as `Authorization`; it may not set the preview cookie either.
#[tokio::test]
async fn a_preview_never_hands_the_guest_hearths_cookies() {
    let guest = Guest::start();
    let (w, _, urls) = opened(&[guest.port]).await;
    let host = host_of(&urls[0]);
    let (web, _, _) = w.h.web_login("alice", "/").await;
    let cookie = enter(&w, &web, &host).await;
    let both = format!("__Host-hearth-preview={cookie}; hearth_session={web}; theme=dark");
    let bearer = format!("Bearer {}", w.alice);
    let (status, body, headers) =
        w.h.send(
            "GET",
            "/app/page?x=1",
            &[
                ("host", &host),
                ("cookie", &both),
                ("authorization", &bearer),
            ],
            None,
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body, "hello from the guest");
    let heads = guest.heads();
    let head = heads.last().expect("the guest got the request");
    assert!(head.starts_with("GET /app/page?x=1 HTTP/1.1"), "{head}");
    assert!(
        head.contains("theme=dark"),
        "the page's own cookie passes: {head}"
    );
    assert!(
        !head.contains("hearth_session"),
        "the console's cookie stays: {head}"
    );
    assert!(!head.contains(&web), "{head}");
    assert!(
        !head.contains("__Host-hearth-preview"),
        "the preview's cookie stays: {head}"
    );
    assert!(
        !head.to_ascii_lowercase().contains("authorization"),
        "a Hearth session as Authorization stays: {head}"
    );
    assert!(
        head.to_ascii_lowercase()
            .contains(&format!("host: localhost:{}", guest.port)),
        "{head}"
    );
    let set: Vec<&str> = headers
        .get_all(header::SET_COOKIE)
        .iter()
        .map(|v| v.to_str().unwrap())
        .collect();
    assert_eq!(
        set,
        ["app=1; Path=/"],
        "the guest cannot set the preview cookie"
    );
    // An Authorization that is not a Hearth session is the page's own.
    let (status, _, _) = get(
        &w,
        &host,
        "/api",
        &cookie,
        &[("authorization", "Bearer app-token")],
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let heads = guest.heads();
    assert!(
        heads.last().unwrap().contains("Bearer app-token"),
        "{:?}",
        heads.last()
    );
}

/// T10: a preview is served only on its own host, and not after it expired
/// or was revoked.
#[tokio::test]
async fn previews_are_refused_off_their_host_and_after_expiry_or_revocation() {
    let guest = Guest::start();
    let (w, id, urls) = opened(&[guest.port, guest.port]).await;
    let (first, second) = (host_of(&urls[0]), host_of(&urls[1]));
    let (web, _, _) = w.h.web_login("alice", "/").await;
    let cookie = enter(&w, &web, &first).await;
    let (status, body, _) = get(&w, &first, "/", &cookie, &[]).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let served = guest.heads().len();

    // The console's host never serves a preview, cookie or not.
    let (status, body, _) = get(&w, "control.test", "/", &cookie, &[]).await;
    assert_ne!(
        body,
        Value::String("hello from the guest".into()),
        "{status}"
    );
    // One preview's cookie opens no other preview.
    let (status, _, headers) = get(&w, &second, "/", &cookie, &[]).await;
    assert_eq!(status, StatusCode::SEE_OTHER);
    assert!(location(&headers).starts_with("http://control.test/preview/"));
    assert_eq!(
        guest.heads().len(),
        served,
        "nothing else reached the guest"
    );

    // Revoked from the console: the thread's journal says so, and the next
    // request goes back to the console, which says it ended.
    let (status, listed) = w
        .call(
            &w.alice,
            "GET",
            "/api/v1/teams/acme/machines/dev/previews",
            None,
        )
        .await;
    assert_eq!(status, StatusCode::OK);
    let first_id = listed["previews"]
        .as_array()
        .unwrap()
        .iter()
        .find(|p| p["url"] == urls[0])
        .unwrap()["id"]
        .as_str()
        .unwrap()
        .to_owned();
    let (status, body) = w
        .call(
            &w.alice,
            "DELETE",
            &format!("/api/v1/teams/acme/machines/dev/previews/{first_id}"),
            None,
        )
        .await;
    assert_eq!(status, StatusCode::NO_CONTENT, "{body}");
    assert!(w.kinds(&id).await.contains(&"port.revoked".to_owned()));
    let (status, _, headers) = get(&w, &first, "/", &cookie, &[]).await;
    assert_eq!(
        status,
        StatusCode::SEE_OTHER,
        "a revoked preview is not served"
    );
    assert!(location(&headers).starts_with("http://control.test/preview/"));
    let (status, _, _) =
        w.h.send(
            "GET",
            &format!("/preview/{}", token_of(&first)),
            &[("cookie", &format!("hearth_session={web}"))],
            None,
        )
        .await;
    assert_eq!(status, StatusCode::GONE);

    // Expired: the second preview, entered, then past its time.
    let cookie = enter(&w, &web, &second).await;
    let (status, _, _) = get(&w, &second, "/", &cookie, &[]).await;
    assert_eq!(status, StatusCode::OK);
    let served = guest.heads().len();
    let db = w.h.db.connect().await;
    db.execute(
        "UPDATE machine_previews
            SET created_at = clock_timestamp() - interval '2 hours',
                expires_at = clock_timestamp() - interval '1 hour'
          WHERE token = $1",
        &[&token_of(&second)],
    )
    .await
    .unwrap();
    let (status, _, _) = get(&w, &second, "/", &cookie, &[]).await;
    assert_eq!(
        status,
        StatusCode::SEE_OTHER,
        "an expired preview is not served"
    );
    assert_eq!(guest.heads().len(), served, "nothing reached the guest");
}

/// T11: someone removed from the team loses the previews at their next
/// request.
#[tokio::test]
async fn a_removed_member_loses_their_previews_at_once() {
    let guest = Guest::start();
    let (w, _, urls) = opened(&[guest.port]).await;
    let host = host_of(&urls[0]);
    let (web, _, _) = w.h.web_login("bob", "/").await;
    let cookie = enter(&w, &web, &host).await;
    let (status, body, _) = get(&w, &host, "/", &cookie, &[]).await;
    assert_eq!(status, StatusCode::OK, "a viewer opens the preview: {body}");
    let served = guest.heads().len();
    let (status, body) = w
        .call(
            &w.carol,
            "DELETE",
            "/api/v1/teams/acme/members/bob@example.test",
            None,
        )
        .await;
    assert!(status.is_success(), "{status} {body}");
    let (status, body, _) = get(&w, &host, "/", &cookie, &[]).await;
    assert_eq!(status, StatusCode::FORBIDDEN, "{body}");
    assert_eq!(guest.heads().len(), served, "nothing reached the guest");
}

#[tokio::test]
async fn an_entry_code_works_once_and_only_on_its_own_preview() {
    let guest = Guest::start();
    let (w, _, urls) = opened(&[guest.port, guest.port]).await;
    let (first, second) = (host_of(&urls[0]), host_of(&urls[1]));
    let (web, _, _) = w.h.web_login("alice", "/").await;
    let (_, _, headers) =
        w.h.send(
            "GET",
            &format!("/preview/{}?path=%2Fdeep%2Fpage", token_of(&first)),
            &[("cookie", &format!("hearth_session={web}"))],
            None,
        )
        .await;
    let to = location(&headers);
    let path = to
        .strip_prefix(&format!("http://{first}"))
        .unwrap()
        .to_owned();
    let (status, _, _) = w.h.send("GET", &path, &[("host", &second)], None).await;
    assert_eq!(
        status,
        StatusCode::FORBIDDEN,
        "a code works only on its own preview"
    );
    let (status, _, headers) = w.h.send("GET", &path, &[("host", &first)], None).await;
    assert_eq!(status, StatusCode::SEE_OTHER);
    assert_eq!(
        location(&headers),
        "/deep/page",
        "entering goes to the page asked for"
    );
    let (status, _, _) = w.h.send("GET", &path, &[("host", &first)], None).await;
    assert_eq!(status, StatusCode::FORBIDDEN, "a code works once");
    // Without a console session the console sends the browser to sign in.
    let (status, _, headers) =
        w.h.send("GET", &format!("/preview/{}", token_of(&first)), &[], None)
            .await;
    assert_eq!(status, StatusCode::SEE_OTHER);
    assert!(location(&headers).starts_with("/auth/web/login?return_to="));
}

/// Dev servers reload over a WebSocket: an upgrade is relayed both ways.
#[tokio::test]
async fn a_websocket_reaches_the_guest_through_the_preview() {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    tokio::spawn(async move {
        while let Ok((stream, _)) = listener.accept().await {
            tokio::spawn(async move {
                let mut ws = tokio_tungstenite::accept_async(stream).await.unwrap();
                while let Some(Ok(message)) = ws.next().await {
                    if let Message::Text(text) = message {
                        let echo = format!("guest heard {text}");
                        if ws.send(Message::Text(echo.into())).await.is_err() {
                            break;
                        }
                    }
                }
            });
        }
    });
    let (w, _, urls) = opened(&[port]).await;
    let host = host_of(&urls[0]);
    let (web, _, _) = w.h.web_login("alice", "/").await;
    let cookie = enter(&w, &web, &host).await;
    let served = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = served.local_addr().unwrap();
    let router = w.h.router.clone();
    tokio::spawn(async move {
        axum::serve(served, router).await.unwrap();
    });
    let mut request = format!("ws://{addr}/hmr").into_client_request().unwrap();
    request.headers_mut().insert("host", host.parse().unwrap());
    request.headers_mut().insert(
        "cookie",
        format!("__Host-hearth-preview={cookie}").parse().unwrap(),
    );
    let stream = tokio::net::TcpStream::connect(addr).await.unwrap();
    let (mut ws, _) = tokio::time::timeout(
        Duration::from_secs(30),
        tokio_tungstenite::client_async(request, stream),
    )
    .await
    .expect("the upgrade answers")
    .expect("the upgrade succeeds");
    ws.send(Message::Text("reload".into())).await.unwrap();
    let answer = tokio::time::timeout(Duration::from_secs(10), ws.next())
        .await
        .expect("the guest answers")
        .unwrap()
        .unwrap();
    assert_eq!(answer, Message::Text("guest heard reload".into()));
}
