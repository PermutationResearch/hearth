//! The Agent Host Protocol host (Threads plan piece 4, T-D5), spoken over a
//! real WebSocket by a raw JSON-RPC client. Every envelope and snapshot is
//! read back through `ahp-types`, and chats are folded with the protocol's
//! reference reducers, so "conformant" means what AHP clients compute.

use crate::common;

use std::collections::VecDeque;
use std::sync::atomic::Ordering;
use std::time::Duration;

use ahp::ahp_types::actions::{ActionEnvelope, StateAction};
use ahp::ahp_types::state::{ChatState, RootState, SessionState};
use ahp::reducers::{ReduceOutcome, apply_action_to_chat};
use common::agent::{World, world};
use futures_util::{SinkExt, StreamExt};
use hearth_testmodel::Reply;
use serde_json::{Value, json};
use tokio::net::TcpStream;
use tokio_tungstenite::WebSocketStream;
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::tungstenite::client::IntoClientRequest;

struct Ahp {
    ws: WebSocketStream<TcpStream>,
    next_id: u64,
    next_seq: i64,
    inbox: VecDeque<Value>,
    client_id: String,
}

const WAIT: Duration = Duration::from_secs(10);

/// Serve the harness router on a local port.
async fn serve(w: &World) -> std::net::SocketAddr {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let router = w.h.router.clone();
    tokio::spawn(async move {
        axum::serve(listener, router).await.unwrap();
    });
    addr
}

/// The HTTP status a refused upgrade gets, or the socket.
async fn dial(addr: std::net::SocketAddr, token: &str) -> Result<WebSocketStream<TcpStream>, u16> {
    let mut request = format!("ws://{addr}/api/v1/teams/acme/machines/dev/ahp")
        .into_client_request()
        .unwrap();
    request
        .headers_mut()
        .insert("authorization", format!("Bearer {token}").parse().unwrap());
    let stream = TcpStream::connect(addr).await.unwrap();
    match tokio_tungstenite::client_async(request, stream).await {
        Ok((ws, _)) => Ok(ws),
        Err(tokio_tungstenite::tungstenite::Error::Http(response)) => {
            Err(response.status().as_u16())
        }
        Err(err) => panic!("{err}"),
    }
}

impl Ahp {
    /// With the CLI token: what a client holding the person's token file gets.
    async fn connect(addr: std::net::SocketAddr, token: &str) -> Ahp {
        Ahp::over(dial(addr, token).await.expect("upgrade"))
    }

    /// From the person's browser: their cookie, with this site's Origin.
    async fn in_browser(w: &World, addr: std::net::SocketAddr, token: &str) -> Ahp {
        let session = w.h.browsers.lock().unwrap().get(token).cloned().unwrap();
        let mut request = format!("ws://{addr}/api/v1/teams/acme/machines/dev/ahp")
            .into_client_request()
            .unwrap();
        let headers = request.headers_mut();
        headers.insert(
            "cookie",
            format!("hearth_session={session}").parse().unwrap(),
        );
        headers.insert("origin", w.h.app.web.origin.parse().unwrap());
        let stream = TcpStream::connect(addr).await.unwrap();
        let (ws, _) = tokio_tungstenite::client_async(request, stream)
            .await
            .unwrap();
        Ahp::over(ws)
    }

    fn over(ws: WebSocketStream<TcpStream>) -> Ahp {
        Ahp {
            ws,
            next_id: 1,
            next_seq: 1,
            inbox: VecDeque::new(),
            client_id: format!("test-{}", uuid::Uuid::new_v4().simple()),
        }
    }

    async fn send(&mut self, frame: Value) {
        self.ws
            .send(Message::Text(frame.to_string().into()))
            .await
            .unwrap();
    }

    /// The next frame, or `None` when the host closed the socket.
    async fn read(&mut self) -> Option<Value> {
        loop {
            match tokio::time::timeout(WAIT, self.ws.next()).await {
                Err(_) => panic!("no frame within {WAIT:?}; queued: {:?}", self.inbox),
                Ok(Some(Ok(Message::Text(text)))) => {
                    return Some(serde_json::from_str(&text).unwrap());
                }
                Ok(Some(Ok(Message::Close(_)))) | Ok(None) | Ok(Some(Err(_))) => return None,
                Ok(Some(Ok(_))) => continue,
            }
        }
    }

    /// Send a request and wait for its response; notifications meanwhile
    /// are queued.
    async fn request(&mut self, method: &str, params: Value) -> Value {
        let id = self.next_id;
        self.next_id += 1;
        self.send(json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params}))
            .await;
        loop {
            let frame = self
                .read()
                .await
                .expect("connection closed before the response");
            if frame["id"] == json!(id) {
                return frame;
            }
            self.inbox.push_back(frame);
        }
    }

    async fn initialize(&mut self, subscriptions: Value) -> Value {
        let client = self.client_id.clone();
        let reply = self
            .request(
                "initialize",
                json!({"channel": "ahp-root://", "protocolVersions": ["1.0.0"], "clientId": client,
                       "initialSubscriptions": subscriptions}),
            )
            .await;
        assert!(reply.get("error").is_none(), "{reply}");
        reply["result"].clone()
    }

    async fn subscribe(&mut self, channel: &str) -> Value {
        let reply = self.request("subscribe", json!({"channel": channel})).await;
        assert!(reply.get("error").is_none(), "{reply}");
        reply["result"]["snapshot"].clone()
    }

    /// Dispatch a client action; returns its clientSeq.
    async fn dispatch(&mut self, channel: &str, action: Value) -> i64 {
        let seq = self.next_seq;
        self.next_seq += 1;
        self.send(json!({"jsonrpc": "2.0", "method": "dispatchAction",
                         "params": {"channel": channel, "clientSeq": seq, "action": action}}))
            .await;
        seq
    }

    /// The next `action` notification's params.
    async fn action(&mut self) -> Value {
        loop {
            let frame = match self.inbox.pop_front() {
                Some(frame) => frame,
                None => self
                    .read()
                    .await
                    .expect("closed while waiting for an action"),
            };
            if frame["method"] == "action" {
                return frame["params"].clone();
            }
        }
    }

    /// Actions up to and including the first one `stop` accepts.
    async fn actions_until(&mut self, stop: impl Fn(&Value) -> bool) -> Vec<Value> {
        let mut out = Vec::new();
        loop {
            let action = self.action().await;
            let done = stop(&action);
            out.push(action);
            if done {
                return out;
            }
        }
    }
}

fn kind(envelope: &Value) -> &str {
    envelope["action"]["type"].as_str().unwrap_or("")
}

/// Read back through the protocol's types: a known action, nothing lost.
fn typed(envelope: &Value) -> ActionEnvelope {
    let typed: ActionEnvelope = serde_json::from_value(envelope.clone())
        .unwrap_or_else(|e| panic!("not an ActionEnvelope ({e}): {envelope}"));
    assert!(
        !matches!(typed.action, StateAction::Unknown(_)),
        "an action the protocol does not know: {envelope}"
    );
    assert_eq!(
        serde_json::to_value(&typed).unwrap(),
        *envelope,
        "the envelope round-trips unchanged"
    );
    typed
}

fn fold(mut chat: ChatState, envelopes: &[Value]) -> ChatState {
    for envelope in envelopes {
        let typed = typed(envelope);
        if typed.channel.starts_with("ahp-chat:") {
            assert_eq!(
                apply_action_to_chat(&mut chat, &typed.action),
                ReduceOutcome::Applied,
                "{envelope}"
            );
        }
    }
    chat
}

fn chat_of(snapshot: &Value) -> ChatState {
    serde_json::from_value(snapshot["state"].clone())
        .unwrap_or_else(|e| panic!("not a ChatState ({e}): {snapshot}"))
}

#[tokio::test]
async fn initialize_negotiates_1_x_and_refuses_other_versions() {
    let w = world(vec![], Duration::from_secs(30)).await;
    let addr = serve(&w).await;

    let mut early = Ahp::connect(addr, &w.alice).await;
    assert_eq!(
        early
            .request("ping", json!({"channel": "ahp-root://"}))
            .await["result"],
        Value::Null
    );
    let refused = early
        .request("listSessions", json!({"channel": "ahp-root://"}))
        .await;
    assert_eq!(refused["error"]["code"], -32600, "{refused}");

    let mut old = Ahp::connect(addr, &w.alice).await;
    let reply = old
        .request(
            "initialize",
            json!({"channel": "ahp-root://", "protocolVersions": ["2.0.0", "0.9.0"], "clientId": "c"}),
        )
        .await;
    assert_eq!(reply["error"]["code"], -32005, "{reply}");
    assert_eq!(
        reply["error"]["data"]["supportedVersions"],
        json!(["1.0.0"])
    );
    assert!(old.read().await.is_none(), "the host closes after refusing");

    let mut client = Ahp::connect(addr, &w.alice).await;
    let reply = client
        .request(
            "initialize",
            json!({"channel": "ahp-root://", "protocolVersions": ["1.2.0", "1.0.0"], "clientId": "c",
                   "initialSubscriptions": ["ahp-root://"]}),
        )
        .await;
    assert_eq!(
        reply["result"]["protocolVersion"], "1.2.0",
        "the highest 1.x offered: {reply}"
    );
    let root: RootState =
        serde_json::from_value(reply["result"]["snapshots"][0]["state"].clone()).unwrap();
    assert_eq!(root.agents[0].provider, "hearth");
    let models: Vec<&str> = root.agents[0]
        .models
        .iter()
        .map(|m| m.id.as_str())
        .collect();
    assert_eq!(models, ["chat", "small"]);

    let unknown = client
        .request("fetchTurns", json!({"channel": "ahp-root://"}))
        .await;
    assert_eq!(unknown["error"]["code"], -32601);
}

#[tokio::test]
async fn failed_dispatch_catch_up_closes_the_connection() {
    let w = world(vec![Reply::text("done")], Duration::from_secs(30)).await;
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let router = w.h.router.clone();
    let server = tokio::spawn(async move { axum::serve(listener, router).await });
    let mut client = Ahp::connect(addr, &w.alice).await;
    client.initialize(json!(["ahp-root://"])).await;
    let id = uuid::Uuid::new_v4();
    let session = format!("ahp-session:/{id}");
    let chat = format!("ahp-chat:/{id}");
    let workdir = w.sshd.work().display().to_string();
    client
        .request(
            "createSession",
            json!({"channel": session, "provider": "hearth",
        "workingDirectories": [format!("file://{workdir}")]}),
        )
        .await;
    client.subscribe(&chat).await;
    let c = w.h.db.connect().await;
    c.batch_execute(r#"
        CREATE SEQUENCE catch_up_attempt;
        CREATE FUNCTION fail_one_catch_up() RETURNS boolean LANGUAGE plpgsql VOLATILE AS $$
        BEGIN
            IF current_query() LIKE '%WHERE machine_id = $1 AND machine_seq > $2%'
               AND nextval('catch_up_attempt') = 1 THEN
                RAISE EXCEPTION 'injected catch-up failure';
            END IF;
            RETURN true;
        END $$;
        CREATE FUNCTION install_catch_up_failure() RETURNS trigger LANGUAGE plpgsql AS $$
        BEGIN
            IF NEW.action = 'thread.create' THEN
                ALTER TABLE thread_events RENAME TO thread_events_real;
                CREATE VIEW thread_events AS SELECT * FROM thread_events_real WHERE fail_one_catch_up();
            END IF;
            RETURN NEW;
        END $$;
        CREATE TRIGGER inject_catch_up AFTER INSERT ON audit_events
            FOR EACH ROW EXECUTE FUNCTION install_catch_up_failure();
    "#).await.unwrap();
    client
        .dispatch(
            &chat,
            json!({"type": "chat/turnStarted", "turnId": "t1",
        "startedAt": "2026-10-17T05:00:00.000Z",
        "message": {"text": "hello", "origin": {"kind": "user"}}}),
        )
        .await;
    let frame = client.read().await;
    let injected: bool = c
        .query_one("SELECT is_called FROM catch_up_attempt", &[])
        .await
        .unwrap()
        .get(0);
    let committed: i64 = c
        .query_one(
            "SELECT count(*) FROM thread_events_real WHERE thread_id=$1 AND kind='user.message'",
            &[&id],
        )
        .await
        .unwrap()
        .get(0);
    c.batch_execute("DROP VIEW thread_events; ALTER TABLE thread_events_real RENAME TO thread_events; DROP TRIGGER inject_catch_up ON audit_events;").await.unwrap();
    w.h.app.threads.idle_for_tests().await;
    server.abort();
    let _ = server.await;
    assert_eq!(committed, 1, "the action was committed");
    assert!(injected, "the injected catch-up failure was reached");
    assert!(
        frame.is_none(),
        "the connection must close after a failed catch-up: {frame:?}"
    );
}

#[tokio::test]
async fn a_session_created_over_ahp_becomes_a_thread_and_its_turn_streams() {
    let w = world(
        vec![Reply::text("hello from the machine")],
        Duration::from_secs(30),
    )
    .await;
    let addr = serve(&w).await;
    let mut client = Ahp::connect(addr, &w.alice).await;
    client.initialize(json!(["ahp-root://"])).await;

    let id = uuid::Uuid::new_v4();
    let session = format!("ahp-session:/{id}");
    let chat = format!("ahp-chat:/{id}");
    let workdir = w.sshd.work().display().to_string();
    let created = client
        .request(
            "createSession",
            json!({"channel": session, "provider": "hearth",
                   "workingDirectories": [format!("file://{workdir}")],
                   "_meta": {"hearth": {"mode": "ask", "title": "From AHP"}}}),
        )
        .await;
    assert_eq!(created["result"], Value::Null, "{created}");
    assert_eq!(
        client.inbox.pop_front().unwrap()["method"],
        "root/sessionAdded"
    );

    let state: SessionState =
        serde_json::from_value(client.subscribe(&session).await["state"].clone()).unwrap();
    assert_eq!(state.default_chat.as_deref(), Some(chat.as_str()));
    let initial = chat_of(&client.subscribe(&chat).await);
    assert!(initial.turns.is_empty());

    let seq = client
        .dispatch(
            &chat,
            json!({"type": "chat/turnStarted", "turnId": "t1", "startedAt": "2026-10-17T05:00:00.000Z",
                   "message": {"text": "say hello", "origin": {"kind": "user"}}}),
        )
        .await;
    let actions = client
        .actions_until(|a| kind(a) == "chat/turnComplete")
        .await;
    let echo = &actions[0];
    assert_eq!(kind(echo), "chat/turnStarted");
    assert_eq!(
        echo["origin"],
        json!({"clientId": client.client_id, "clientSeq": seq}),
        "the echo is the ack"
    );
    assert!(actions.iter().any(|a| kind(a) == "chat/responsePart"
        && a["action"]["part"]["content"] == "hello from the machine"));
    let seqs: Vec<u64> = actions
        .iter()
        .map(|a| a["serverSeq"].as_u64().unwrap())
        .collect();
    assert!(
        seqs.windows(2).all(|p| p[0] < p[1]),
        "serverSeq rises: {seqs:?}"
    );

    // The session is a thread, with the options it was created with.
    let thread = w.thread(&id.to_string()).await;
    assert_eq!(thread["title"], "From AHP");
    assert_eq!(thread["mode"], "ask");
    assert_eq!(thread["workdir"], workdir);
    let first = w.events(&id.to_string()).await[1].1.clone();
    assert_eq!(first["turn_id"], "t1", "the client's turn id is kept");

    let after = fold(initial, &actions);
    assert_eq!(after.turns.len(), 1);
    let snapshot = chat_of(&client.subscribe(&chat).await);
    assert_eq!(
        snapshot, after,
        "a fresh snapshot is what the actions built"
    );
}

#[tokio::test]
async fn a_tool_call_waits_for_confirmation_and_a_viewer_is_refused() {
    let w = world(
        vec![
            Reply::tool("d1", "deploy", json!({"env": "prod"})),
            Reply::text("deployed").expecting("deployed prod"),
        ],
        Duration::from_secs(30),
    )
    .await;
    let addr = serve(&w).await;
    let id = w.start("ship it", json!({})).await;
    w.settled(&id).await;
    let chat = format!("ahp-chat:/{id}");

    let mut alice = Ahp::in_browser(&w, addr, &w.alice).await;
    alice.initialize(json!([])).await;
    let snapshot = chat_of(&alice.subscribe(&chat).await);
    assert_eq!(snapshot.status, 24, "input needed");
    let turn = snapshot
        .active_turn
        .clone()
        .expect("the paused run is the active turn");
    let card = serde_json::to_value(&turn.response_parts)
        .unwrap()
        .to_string();
    assert!(
        card.contains("pending-confirmation") && card.contains("deploy"),
        "{card}"
    );

    let mut bob = Ahp::in_browser(&w, addr, &w.bob).await;
    bob.initialize(json!([chat])).await;
    let seq = bob
        .dispatch(
            &chat,
            json!({"type": "chat/toolCallConfirmed", "turnId": turn.id, "toolCallId": "d1",
                   "approved": true, "confirmed": "user-action"}),
        )
        .await;
    let refused = bob.action().await;
    assert_eq!(refused["origin"]["clientSeq"], seq);
    assert!(
        refused["rejectionReason"]
            .as_str()
            .unwrap()
            .contains("denied"),
        "{refused}"
    );
    assert_eq!(w.deploys.load(Ordering::SeqCst), 0);

    let malformed = alice
        .dispatch(
            &chat,
            json!({"type": "chat/toolCallConfirmed", "turnId": turn.id, "toolCallId": "d1", "approved": true}),
        )
        .await;
    let back = alice.action().await;
    assert_eq!(back["origin"]["clientSeq"], malformed);
    assert!(back.get("rejectionReason").is_some(), "{back}");

    let seq = alice
        .dispatch(
            &chat,
            json!({"type": "chat/toolCallConfirmed", "turnId": turn.id, "toolCallId": "d1",
                   "approved": true, "confirmed": "user-action"}),
        )
        .await;
    let actions = alice
        .actions_until(|a| kind(a) == "chat/turnComplete")
        .await;
    assert_eq!(kind(&actions[0]), "chat/toolCallConfirmed");
    assert_eq!(actions[0]["origin"]["clientSeq"], seq);
    let complete = actions
        .iter()
        .find(|a| kind(a) == "chat/toolCallComplete")
        .expect("the call's result");
    assert_eq!(
        complete["action"]["result"]["content"][0]["text"],
        "deployed prod"
    );
    assert_eq!(w.deploys.load(Ordering::SeqCst), 1);
    let done = fold(snapshot, &actions);
    assert_eq!(done.status & 1, 1, "idle again");

    let again = alice
        .dispatch(
            &chat,
            json!({"type": "chat/toolCallConfirmed", "turnId": turn.id, "toolCallId": "d1",
                   "approved": true, "confirmed": "user-action"}),
        )
        .await;
    let late = alice.action().await;
    assert_eq!(late["origin"]["clientSeq"], again);
    assert!(late.get("rejectionReason").is_some(), "{late}");
    assert_eq!(w.deploys.load(Ordering::SeqCst), 1);

    // Bob saw the same actions, without Alice's origins.
    let watched = bob.actions_until(|a| kind(a) == "chat/turnComplete").await;
    assert!(watched.iter().all(|a| a.get("origin").is_none()));
    assert_eq!(
        watched.len(),
        actions.iter().filter(|a| a["channel"] == chat).count()
    );
}

#[tokio::test]
async fn deny_and_cancel_over_ahp() {
    let w = world(
        vec![
            Reply::tool("d1", "deploy", json!({"env": "prod"})),
            Reply::text("not deploying").expecting("Denied by alice@example.test"),
            Reply::tool("d2", "deploy", json!({"env": "prod"})),
        ],
        Duration::from_secs(30),
    )
    .await;
    let addr = serve(&w).await;
    let mut alice = Ahp::connect(addr, &w.alice).await;
    alice.initialize(json!([])).await;

    let id = w.start("ship it", json!({})).await;
    w.settled(&id).await;
    let chat = format!("ahp-chat:/{id}");
    let turn = chat_of(&alice.subscribe(&chat).await).active_turn.unwrap();
    let seq = alice
        .dispatch(
            &chat,
            json!({"type": "chat/toolCallConfirmed", "turnId": turn.id, "toolCallId": "d1",
                   "approved": false, "reason": "denied"}),
        )
        .await;
    let actions = alice
        .actions_until(|a| kind(a) == "chat/turnComplete")
        .await;
    assert_eq!(actions[0]["origin"]["clientSeq"], seq);
    assert_eq!(actions[0]["action"]["approved"], false);
    assert_eq!(w.deploys.load(Ordering::SeqCst), 0);
    assert!(
        !actions
            .iter()
            .any(|a| kind(a) == "chat/toolCallComplete" && a["action"]["toolCallId"] == "d1"),
        "a denied call ends cancelled, with no result: {actions:?}"
    );

    w.call(
        &w.alice,
        "POST",
        &format!("/api/v1/threads/{id}/messages"),
        Some(json!({"text": "again"})),
    )
    .await;
    let pending = alice
        .actions_until(|a| kind(a) == "chat/toolCallReady")
        .await;
    let turn = pending[0]["action"]["turnId"].as_str().unwrap().to_owned();
    w.settled(&id).await;

    let wrong = alice
        .dispatch(
            &chat,
            json!({"type": "chat/turnCancelled", "turnId": "not-this-one", "duration": 0}),
        )
        .await;
    let back = alice.action().await;
    assert_eq!(back["origin"]["clientSeq"], wrong);
    assert!(back.get("rejectionReason").is_some());

    let seq = alice
        .dispatch(
            &chat,
            json!({"type": "chat/turnCancelled", "turnId": turn, "duration": 0}),
        )
        .await;
    let ended = alice.action().await;
    assert_eq!(kind(&ended), "chat/turnCancelled");
    assert_eq!(ended["origin"]["clientSeq"], seq);
    assert_eq!(w.thread(&id).await["state"], "idle");
    assert_eq!(w.deploys.load(Ordering::SeqCst), 0);
}

#[tokio::test]
async fn reconnecting_from_every_server_seq_gives_the_same_history() {
    let w = world(
        vec![
            Reply::text("first answer"),
            Reply::tool("d1", "deploy", json!({"env": "prod"})).and_tool("u1", "nope", json!({})),
            Reply::text("deployed, and nope does not exist"),
        ],
        Duration::from_secs(30),
    )
    .await;
    let addr = serve(&w).await;

    // A client that follows from the start: an AHP session, two turns, an
    // approval in the middle.
    let mut first = Ahp::in_browser(&w, addr, &w.alice).await;
    first.initialize(json!([])).await;
    let id = uuid::Uuid::new_v4();
    let chat = format!("ahp-chat:/{id}");
    let session = format!("ahp-session:/{id}");
    first
        .request("createSession", json!({"channel": session}))
        .await;
    first.subscribe(&session).await;
    let initial = chat_of(&first.subscribe(&chat).await);
    first
        .dispatch(&chat, json!({"type": "chat/turnStarted", "turnId": "a", "startedAt": "2026-10-17T05:00:00.000Z",
                                "message": {"text": "one", "origin": {"kind": "user"}}}))
        .await;
    let mut seen = first
        .actions_until(|a| kind(a) == "chat/turnComplete")
        .await;
    first
        .dispatch(&chat, json!({"type": "chat/turnStarted", "turnId": "b", "startedAt": "2026-10-17T05:00:00.000Z",
                                "message": {"text": "two", "origin": {"kind": "user"}}}))
        .await;
    seen.extend(
        first
            .actions_until(|a| {
                kind(a) == "chat/toolCallReady" && a["action"].get("confirmed").is_none()
            })
            .await,
    );
    first
        .dispatch(
            &chat,
            json!({"type": "chat/toolCallConfirmed", "turnId": "b", "toolCallId": "d1",
                                "approved": true, "confirmed": "user-action"}),
        )
        .await;
    seen.extend(
        first
            .actions_until(|a| kind(a) == "chat/turnComplete")
            .await,
    );
    // Session-channel actions arrive interleaved; give the last one time.
    tokio::time::sleep(Duration::from_millis(200)).await;
    while let Ok(Some(Ok(Message::Text(text)))) =
        tokio::time::timeout(Duration::from_millis(100), first.ws.next()).await
    {
        let frame: Value = serde_json::from_str(&text).unwrap();
        if frame["method"] == "action" {
            seen.push(frame["params"].clone());
        }
    }
    let without_origin: Vec<Value> = seen
        .iter()
        .map(|a| {
            let mut a = a.clone();
            a.as_object_mut().unwrap().remove("origin");
            a
        })
        .collect();
    for envelope in &without_origin {
        typed(envelope);
    }
    let final_chat = fold(initial.clone(), &without_origin);
    assert_eq!(final_chat.turns.len(), 2);

    // From every point, a reconnect replays exactly the rest.
    let mut points: Vec<u64> = vec![0];
    points.extend(
        without_origin
            .iter()
            .map(|a| a["serverSeq"].as_u64().unwrap()),
    );
    for last in points {
        let mut again = Ahp::in_browser(&w, addr, &w.alice).await;
        let reply = again
            .request(
                "reconnect",
                json!({"channel": "ahp-root://", "clientId": first.client_id, "lastSeenServerSeq": last,
                       "subscriptions": [session, chat]}),
            )
            .await;
        assert_eq!(reply["result"]["type"], "replay", "{reply}");
        let replayed = reply["result"]["actions"].as_array().unwrap().clone();
        let expected: Vec<Value> = without_origin
            .iter()
            .filter(|a| a["serverSeq"].as_u64().unwrap() > last)
            .cloned()
            .collect();
        assert_eq!(replayed, expected, "replay after {last}");
    }

    // A fresh subscriber's snapshot is the folded history.
    let mut late = Ahp::in_browser(&w, addr, &w.alice).await;
    late.initialize(json!([])).await;
    let snapshot = late.subscribe(&chat).await;
    assert_eq!(chat_of(&snapshot), final_chat);
    let max = without_origin
        .iter()
        .map(|a| a["serverSeq"].as_u64().unwrap())
        .max()
        .unwrap();
    assert!(snapshot["fromSeq"].as_u64().unwrap() >= max);

    // A client from a host whose history it got ahead of gets snapshots.
    let mut ahead = Ahp::in_browser(&w, addr, &w.alice).await;
    let reply = ahead
        .request(
            "reconnect",
            json!({"channel": "ahp-root://", "clientId": "x", "lastSeenServerSeq": u64::MAX >> 12,
                   "subscriptions": [chat]}),
        )
        .await;
    assert_eq!(reply["result"]["type"], "snapshot", "{reply}");
    assert_eq!(chat_of(&reply["result"]["snapshots"][0]), final_chat);
}

#[tokio::test]
async fn strangers_cannot_connect_and_access_is_checked_while_connected() {
    let w = world(
        vec![Reply::text("one"), Reply::text("two")],
        Duration::from_secs(30),
    )
    .await;
    let addr = serve(&w).await;
    let stranger = w.h.login("mallory").await;
    let status = dial(addr, &stranger).await.expect_err("refused");
    assert_eq!(
        status, 403,
        "refused before the upgrade, as the REST API refuses outsiders"
    );

    let id = w.start("hello", json!({})).await;
    w.settled(&id).await;
    let chat = format!("ahp-chat:/{id}");
    let mut bob = Ahp::connect(addr, &w.bob).await;
    bob.initialize(json!([chat])).await;
    // Bob loses his grant; the next event closes his connection.
    w.call(
        &w.alice,
        "DELETE",
        "/api/v1/teams/acme/machines/dev/grants/bob@example.test",
        None,
    )
    .await;
    w.call(
        &w.alice,
        "POST",
        &format!("/api/v1/threads/{id}/messages"),
        Some(json!({"text": "more"})),
    )
    .await;
    loop {
        match bob.read().await {
            None => break,
            Some(frame) => assert_ne!(
                frame["method"], "action",
                "nothing after access ended: {frame}"
            ),
        }
    }

    // A client whose session ended is refused and disconnected.
    w.settled(&id).await;
    let mut alice = Ahp::connect(addr, &w.alice).await;
    alice.initialize(json!([chat])).await;
    let (status, _, _) =
        w.h.call_cli("POST", "/auth/logout", Some(&w.alice), None)
            .await;
    assert!(status.is_success(), "{status}");
    let model_requests = w.chat.requests().len();
    assert_eq!(model_requests, 2, "both authorized turns finished");
    // Revocation can close the socket before this write reaches the host.
    // No rejection echo is required after authority has ended.
    let _ = alice
        .ws
        .send(Message::Text(
            json!({"jsonrpc": "2.0", "method": "dispatchAction",
                   "params": {"channel": chat, "clientSeq": alice.next_seq,
                              "action": {"type": "chat/turnStarted", "turnId": "z",
                                         "startedAt": "2026-10-17T05:00:00.000Z",
                                         "message": {"text": "after sign-out", "origin": {"kind": "user"}}}}})
            .to_string()
            .into(),
        ))
        .await;
    assert!(
        alice.read().await.is_none(),
        "a revoked session closes before another data-bearing frame"
    );
    w.h.app.threads.idle_for_tests().await;
    assert_eq!(
        w.chat.requests().len(),
        model_requests,
        "the refused message reached no model"
    );
}

#[tokio::test]
async fn session_directories_resolve_before_the_first_turn_and_stay_consistent() {
    let w = world(
        vec![
            Reply::text("one"),
            Reply::text("two"),
            Reply::text("three"),
            Reply::text("four"),
        ],
        Duration::from_secs(30),
    )
    .await;
    let addr = serve(&w).await;
    let me = w.call(&w.alice, "GET", "/api/v1/me", None).await.1;
    let home = format!("/home/{}", me["login"].as_str().unwrap());
    let mut client = Ahp::connect(addr, &w.alice).await;
    client.initialize(json!(["ahp-root://"])).await;
    for (directories, expected) in [
        (None, home.clone()),
        (Some(json!([])), home.clone()),
        (Some(json!(["file://~"])), home.clone()),
        (Some(json!(["file://~/project"])), format!("{home}/project")),
    ] {
        let id = uuid::Uuid::new_v4();
        let session = format!("ahp-session:/{id}");
        let chat = format!("ahp-chat:/{id}");
        let mut params = json!({"channel": session});
        if let Some(directories) = directories {
            params["workingDirectories"] = directories;
        }
        let created = client.request("createSession", params).await;
        assert!(created.get("error").is_none(), "{created}");
        let expected_uris = json!([format!("file://{expected}")]);
        let added = client
            .inbox
            .iter()
            .find(|frame| {
                frame["method"] == "root/sessionAdded"
                    && frame["params"]["summary"]["resource"] == session
            })
            .unwrap();
        assert_eq!(
            added["params"]["summary"]["workingDirectories"],
            expected_uris
        );
        let pending = client.subscribe(&session).await;
        assert_eq!(pending["state"]["workingDirectories"], expected_uris);
        let list = client
            .request("listSessions", json!({"channel": "ahp-root://"}))
            .await;
        let summary = list["result"]["items"]
            .as_array()
            .unwrap()
            .iter()
            .find(|item| item["resource"] == session)
            .unwrap();
        assert_eq!(summary["workingDirectories"], expected_uris);
        client.subscribe(&chat).await;
        client
            .dispatch(
                &chat,
                json!({"type": "chat/turnStarted", "turnId": "first",
            "startedAt": "2026-10-17T05:00:00.000Z",
            "message": {"text": "hello", "origin": {"kind": "user"}}}),
            )
            .await;
        client
            .actions_until(|a| kind(a) == "chat/turnComplete" && a["channel"] == chat)
            .await;
        assert_eq!(w.thread(&id.to_string()).await["workdir"], expected);
        assert_eq!(
            client.subscribe(&session).await["state"]["workingDirectories"],
            expected_uris
        );
        // A new connection rebuilds its projector from the stored thread.
        let mut fresh = Ahp::connect(addr, &w.alice).await;
        fresh.initialize(json!([])).await;
        assert_eq!(
            fresh.subscribe(&session).await["state"]["workingDirectories"],
            expected_uris
        );
    }
}

#[tokio::test]
async fn a_token_cannot_approve_over_the_socket() {
    let w = world(
        vec![
            Reply::tool("d1", "deploy", json!({"env": "prod"})),
            Reply::text("deployed").expecting("deployed prod"),
        ],
        Duration::from_secs(30),
    )
    .await;
    let addr = serve(&w).await;
    let id = w.start("ship it", json!({})).await;
    w.settled(&id).await;
    let chat = format!("ahp-chat:/{id}");
    let mut token = Ahp::connect(addr, &w.alice).await;
    token.initialize(json!([])).await;
    let snapshot = chat_of(&token.subscribe(&chat).await);
    let turn = snapshot.active_turn.clone().expect("the paused run");
    let seq = token
        .dispatch(
            &chat,
            json!({"type": "chat/toolCallConfirmed", "turnId": turn.id, "toolCallId": "d1",
                   "approved": true, "confirmed": "user-action"}),
        )
        .await;
    let refused = token.action().await;
    assert_eq!(refused["origin"]["clientSeq"], seq);
    assert!(
        refused["rejectionReason"]
            .as_str()
            .unwrap()
            .contains("needs a browser"),
        "{refused}"
    );
    assert_eq!(w.call_state(&id, "d1").await, "pending_approval");
    assert_eq!(w.deploys.load(Ordering::SeqCst), 0);
}
