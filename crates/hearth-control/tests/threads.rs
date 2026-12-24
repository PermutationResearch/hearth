//! Threads, chat only (Threads plan piece 2): the journal, streaming, the
//! OptChat memory, the ledger, cancel, the token budget and recovery after
//! the control plane stops. Models are scripted servers (hearth-testmodel).

use crate::common;

use std::time::Duration;

use axum::Router;
use axum::body::Body;
use axum::http::{Request, StatusCode};
use common::harness::Harness;
use hearth_control::models::{ModelConfig, ModelKind, Models};
use hearth_control::threads::Threads;
use hearth_testmodel::{Reply, ScriptedModel, Usage};
use http_body_util::BodyExt;
use serde_json::{Value, json};
use tower::ServiceExt;

fn model(name: &str, server: &ScriptedModel) -> ModelConfig {
    ModelConfig {
        name: name.into(),
        kind: ModelKind::OpenaiCompatible,
        base_url: server.base_url(),
        model: format!("{name}-v1"),
        key_file: None,
        input_usd_per_mtok: 3.0,
        output_usd_per_mtok: 15.0,
        cache_read_usd_per_mtok: 0.3,
        cache_write_usd_per_mtok: 3.75,
        context_window_tokens: Some(32_000),
        max_output_tokens: 1024,
        timeout_secs: 10,
        prompt_cache: None,
    }
}

fn usage() -> Usage {
    Usage {
        input_tokens: 1200,
        output_tokens: 40,
        cache_read_tokens: 1000,
        cache_write_tokens: 0,
    }
}

struct World {
    h: Harness,
    chat: ScriptedModel,
    compressor: ScriptedModel,
    alice: String,
    bob: String,
}

/// Team acme: alice (member) owns machine `dev`; bob is a member with a
/// viewer grant on it.
async fn world(chat: Vec<Reply>, compress: Vec<Reply>, lease: Duration) -> World {
    let chat = ScriptedModel::start(chat).await.unwrap();
    let compressor = ScriptedModel::start(compress).await.unwrap();
    let configs = vec![model("chat", &chat), model("small", &compressor)];
    let h = Harness::with_threads(move |pool| {
        Threads::new(
            pool,
            Models::from_config(&configs, Some("chat"), Some("small")).unwrap(),
            lease,
        )
    })
    .await;
    let admin = h.login("root-admin").await;
    let alice = h.login("alice").await;
    let bob = h.login("bob").await;
    let b = |t: &str| format!("Bearer {t}");
    h.send(
        "POST",
        "/api/v1/teams",
        &[("authorization", &b(&admin))],
        Some(json!({"slug": "acme", "name": "Acme"})),
    )
    .await;
    for email in ["alice@example.test", "bob@example.test"] {
        h.send(
            "POST",
            "/api/v1/teams/acme/members",
            &[("authorization", &b(&admin))],
            Some(json!({"email": email, "role": "member"})),
        )
        .await;
    }
    let (status, m, _) = h
        .send(
            "POST",
            "/api/v1/teams/acme/machines",
            &[("authorization", &b(&alice))],
            Some(json!({"name": "dev", "image": "ubuntu"})),
        )
        .await;
    assert_eq!(status, StatusCode::CREATED, "{m}");
    h.send(
        "PUT",
        "/api/v1/teams/acme/machines/dev/grants/bob@example.test",
        &[("authorization", &b(&alice))],
        Some(json!({"role": "viewer"})),
    )
    .await;
    World {
        h,
        chat,
        compressor,
        alice,
        bob,
    }
}

impl World {
    async fn call(
        &self,
        token: &str,
        method: &str,
        uri: &str,
        body: Option<Value>,
    ) -> (StatusCode, Value) {
        let (status, value, _) = self
            .h
            .send(
                method,
                uri,
                &[("authorization", &format!("Bearer {token}"))],
                body,
            )
            .await;
        (status, value)
    }

    async fn start(&self, message: &str, extra: Value) -> String {
        // Auto unless `extra` says otherwise: a person's thread starts in ask.
        let mut body = json!({"message": message, "mode": "auto"});
        body.as_object_mut()
            .unwrap()
            .extend(extra.as_object().unwrap().clone());
        let (status, thread) = self
            .call(
                &self.alice,
                "POST",
                "/api/v1/teams/acme/machines/dev/threads",
                Some(body),
            )
            .await;
        assert_eq!(status, StatusCode::CREATED, "{thread}");
        thread["id"].as_str().unwrap().to_owned()
    }

    async fn settled(&self, id: &str) -> Value {
        self.h.app.threads.idle_for_tests().await;
        self.call(&self.alice, "GET", &format!("/api/v1/threads/{id}"), None)
            .await
            .1
    }

    async fn kinds(&self, id: &str) -> Vec<String> {
        let client = self.h.db.connect().await;
        client
            .query(
                "SELECT kind FROM thread_events WHERE thread_id = $1::text::uuid ORDER BY seq",
                &[&id],
            )
            .await
            .unwrap()
            .iter()
            .map(|r| r.get(0))
            .collect()
    }

    async fn calls(&self, id: &str) -> Vec<Value> {
        self.call(
            &self.alice,
            "GET",
            &format!("/api/v1/threads/{id}/model-calls"),
            None,
        )
        .await
        .1
        .as_array()
        .unwrap()
        .clone()
    }
}

/// A thread's SSE stream, read one event at a time.
struct Stream {
    body: Body,
    buffer: String,
    deadline: tokio::time::Instant,
}

impl Stream {
    async fn open(router: Router, token: &str, uri: &str) -> Stream {
        let request = Request::builder()
            .uri(uri)
            .header("authorization", format!("Bearer {token}"))
            .body(Body::empty())
            .unwrap();
        let response = router.oneshot(request).await.unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        assert_eq!(response.headers()["content-type"], "text/event-stream");
        Stream {
            body: response.into_body(),
            buffer: String::new(),
            deadline: tokio::time::Instant::now() + Duration::from_secs(30),
        }
    }

    /// The next event's name and data (keep-alive comments are skipped).
    async fn next(&mut self) -> (String, Value) {
        loop {
            while let Some(end) = self.buffer.find("\n\n") {
                let block: String = self.buffer.drain(..end + 2).collect();
                let mut name = String::new();
                let mut data = String::new();
                for line in block.lines() {
                    if let Some(v) = line.strip_prefix("event: ") {
                        name = v.to_owned();
                    } else if let Some(v) = line.strip_prefix("data: ") {
                        data.push_str(v);
                    }
                }
                if name.is_empty() {
                    continue; // keep-alive comment
                }
                let value = serde_json::from_str(&data).unwrap_or(Value::String(data));
                return (name, value);
            }
            let frame = tokio::time::timeout_at(self.deadline, self.body.frame())
                .await
                .expect("the stream stalled")
                .expect("the stream ended early")
                .unwrap();
            if let Ok(data) = frame.into_data() {
                self.buffer.push_str(&String::from_utf8_lossy(&data));
            }
        }
    }
}

/// Read a thread's SSE stream until an event of kind `until` (or `resync`).
async fn sse(
    router: Router,
    token: String,
    uri: String,
    until: &'static str,
) -> Vec<(String, Value)> {
    let mut stream = Stream::open(router, &token, &uri).await;
    let mut events = Vec::new();
    loop {
        let (name, value) = stream.next().await;
        let done = name == "resync" || value["kind"] == until;
        events.push((name, value));
        if done {
            return events;
        }
    }
}

/// Follow `id` from the start until its model streams (after the stored
/// reply `after`, when given), then go away, as a client whose connection
/// drops mid-reply. Returns the last stored event it had, to reconnect after.
async fn drop_mid_reply(w: &World, id: &str, after: Option<&str>) -> i64 {
    let uri = format!("/api/v1/threads/{id}/events?after=0");
    let mut stream = Stream::open(w.h.router.clone(), &w.alice, &uri).await;
    let (mut last, mut past) = (0, after.is_none());
    loop {
        match stream.next().await {
            (name, value) if name == "event" => {
                last = value["seq"].as_i64().unwrap();
                past |= value["kind"] == "assistant.message"
                    && after.is_some_and(|text| value["payload"]["text"] == text);
            }
            (name, _) if name == "delta" && past => return last,
            _ => {}
        }
    }
}

/// Reconnect after `last` and read until the reply `text` is stored: what
/// came live before it (`partial` and `delta` events).
async fn reconnect_until_stored(
    w: &World,
    id: &str,
    last: i64,
    text: &str,
) -> Vec<(String, Value)> {
    let uri = format!("/api/v1/threads/{id}/events?after={last}");
    let mut stream = Stream::open(w.h.router.clone(), &w.alice, &uri).await;
    let mut live = Vec::new();
    loop {
        let (name, value) = stream.next().await;
        if value["kind"] == "assistant.message" && value["payload"]["text"] == text {
            return live;
        }
        if name == "partial" || name == "delta" {
            live.push((name, value));
        }
    }
}

/// The text a client shows from `live`: a `partial` replaces, a `delta` adds.
fn shown(live: &[(String, Value)]) -> String {
    let mut text = String::new();
    for (name, value) in live {
        if name == "partial" {
            text.clear();
        }
        text.push_str(value["text"].as_str().unwrap());
    }
    text
}

#[tokio::test]
async fn a_client_that_reconnects_mid_reply_gets_the_reply_so_far() {
    let reply = "One, two, three, four, five, six, seven, eight, nine, ten.";
    let w = world(
        vec![Reply::text(reply).with_usage(usage()).slow(400)],
        vec![],
        Duration::from_secs(30),
    )
    .await;
    let id = w.start("count to ten", json!({})).await;
    let last = drop_mid_reply(&w, &id, None).await;
    let live = reconnect_until_stored(&w, &id, last, reply).await;
    w.settled(&id).await;

    assert_eq!(
        live.first().map(|(name, _)| name.as_str()),
        Some("partial"),
        "the reply so far comes first: {live:?}"
    );
    assert_eq!(live.iter().filter(|(name, _)| name == "partial").count(), 1);
    assert!(!live[0].1["text"].as_str().unwrap().is_empty());
    assert_eq!(shown(&live), reply, "the whole reply, once: {live:?}");
}

#[tokio::test]
async fn the_reply_so_far_holds_only_the_reply_in_progress() {
    let second = "Eleven, twelve, thirteen, fourteen, fifteen, sixteen.";
    // One turn, so one run streams both replies: the first asks for a tool.
    let w = world(
        vec![
            Reply::text("FIRST-ANSWER")
                .and_tool("d1", "date", json!({}))
                .with_usage(usage()),
            Reply::text(second).with_usage(usage()).slow(400),
        ],
        vec![],
        Duration::from_secs(30),
    )
    .await;
    let id = w.start("count to ten", json!({})).await;
    let last = drop_mid_reply(&w, &id, Some("FIRST-ANSWER")).await;
    let live = reconnect_until_stored(&w, &id, last, second).await;
    w.settled(&id).await;

    assert_eq!(live.first().map(|(name, _)| name.as_str()), Some("partial"));
    assert_eq!(shown(&live), second, "{live:?}");
}

#[tokio::test]
async fn a_turn_streams_to_clients_and_is_journaled_and_metered() {
    let reply = "Hello Alice. The build fails because the rounding test expects half-up.";
    let w = world(
        vec![Reply::text(reply).with_usage(usage()).slow(10)],
        vec![],
        Duration::from_secs(30),
    )
    .await;
    let id = w.start("hello, why does the build fail?", json!({})).await;
    let events = sse(
        w.h.router.clone(),
        w.alice.clone(),
        format!("/api/v1/threads/{id}/events?after=0"),
        "turn.completed",
    )
    .await;

    let stored: Vec<&str> = events
        .iter()
        .filter(|(name, _)| name == "event")
        .map(|(_, e)| e["kind"].as_str().unwrap())
        .collect();
    assert_eq!(
        stored,
        [
            "thread.created",
            "user.message",
            "turn.started",
            "context.request",
            "assistant.message",
            "turn.completed"
        ]
    );
    let seqs: Vec<i64> = events
        .iter()
        .filter(|(n, _)| n == "event")
        .map(|(_, e)| e["seq"].as_i64().unwrap())
        .collect();
    assert_eq!(
        seqs,
        [1, 2, 3, 4, 5, 6],
        "the journal is dense and in order"
    );
    let deltas: String = events
        .iter()
        .filter(|(name, _)| name == "delta")
        .map(|(_, d)| d["text"].as_str().unwrap())
        .collect();
    assert!(
        events.iter().filter(|(n, _)| n == "delta").count() >= 2,
        "the text streams in pieces"
    );
    assert_eq!(deltas, reply, "the streamed pieces make the whole answer");

    let thread = w.settled(&id).await;
    assert_eq!(thread["state"], "idle");
    assert_eq!(
        thread["tokens_used"], 1240,
        "every input token, cached or not, plus output"
    );

    let calls = w.calls(&id).await;
    assert_eq!(calls.len(), 1);
    assert_eq!(calls[0]["purpose"], "turn");
    assert_eq!(calls[0]["outcome"], "ok");
    assert_eq!(calls[0]["cache_read_tokens"], 1000);
    // 200 uncached × $3 + 40 × $15 + 1000 cached × $0.30, per million tokens.
    assert_eq!(calls[0]["cost_micros"], 1500);

    let request = &w.chat.requests()[0].body;
    assert!(
        request["messages"][0]["content"]
            .as_str()
            .unwrap()
            .contains("## Thread memory")
    );
    assert_eq!(
        request["messages"][1]["content"], "<chat>\n</chat>\n\nhello, why does the build fail?",
        "a new thread's view is empty; the message follows it"
    );
}

#[tokio::test]
async fn the_memory_carries_the_thread_and_long_messages_are_summarized() {
    let long = format!(
        "Here is the full log: {}",
        "error[E0308]: mismatched types ".repeat(40)
    );
    let w = world(
        vec![
            Reply::text("Short answer one."),
            Reply::text("Short answer two.").expecting("0+1|user: first question"),
            Reply::text("Third.").expecting("SUMMARY-OF-THE-LOG"),
        ],
        vec![
            Reply::text(
                "user: pasted a build log full of E0308 mismatched types; SUMMARY-OF-THE-LOG",
            )
            .expecting("Write this message as one line"),
        ],
        Duration::from_secs(30),
    )
    .await;
    let id = w.start("first question", json!({})).await;
    w.settled(&id).await;
    w.call(
        &w.alice,
        "POST",
        &format!("/api/v1/threads/{id}/messages"),
        Some(json!({"text": long})),
    )
    .await;
    w.settled(&id).await;
    let (status, _) = w
        .call(
            &w.alice,
            "POST",
            &format!("/api/v1/threads/{id}/messages"),
            Some(json!({"text": "and now?"})),
        )
        .await;
    assert_eq!(status, StatusCode::ACCEPTED);
    w.settled(&id).await;

    assert_eq!(
        w.chat.remaining(),
        0,
        "every scripted turn was asked for, with its expected memory"
    );
    let third = w.chat.requests()[2].body["messages"][1]["content"]
        .as_str()
        .unwrap()
        .to_owned();
    assert!(
        third.starts_with("<chat>\n0+1|user: first question\n1+1|talk: Short answer one.\n"),
        "{third}"
    );
    assert!(
        !third.contains("E0308]: mismatched types error"),
        "the long message is summarized, not pasted"
    );
    let purposes: Vec<String> = w
        .calls(&id)
        .await
        .iter()
        .map(|c| c["purpose"].as_str().unwrap().to_owned())
        .collect();
    assert_eq!(purposes, ["turn", "turn", "compress", "turn"]);
    assert_eq!(w.compressor.requests().len(), 1);
    let lifecycle = sse(
        w.h.router.clone(),
        w.alice.clone(),
        format!("/api/v1/threads/{id}/events?after=0"),
        "context.compaction",
    )
    .await;
    let started = lifecycle
        .iter()
        .find(|(_, event)| event["kind"] == "context.compaction")
        .unwrap();
    assert_eq!(started.1["payload"]["state"], "started");
    let after = started.1["seq"].as_i64().unwrap();
    let lifecycle = sse(
        w.h.router.clone(),
        w.alice.clone(),
        format!("/api/v1/threads/{id}/events?after={after}"),
        "context.compaction",
    )
    .await;
    let installed = lifecycle
        .iter()
        .find(|(_, event)| event["kind"] == "context.compaction")
        .unwrap();
    assert_eq!(installed.1["payload"]["state"], "installed");
    assert_eq!(
        installed.1["payload"]["model_call"],
        started.1["payload"]["model_call"]
    );
    assert_eq!(installed.1["payload"]["scope"], "memory_part");
    assert!(installed.1["payload"]["summary_bytes"].as_u64().unwrap() > 0);
    assert!(
        installed.1["payload"]["source_bytes"].as_u64().unwrap()
            > installed.1["payload"]["summary_bytes"].as_u64().unwrap()
    );
}

#[tokio::test]
async fn a_compressor_that_keeps_failing_leaves_a_fixed_cut() {
    let long = "x".repeat(2_000);
    let w = world(
        vec![
            Reply::text("one"),
            Reply::text("two"),
            Reply::text("three").expecting("[cut: the compressor kept failing]"),
        ],
        (0..10).map(|_| Reply::error(429, "rate limited")).collect(),
        Duration::from_secs(30),
    )
    .await;
    let id = w.start("hi", json!({})).await;
    w.settled(&id).await;
    w.call(
        &w.alice,
        "POST",
        &format!("/api/v1/threads/{id}/messages"),
        Some(json!({"text": long})),
    )
    .await;
    w.settled(&id).await;
    w.call(
        &w.alice,
        "POST",
        &format!("/api/v1/threads/{id}/messages"),
        Some(json!({"text": "go on"})),
    )
    .await;
    let thread = w.settled(&id).await;
    assert_eq!(thread["state"], "idle");
    assert_eq!(w.compressor.requests().len(), 10, "ten tries, then the cut");
    let outcomes: Vec<Value> = w
        .calls(&id)
        .await
        .iter()
        .filter(|c| c["purpose"] == "compress")
        .map(|c| c["outcome"].clone())
        .collect();
    assert_eq!(outcomes, vec![json!("error"); 10]);
    let mut cursor = 0;
    let mut states = Vec::new();
    for _ in 0..21 {
        let events = sse(
            w.h.router.clone(),
            w.alice.clone(),
            format!("/api/v1/threads/{id}/events?after={cursor}"),
            "context.compaction",
        )
        .await;
        let event = &events
            .iter()
            .find(|(_, event)| event["kind"] == "context.compaction")
            .unwrap()
            .1;
        cursor = event["seq"].as_i64().unwrap();
        states.push(event["payload"]["state"].as_str().unwrap().to_owned());
        if event["payload"]["state"] == "failed" {
            assert!(!event["payload"]["error"].as_str().unwrap().is_empty());
        }
    }
    assert_eq!(
        states.iter().filter(|state| *state == "started").count(),
        10
    );
    assert_eq!(states.iter().filter(|state| *state == "failed").count(), 10);
    assert_eq!(states.last().unwrap(), "fallback");
    assert!(
        !states.iter().any(|state| state == "installed"),
        "a failed summary must not be reported as installed"
    );
    assert_eq!(w.chat.remaining(), 0);
}

#[tokio::test]
async fn a_running_turn_can_be_cancelled() {
    let slow = Reply::text("word ".repeat(80)).slow(100); // ~2.6 s of streaming
    let w = world(
        vec![slow, Reply::text("after the cancel")],
        vec![],
        Duration::from_secs(30),
    )
    .await;
    let id = w.start("write a lot", json!({})).await;
    let stream = tokio::spawn(sse(
        w.h.router.clone(),
        w.bob.clone(),
        format!("/api/v1/threads/{id}/events"),
        "turn.cancelled",
    ));
    // Wait until the model call is under way.
    for _ in 0..100 {
        if !w.chat.requests().is_empty() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    tokio::time::sleep(Duration::from_millis(250)).await;
    let (status, body) = w
        .call(
            &w.alice,
            "POST",
            &format!("/api/v1/threads/{id}/cancel"),
            None,
        )
        .await;
    assert_eq!(status, StatusCode::ACCEPTED, "{body}");
    let events = stream.await.unwrap();
    let cancelled = events
        .iter()
        .find(|(_, e)| e["kind"] == "turn.cancelled")
        .unwrap();
    assert_eq!(
        cancelled.1["actor_kind"], "user",
        "the person who cancelled is on record"
    );
    assert!(
        events.iter().any(|(n, _)| n == "delta"),
        "it was streaming when cancelled"
    );
    assert!(!events.iter().any(|(_, e)| e["kind"] == "assistant.message"));

    let thread = w.settled(&id).await;
    assert_eq!(thread["state"], "idle");
    assert_eq!(w.calls(&id).await[0]["outcome"], "cancelled");
    let (status, _) = w
        .call(
            &w.alice,
            "POST",
            &format!("/api/v1/threads/{id}/cancel"),
            None,
        )
        .await;
    assert_eq!(status, StatusCode::CONFLICT, "nothing left to cancel");
    w.call(
        &w.alice,
        "POST",
        &format!("/api/v1/threads/{id}/messages"),
        Some(json!({"text": "short please"})),
    )
    .await;
    w.settled(&id).await;
    assert_eq!(w.kinds(&id).await.last().unwrap(), "turn.completed");
}

#[tokio::test]
async fn a_thread_stops_at_its_token_budget_until_it_is_raised() {
    let w = world(
        vec![
            Reply::text("first").with_usage(usage()),
            Reply::text("after the raise"),
        ],
        vec![],
        Duration::from_secs(30),
    )
    .await;
    let id = w.start("hi", json!({"token_budget": 1000})).await;
    assert_eq!(w.settled(&id).await["tokens_used"], 1240);
    w.call(
        &w.alice,
        "POST",
        &format!("/api/v1/threads/{id}/messages"),
        Some(json!({"text": "more"})),
    )
    .await;
    let thread = w.settled(&id).await;
    assert_eq!(thread["state"], "waiting_budget");
    assert_eq!(w.kinds(&id).await.last().unwrap(), "turn.stopped");
    assert_eq!(w.chat.requests().len(), 1, "no model call past the budget");
    let (status, body) = w
        .call(
            &w.alice,
            "POST",
            &format!("/api/v1/threads/{id}/messages"),
            Some(json!({"text": "please"})),
        )
        .await;
    assert_eq!(status, StatusCode::CONFLICT, "{body}");
    assert!(body["error"].as_str().unwrap().contains("budget"));

    let (status, thread) = w
        .call(
            &w.alice,
            "PATCH",
            &format!("/api/v1/threads/{id}"),
            Some(json!({"token_budget": 10_000})),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{thread}");
    assert_eq!(thread["state"], "idle");
    w.call(
        &w.alice,
        "POST",
        &format!("/api/v1/threads/{id}/messages"),
        Some(json!({"text": "go on"})),
    )
    .await;
    w.settled(&id).await;
    assert_eq!(w.chat.requests().len(), 2);
    assert_eq!(w.kinds(&id).await.last().unwrap(), "turn.completed");
}

#[tokio::test]
async fn an_interrupted_model_call_waits_for_new_person_work_instead_of_being_reissued() {
    let lease = Duration::from_millis(1500);
    let slow = Reply::text("a slow answer that never arrives ".repeat(10)).slow(150);
    let w = world(
        vec![
            slow,
            Reply::text("the answer, after the restart").with_usage(usage()),
        ],
        vec![],
        lease,
    )
    .await;
    let id = w.start("hello", json!({})).await;
    for _ in 0..100 {
        if !w.chat.requests().is_empty() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    w.h.app.threads.crash_for_tests().await;

    // Another control plane over the same database.
    let configs = vec![model("chat", &w.chat), model("small", &w.compressor)];
    let next = Threads::new(
        w.h.db.pool.clone(),
        Models::from_config(&configs, Some("chat"), Some("small")).unwrap(),
        lease,
    );
    assert_eq!(
        next.recover().await.unwrap(),
        0,
        "the lease has not expired yet"
    );
    tokio::time::sleep(lease + Duration::from_millis(300)).await;
    assert_eq!(next.recover().await.unwrap(), 1);
    next.idle_for_tests().await;
    assert_eq!(next.recover().await.unwrap(), 0, "taken over once");

    let kinds = w.kinds(&id).await;
    assert!(kinds.iter().any(|kind| kind == "model.uncertain"));
    assert_eq!(kinds.last().unwrap(), "turn.failed");
    assert!(!kinds.iter().any(|kind| matches!(
        kind.as_str(),
        "assistant.message" | "tool.started" | "tool.result"
    )));
    assert_eq!(
        w.chat.requests().len(),
        1,
        "an interrupted model operation must not be replayed"
    );
    assert_eq!(w.calls(&id).await[0]["outcome"], "abandoned");
    assert_eq!(w.settled(&id).await["tokens_used"], 0);
    let (status, body) = w
        .call(
            &w.alice,
            "POST",
            &format!("/api/v1/threads/{id}/messages"),
            Some(json!({"text":"start new work after reviewing the interruption"})),
        )
        .await;
    assert_eq!(status, StatusCode::ACCEPTED, "{body}");
    w.settled(&id).await;
    let outcomes: Vec<Value> = w
        .calls(&id)
        .await
        .iter()
        .map(|c| c["outcome"].clone())
        .collect();
    assert_eq!(
        outcomes,
        [json!("abandoned"), json!("ok")],
        "both attempts are on record"
    );
    let requests = w.chat.requests();
    assert_eq!(requests.len(), 2);
    assert_ne!(
        requests[0].body["messages"], requests[1].body["messages"],
        "only the explicit new ask starts another model operation"
    );
    let thread = w
        .call(&w.alice, "GET", &format!("/api/v1/threads/{id}"), None)
        .await
        .1;
    assert_eq!(thread["state"], "idle");
    assert_eq!(thread["tokens_used"], 1240);
}

#[tokio::test]
async fn viewers_watch_threads_but_only_editors_steer_them() {
    let w = world(vec![Reply::text("hi")], vec![], Duration::from_secs(30)).await;
    let id = w.start("hello", json!({})).await;
    w.settled(&id).await;
    let (status, _) = w
        .call(&w.bob, "GET", &format!("/api/v1/threads/{id}"), None)
        .await;
    assert_eq!(status, StatusCode::OK, "a viewer sees the thread");
    let events = sse(
        w.h.router.clone(),
        w.bob.clone(),
        format!("/api/v1/threads/{id}/events"),
        "turn.completed",
    )
    .await;
    assert_eq!(
        events.last().unwrap().1["kind"],
        "turn.completed",
        "and its events"
    );
    for (method, uri, body) in [
        (
            "POST",
            format!("/api/v1/threads/{id}/messages"),
            Some(json!({"text": "x"})),
        ),
        ("POST", format!("/api/v1/threads/{id}/cancel"), None),
        (
            "PATCH",
            format!("/api/v1/threads/{id}"),
            Some(json!({"token_budget": 5})),
        ),
        (
            "POST",
            "/api/v1/teams/acme/machines/dev/threads".to_owned(),
            Some(json!({"message": "x"})),
        ),
    ] {
        let (status, body) = w.call(&w.bob, method, &uri, body).await;
        assert_eq!(status, StatusCode::FORBIDDEN, "{method} {uri}: {body}");
    }
    let carol = w.h.login("carol").await;
    let (status, _) = w
        .call(&carol, "GET", &format!("/api/v1/threads/{id}"), None)
        .await;
    assert_eq!(status, StatusCode::FORBIDDEN, "not a member");
    let client = w.h.db.connect().await;
    let actions: Vec<String> = client
        .query(
            "SELECT action || ':' || outcome FROM audit_events WHERE action LIKE 'thread.%' ORDER BY id",
            &[],
        )
        .await
        .unwrap()
        .iter()
        .map(|r| r.get(0))
        .collect();
    assert!(
        actions.contains(&"thread.create:ok".to_owned()),
        "{actions:?}"
    );
    assert!(
        actions.contains(&"thread.message:denied".to_owned()),
        "{actions:?}"
    );
}

#[tokio::test]
async fn a_thread_needs_a_configured_model() {
    let h = Harness::new().await;
    let admin = h.login("root-admin").await;
    let alice = h.login("alice").await;
    let b = |t: &str| format!("Bearer {t}");
    h.send(
        "POST",
        "/api/v1/teams",
        &[("authorization", &b(&admin))],
        Some(json!({"slug": "acme", "name": "Acme"})),
    )
    .await;
    h.send(
        "POST",
        "/api/v1/teams/acme/members",
        &[("authorization", &b(&admin))],
        Some(json!({"email": "alice@example.test", "role": "member"})),
    )
    .await;
    h.send(
        "POST",
        "/api/v1/teams/acme/machines",
        &[("authorization", &b(&alice))],
        Some(json!({"name": "dev", "image": "ubuntu"})),
    )
    .await;
    let (status, body, _) = h
        .send(
            "POST",
            "/api/v1/teams/acme/machines/dev/threads",
            &[("authorization", &b(&alice))],
            Some(json!({"message": "hi"})),
        )
        .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    assert!(body["error"].as_str().unwrap().contains("no model"));
}

#[tokio::test]
async fn the_journal_and_the_ledger_cannot_be_rewritten() {
    let w = world(vec![Reply::text("hi")], vec![], Duration::from_secs(30)).await;
    let id = w.start("hello", json!({})).await;
    w.settled(&id).await;
    let client = w.h.db.connect().await;
    for (sql, why) in [
        (
            "UPDATE thread_events SET payload = '{}' WHERE thread_id = $1::text::uuid",
            "events are append-only",
        ),
        (
            "DELETE FROM thread_events WHERE thread_id = $1::text::uuid",
            "events are append-only",
        ),
        (
            "INSERT INTO thread_events (thread_id, seq, actor_kind, kind) VALUES ($1::text::uuid, 99, 'system', 'x')",
            "the journal is dense",
        ),
        (
            "UPDATE thread_memory_log SET text = 'x' WHERE thread_id = $1::text::uuid",
            "the memory log is append-only",
        ),
        (
            "UPDATE model_calls SET cost_micros = 0 WHERE thread_id = $1::text::uuid",
            "a finished ledger row never changes",
        ),
    ] {
        assert!(client.execute(sql, &[&id]).await.is_err(), "{why}: {sql}");
    }
}

#[tokio::test]
async fn legacy_recovery_does_not_complete_a_previously_recorded_answer_or_change_memory() {
    let w = world(
        vec![Reply::text("first answer")],
        vec![],
        Duration::from_secs(30),
    )
    .await;
    // Explicit directories on new threads keep their behavior after cutover.
    let id = w.start("first", json!({"workdir": "/root/project"})).await;
    let original = w.settled(&id).await;
    assert_eq!(original["requires_workspace_migration"], false);
    assert_eq!(original["workdir"], "/root/project");
    let mut client = w.h.db.connect().await;
    let memory: Value = client
        .query_one(
            "SELECT jsonb_agg(to_jsonb(l) ORDER BY seq) FROM thread_memory_log l
         WHERE thread_id = $1::text::uuid",
            &[&id],
        )
        .await
        .unwrap()
        .get(0);
    // Stand in for a pre-cutover process that recorded its last answer but
    // stopped before completing the run. Recovery must not call it success.
    let tx = client.transaction().await.unwrap();
    tx.execute(
        "UPDATE threads SET requires_workspace_migration = true, state = 'running',
            lease_owner = 'old-control', lease_expires_at = now() - interval '1 minute'
         WHERE id = $1::text::uuid",
        &[&id],
    )
    .await
    .unwrap();
    for (kind, payload) in [
        ("user.message", json!({"text": "unfinished turn"})),
        ("turn.started", json!({})),
        (
            "assistant.message",
            json!({"text": "old recorded answer", "tool_calls": []}),
        ),
    ] {
        let counter = tx
            .query_one(
                "UPDATE machine_event_counters SET seq = seq + 1
             WHERE machine_id = (SELECT machine_id FROM threads WHERE id = $1::text::uuid)
             RETURNING machine_id, seq",
                &[&id],
            )
            .await
            .unwrap();
        tx.execute(
            "INSERT INTO thread_events (thread_id, seq, machine_id, machine_seq, actor_kind, kind, payload)
             SELECT id, (SELECT max(seq) + 1 FROM thread_events WHERE thread_id = t.id),
                $2, $3, 'system', $4, $5 FROM threads t WHERE id = $1::text::uuid",
            &[&id, &counter.get::<_, uuid::Uuid>(0), &counter.get::<_, i64>(1), &kind, &payload],
        ).await.unwrap();
    }
    tx.commit().await.unwrap();
    let before_calls = w.calls(&id).await;
    assert_eq!(w.h.app.threads.recover().await.unwrap(), 1);
    let retired = w.settled(&id).await;
    assert_eq!(retired["state"], "stopped");
    assert_eq!(retired["workdir"], "/root/project");
    assert_eq!(retired["started_by"], original["started_by"]);
    assert_eq!(retired["tokens_used"], original["tokens_used"]);
    let kinds = w.kinds(&id).await;
    assert_eq!(kinds.last().unwrap(), "turn.stopped");
    assert_eq!(
        kinds
            .iter()
            .filter(|kind| kind.as_str() == "turn.completed")
            .count(),
        1
    );
    assert_eq!(
        w.calls(&id).await,
        before_calls,
        "no new ledger entries or billing"
    );
    assert_eq!(w.chat.requests().len(), 1);
    assert!(w.compressor.requests().is_empty());
    let after: Value = client
        .query_one(
            "SELECT jsonb_agg(to_jsonb(l) ORDER BY seq) FROM thread_memory_log l
         WHERE thread_id = $1::text::uuid",
            &[&id],
        )
        .await
        .unwrap()
        .get(0);
    assert_eq!(after, memory, "the old conversation's memory stays intact");
}

#[tokio::test]
async fn provider_selection_defaults_to_builtin_and_is_immutable() {
    let w = world(
        vec![Reply::text("builtin answer").with_usage(usage())],
        vec![],
        Duration::from_secs(30),
    )
    .await;
    let id = w.start("hello", json!({})).await;
    let thread = w.settled(&id).await;
    assert_eq!(
        thread["provider"], "builtin",
        "legacy clients retain the built-in driver: {thread}"
    );
    assert_eq!(
        thread["provider_binding"]["snapshot"]["descriptor"]["id"],
        "builtin"
    );
    let binding = thread["provider_binding"].clone();
    assert!(
        binding["digest"]
            .as_str()
            .is_some_and(|s| s.starts_with("sha256:") && s.len() == 71),
        "binding includes an immutable snapshot digest: {binding}"
    );
    let (status, _) = w
        .call(
            &w.alice,
            "PATCH",
            &format!("/api/v1/threads/{id}"),
            Some(json!({"provider":"codex"})),
        )
        .await;
    assert!(
        !status.is_success(),
        "provider changes require a new thread"
    );
    let current = w
        .call(&w.alice, "GET", &format!("/api/v1/threads/{id}"), None)
        .await
        .1;
    assert_eq!(current["provider_binding"], binding);
    let db = w.h.db.connect().await;
    let err = db
        .execute(
            "UPDATE threads SET model = 'different-route' WHERE id = $1::text::uuid",
            &[&id],
        )
        .await
        .unwrap_err();
    assert!(
        err.to_string().contains("db error"),
        "binding update refused at the storage boundary: {err}"
    );
    assert_eq!(w.chat.requests().len(), 1);
}

#[tokio::test]
async fn provider_selection_rejects_unknown_and_unqualified_before_allocation() {
    let w = world(vec![], vec![], Duration::from_secs(30)).await;
    for provider in ["untrusted-path", "codex", "claude_agent"] {
        let (status, body) = w
            .call(
                &w.alice,
                "POST",
                "/api/v1/teams/acme/machines/dev/threads",
                Some(json!({"message":"hello","provider":provider})),
            )
            .await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{provider}: {body}");
        assert!(
            body["error"]
                .as_str()
                .is_some_and(|s| s.contains("provider")),
            "specific provider refusal: {body}"
        );
    }
    let db = w.h.db.connect().await;
    let allocated: i64 = db
        .query_one("SELECT count(*) FROM threads", &[])
        .await
        .unwrap()
        .get(0);
    assert_eq!(
        allocated, 0,
        "rejected providers allocate no threads or sessions"
    );
    assert!(w.chat.requests().is_empty());
}

#[tokio::test]
async fn provider_discovery_is_authenticated_and_reports_unavailable_reasons() {
    let w = world(vec![], vec![], Duration::from_secs(30)).await;
    let path = "/api/v1/teams/acme/machines/dev/providers";
    let (status, body) = w.call(&w.alice, "GET", path, None).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let rows = body.as_array().expect("provider descriptors");
    assert!(
        rows.iter()
            .any(|p| p["id"] == "builtin" && p["availability"]["state"] == "available")
    );
    for provider in ["codex", "claude_agent"] {
        let p = rows.iter().find(|p| p["id"] == provider).unwrap();
        assert_eq!(p["availability"]["state"], "disabled");
        assert!(!p["availability"]["reason"].as_str().unwrap().is_empty());
    }
    let (status, _, _) = w.h.send("GET", path, &[], None).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    let stranger = w.h.login("stranger").await;
    let (status, _) = w.call(&stranger, "GET", path, None).await;
    assert_eq!(status, StatusCode::FORBIDDEN);
}

#[tokio::test]
async fn initial_message_failure_rolls_back_the_entire_thread() {
    let w = world(
        vec![Reply::text("must not run")],
        vec![],
        Duration::from_secs(30),
    )
    .await;
    let db = w.h.db.connect().await;
    db.batch_execute("CREATE FUNCTION reject_initial_message() RETURNS trigger LANGUAGE plpgsql AS $$ BEGIN IF NEW.kind = 'user.message' THEN RAISE EXCEPTION 'injected initial message failure'; END IF; RETURN NEW; END $$; CREATE TRIGGER reject_initial_message BEFORE INSERT ON thread_events FOR EACH ROW EXECUTE FUNCTION reject_initial_message();").await.unwrap();
    let (status, body) = w
        .call(
            &w.alice,
            "POST",
            "/api/v1/teams/acme/machines/dev/threads",
            Some(json!({"message":"durably accepted work"})),
        )
        .await;
    assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR, "{body}");
    let count: i64 = db
        .query_one("SELECT count(*) FROM threads", &[])
        .await
        .unwrap()
        .get(0);
    assert_eq!(
        count, 0,
        "a failed initial message must not leave a thread that queue recovery mistakes for dispatched work"
    );
    assert!(
        w.chat.requests().is_empty(),
        "spawn only after the creation transaction commits"
    );
}

/// How many sessions wait to lock this database's `fleet_attempts`. `pg_locks`
/// covers the whole server, and databases copied from one template give the
/// table the same oid, so other tests' waiters must be left out.
async fn fleet_attempts_waiters(db: &tokio_postgres::Client) -> i64 {
    db.query_one(
        "SELECT count(*) FROM pg_locks
          WHERE relation = 'fleet_attempts'::regclass AND NOT granted
            AND database = (SELECT oid FROM pg_database WHERE datname = current_database())",
        &[],
    )
    .await
    .unwrap()
    .get(0)
}

#[tokio::test]
async fn a_live_runner_losing_ownership_cannot_publish_or_finish_replacement_work() {
    let w = world(
        vec![
            Reply::text("old answer ".repeat(20))
                .with_usage(usage())
                .slow(30),
        ],
        vec![],
        Duration::from_secs(30),
    )
    .await;
    let id = w.start("old work", json!({})).await;
    let deadline = tokio::time::Instant::now() + Duration::from_secs(20);
    while w.chat.requests().is_empty() {
        assert!(
            tokio::time::Instant::now() < deadline,
            "the runner must call the model"
        );
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert_eq!(w.chat.requests().len(), 1);
    let before = w.kinds(&id).await;
    // The runner reads `fleet_attempts` between receiving its answer and
    // publishing it. Held there, it loses its lease with the answer in hand.
    // Taken any earlier, its next renewal can notice first and cancel the
    // model call, which then has no usage to keep.
    let mut blocker = w.h.db.connect().await;
    let barrier = blocker.transaction().await.unwrap();
    barrier
        .batch_execute("LOCK TABLE fleet_attempts IN ACCESS EXCLUSIVE MODE")
        .await
        .unwrap();
    let db = w.h.db.connect().await;
    let deadline = tokio::time::Instant::now() + Duration::from_secs(20);
    while fleet_attempts_waiters(&db).await == 0 {
        assert!(
            tokio::time::Instant::now() < deadline,
            "the runner must receive its answer and go on to publish it"
        );
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    db.execute("UPDATE threads SET lease_owner = 'replacement-generation', lease_expires_at = clock_timestamp() + interval '1 minute' WHERE id = $1::text::uuid", &[&id]).await.unwrap();
    barrier.commit().await.unwrap();
    w.h.app.threads.idle_for_tests().await;
    assert_eq!(
        w.kinds(&id).await,
        before,
        "the stale runner cannot append an answer, failure or terminal event"
    );
    let row = db.query_one("SELECT state, lease_owner, (SELECT count(*) FROM thread_memory_log WHERE thread_id = threads.id) FROM threads WHERE id = $1::text::uuid", &[&id]).await.unwrap();
    assert_eq!(row.get::<_, String>(0), "running");
    assert_eq!(row.get::<_, String>(1), "replacement-generation");
    assert_eq!(
        row.get::<_, i64>(2),
        0,
        "stale results must not enter memory"
    );
    let calls = w.calls(&id).await;
    assert_eq!(calls[0]["outcome"], "error");
    assert_eq!(calls[0]["input_tokens"], 1200);
    assert_eq!(
        db.query_one(
            "SELECT tokens_used FROM threads WHERE id = $1::text::uuid",
            &[&id]
        )
        .await
        .unwrap()
        .get::<_, i64>(0),
        1240
    );
}

#[tokio::test]
async fn recovery_fences_a_live_old_runner_without_aborting_its_task() {
    let lease = Duration::from_secs(30);
    let w = world(
        vec![
            Reply::tool("stale", "unknown_stale_tool", json!({}))
                .with_usage(usage())
                .slow(20),
            Reply::text("replacement answer"),
        ],
        vec![],
        lease,
    )
    .await;
    let id = w
        .start("recover while the old runner lives", json!({}))
        .await;
    for _ in 0..100 {
        if !w.chat.requests().is_empty() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert_eq!(w.chat.requests().len(), 1);
    let db = w.h.db.connect().await;
    db.execute("UPDATE threads SET lease_expires_at = clock_timestamp() - interval '1 second' WHERE id = $1::text::uuid", &[&id]).await.unwrap();
    let configs = vec![model("chat", &w.chat), model("small", &w.compressor)];
    let next = Threads::new(
        w.h.db.pool.clone(),
        Models::from_config(&configs, Some("chat"), Some("small")).unwrap(),
        lease,
    );
    assert_eq!(next.recover().await.unwrap(), 1);
    next.idle_for_tests().await;
    w.h.app.threads.idle_for_tests().await;
    let kinds = w.kinds(&id).await;
    assert_eq!(
        kinds
            .iter()
            .filter(|kind| kind.as_str() == "turn.completed")
            .count(),
        0,
        "{kinds:?}"
    );
    assert!(
        !kinds
            .iter()
            .any(|kind| matches!(kind.as_str(), "tool.started" | "tool.result")),
        "a live old runner cannot append calls or terminal state after takeover: {kinds:?}"
    );
    let count: i64 = db
        .query_one(
            "SELECT count(*) FROM thread_tool_calls WHERE thread_id = $1::text::uuid",
            &[&id],
        )
        .await
        .unwrap()
        .get(0);
    assert_eq!(count, 0, "stale proposals cannot enter the replacement run");
    assert_eq!(
        w.chat.requests().len(),
        1,
        "recovery must not reissue the uncertain operation"
    );
    let calls = w.calls(&id).await;
    assert_eq!(calls.len(), 1);
    assert_eq!(calls[0]["outcome"], "abandoned");
    assert_eq!(calls[0]["input_tokens"], 1200);
    assert_eq!(calls[0]["output_tokens"], 40);
    assert_eq!(w.settled(&id).await["tokens_used"], 1240);
    assert_eq!(db.query_one("SELECT count(*) FROM thread_events WHERE thread_id = $1::text::uuid AND kind = 'model.usage_observed'", &[&id]).await.unwrap().get::<_, i64>(0), 1);
    assert!(db.query_one("SELECT input_tokens IS NULL AND output_tokens IS NULL AND cost_micros IS NULL FROM model_calls WHERE thread_id = $1::text::uuid", &[&id]).await.unwrap().get::<_, bool>(0), "the terminal ledger row stays immutable");
    let month = db.query_one("SELECT team_id, to_char(clock_timestamp() AT TIME ZONE 'UTC', 'YYYY-MM') FROM threads WHERE id = $1::text::uuid", &[&id]).await.unwrap();
    let metered = hearth_control::billing::meter(
        &db,
        month.get(0),
        month.get::<_, String>(1).parse().unwrap(),
    )
    .await
    .unwrap();
    assert_eq!(metered.model_calls, 1);
    assert_eq!(
        metered.model_micros,
        calls[0]["cost_micros"].as_i64().unwrap()
    );
    assert!(metered.model_micros > 0);
    let (status, snapshot) = w
        .call(&w.alice, "GET", "/api/v1/usage?team=acme", None)
        .await;
    assert_eq!(status, StatusCode::OK, "{snapshot}");
    assert_eq!(snapshot["calls"][0]["input_tokens"], 1200);
    assert_eq!(snapshot["calls"][0]["cost_micros"], calls[0]["cost_micros"]);
    let mut duplicate = w.h.db.connect().await;
    let duplicate = duplicate.transaction().await.unwrap();
    duplicate.execute("UPDATE machine_event_counters SET seq = seq + 1 WHERE machine_id = (SELECT machine_id FROM threads WHERE id = $1::text::uuid)", &[&id]).await.unwrap();
    assert!(duplicate.execute("INSERT INTO thread_events (thread_id, seq, machine_id, machine_seq, actor_kind, kind, payload) SELECT e.thread_id, (SELECT max(seq) + 1 FROM thread_events WHERE thread_id = e.thread_id), e.machine_id, (SELECT seq FROM machine_event_counters WHERE machine_id = e.machine_id), 'system', e.kind, e.payload FROM thread_events e WHERE e.thread_id = $1::text::uuid AND e.kind = 'model.usage_observed'", &[&id]).await.unwrap_err().as_db_error().is_some_and(|error| error.code() == &tokio_postgres::error::SqlState::UNIQUE_VIOLATION));
    duplicate.rollback().await.unwrap();
    assert_eq!(
        db.query_one(
            "SELECT tokens_used FROM threads WHERE id = $1::text::uuid",
            &[&id]
        )
        .await
        .unwrap()
        .get::<_, i64>(0),
        1240
    );
    let integrity = hearth_control::integrity::verify(&db, None).await.unwrap();
    assert!(integrity.ok(), "{integrity:?}");
    assert_eq!(w.settled(&id).await["state"], "idle");
}

/// Creation commits the thread and its audit together, then starts the run,
/// and every run start first reads `fleet_attempts`. The test stops creation
/// inside its transaction (at its `thread.created` event, after it has read
/// `fleet_attempts`), queues an exclusive lock on that table behind it, then
/// lets it commit: its work is durable and running, its run start held back.
/// Recovery then takes the run over and stops at the same place after
/// committing its lease. Whichever spawn goes first once the table is free,
/// the old generation's must find the lease gone.
#[tokio::test]
async fn a_late_spawn_cannot_replace_the_recovered_generations_handle() {
    let w = world(
        vec![Reply::text("replacement still running ".repeat(30)).slow(100)],
        vec![],
        Duration::from_secs(30),
    )
    .await;
    let mut holder = w.h.db.connect().await;
    let hold = holder.transaction().await.unwrap();
    hold.execute("SELECT pg_advisory_xact_lock(811028)", &[])
        .await
        .unwrap();
    let mut blocker = w.h.db.connect().await;
    let barrier = blocker.transaction().await.unwrap();
    let observer = w.h.db.connect().await;
    let db = &observer;
    db.batch_execute("CREATE FUNCTION hold_thread_creation() RETURNS trigger LANGUAGE plpgsql AS $$ BEGIN IF NEW.kind = 'thread.created' THEN PERFORM pg_advisory_xact_lock(811028); END IF; RETURN NEW; END $$; CREATE TRIGGER hold_thread_creation BEFORE INSERT ON thread_events FOR EACH ROW EXECUTE FUNCTION hold_thread_creation();").await.unwrap();
    let creation_held = move || async move {
        db.query_one(
            "SELECT EXISTS(SELECT 1 FROM pg_locks WHERE locktype = 'advisory' AND objid = 811028 AND NOT granted)",
            &[],
        )
        .await
        .unwrap()
        .get::<_, bool>(0)
    };
    let fleet_waiters = move || fleet_attempts_waiters(db);
    let create = w.call(
        &w.alice,
        "POST",
        "/api/v1/teams/acme/machines/dev/threads",
        Some(json!({"message":"durable work before late spawn"})),
    );
    let recover_before_spawn = async {
        let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
        while !creation_held().await {
            assert!(
                tokio::time::Instant::now() < deadline,
                "creation must reach its thread.created event inside its transaction"
            );
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        let release_creation = async {
            while fleet_waiters().await < 1 {
                assert!(
                    tokio::time::Instant::now() < deadline,
                    "the exclusive lock must queue behind creation's transaction"
                );
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
            hold.commit().await.unwrap();
        };
        let (locked, ()) = tokio::join!(
            barrier.batch_execute("LOCK TABLE fleet_attempts IN ACCESS EXCLUSIVE MODE"),
            release_creation
        );
        locked.unwrap();
        let id: uuid::Uuid = loop {
            if let Some(row) = db
                .query_opt("SELECT id FROM threads WHERE state = 'running'", &[])
                .await
                .unwrap()
                && fleet_waiters().await >= 1
            {
                break row.get(0);
            }
            assert!(
                tokio::time::Instant::now() < deadline,
                "creation must commit runnable work, then stop before spawning its run"
            );
            tokio::time::sleep(Duration::from_millis(10)).await;
        };
        db.execute("UPDATE threads SET lease_expires_at = clock_timestamp() - interval '1 second' WHERE id = $1", &[&id]).await.unwrap();
        let release = async {
            while fleet_waiters().await < 2 {
                assert!(
                    tokio::time::Instant::now() < deadline,
                    "recovery must take the lease, then stop before spawning its replacement"
                );
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
            barrier.commit().await.unwrap();
        };
        let (resumed, ()) = tokio::join!(w.h.app.threads.recover(), release);
        assert_eq!(resumed.unwrap(), 1);
        while w.chat.requests().is_empty() {
            assert!(
                tokio::time::Instant::now() < deadline,
                "replacement runner must start"
            );
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    };
    let ((status, body), ()) = tokio::join!(create, recover_before_spawn);
    assert_eq!(status, StatusCode::CREATED, "{body}");
    assert!(
        tokio::time::timeout(Duration::from_millis(100), w.h.app.threads.idle_for_tests())
            .await
            .is_err(),
        "late old-generation spawn must retain the still-running replacement handle"
    );
    w.h.app.threads.idle_for_tests().await;
    assert_eq!(
        w.chat.requests().len(),
        1,
        "the old generation must not dispatch again"
    );
    let id = body["id"].as_str().unwrap();
    assert_eq!(w.kinds(id).await.last().unwrap(), "turn.completed");
}

#[tokio::test]
async fn a_failed_reply_transaction_settles_only_its_current_generation_calls() {
    let reply = Reply::tool("duplicate", "date", json!({"id":1}))
        .and_tool("duplicate", "date", json!({"id":2}))
        .with_usage(usage())
        .slow(100);
    let w = world(vec![reply], vec![], Duration::from_secs(30)).await;
    let id = w.start("reject the duplicate call IDs", json!({})).await;
    let db = w.h.db.connect().await;
    db.execute("INSERT INTO model_calls(thread_id,team_id,machine_id,user_id,purpose,model,owner) SELECT id,team_id,machine_id,started_by,'compress','small','different-generation' FROM threads WHERE id=$1::text::uuid", &[&id]).await.unwrap();
    let settled = w.settled(&id).await;
    assert_eq!(settled["state"], "idle");
    assert_eq!(settled["tokens_used"], 1240);
    let kinds = w.kinds(&id).await;
    assert_eq!(kinds.last().unwrap(), "turn.failed");
    assert!(
        !kinds
            .iter()
            .any(|kind| kind == "assistant.message" || kind == "tool.result")
    );
    assert_eq!(
        db.query_one(
            "SELECT count(*) FROM thread_tool_calls WHERE thread_id = $1::text::uuid",
            &[&id]
        )
        .await
        .unwrap()
        .get::<_, i64>(0),
        0
    );
    let rows = w.calls(&id).await;
    assert_eq!(rows.len(), 2);
    let failed = rows.iter().find(|row| row["purpose"] == "turn").unwrap();
    assert_eq!(failed["outcome"], "error");
    assert_eq!(failed["input_tokens"], 1200);
    assert_eq!(failed["output_tokens"], 40);
    assert!(failed["cost_micros"].as_i64().unwrap() > 0);
    assert!(
        rows.iter()
            .find(|row| row["purpose"] == "compress")
            .unwrap()["outcome"]
            .is_null(),
        "terminal cleanup must not settle another generation's call"
    );
}

#[tokio::test]
async fn publication_failures_keep_usage_but_counter_failures_roll_back_settlement() {
    for stage in ["proposal", "final", "counter"] {
        let reply = if stage == "proposal" {
            Reply::tool("first", "date", json!({})).and_tool("second", "date", json!({}))
        } else {
            Reply::text("the received final answer")
        }
        .with_usage(usage());
        let w = world(vec![reply], vec![], Duration::from_secs(30)).await;
        let db = w.h.db.connect().await;
        let injection = match stage {
            "proposal" => {
                "CREATE FUNCTION reject_publication() RETURNS trigger LANGUAGE plpgsql AS $$ BEGIN IF NEW.position = 1 THEN RAISE EXCEPTION 'injected proposal failure'; END IF; RETURN NEW; END $$; CREATE TRIGGER reject_publication BEFORE INSERT ON thread_tool_calls FOR EACH ROW EXECUTE FUNCTION reject_publication();"
            }
            "final" => {
                "CREATE FUNCTION reject_publication() RETURNS trigger LANGUAGE plpgsql AS $$ BEGIN IF NEW.kind = 'turn.completed' THEN RAISE EXCEPTION 'injected completion failure'; END IF; RETURN NEW; END $$; CREATE TRIGGER reject_publication BEFORE INSERT ON thread_events FOR EACH ROW EXECUTE FUNCTION reject_publication();"
            }
            "counter" => {
                "CREATE FUNCTION reject_publication() RETURNS trigger LANGUAGE plpgsql AS $$ BEGIN IF NEW.tokens_used > OLD.tokens_used THEN RAISE EXCEPTION 'injected counter failure'; END IF; RETURN NEW; END $$; CREATE TRIGGER reject_publication BEFORE UPDATE ON threads FOR EACH ROW EXECUTE FUNCTION reject_publication();"
            }
            _ => unreachable!(),
        };
        db.batch_execute(injection).await.unwrap();
        let id = w.start("settle observed usage", json!({})).await;
        let thread = w.settled(&id).await;
        assert_eq!(thread["state"], "idle", "{stage}");
        assert_eq!(
            thread["tokens_used"],
            if stage == "counter" { 0 } else { 1240 },
            "{stage}"
        );
        let calls = w.calls(&id).await;
        assert_eq!(calls.len(), 1, "{stage}");
        if stage == "counter" {
            assert_eq!(calls[0]["outcome"], "abandoned");
            assert!(calls[0]["input_tokens"].is_null());
            assert!(calls[0]["cost_micros"].is_null());
        } else {
            assert_eq!(calls[0]["outcome"], "error", "{stage}");
            assert_eq!(calls[0]["input_tokens"], 1200, "{stage}");
            assert_eq!(calls[0]["output_tokens"], 40, "{stage}");
        }
        assert_eq!(
            db.query_one(
                "SELECT count(*) FROM thread_tool_calls WHERE thread_id = $1::text::uuid",
                &[&id]
            )
            .await
            .unwrap()
            .get::<_, i64>(0),
            0,
            "{stage}"
        );
        let kinds = w.kinds(&id).await;
        assert_eq!(kinds.last().unwrap(), "turn.failed", "{stage}");
        assert!(
            !kinds.iter().any(|kind| kind == "assistant.message"
                || kind == "tool.result"
                || kind == "turn.completed"),
            "{stage}: {kinds:?}"
        );
    }
}

#[tokio::test]
async fn a_started_turn_recovers_with_one_database_connection() {
    let w = world(
        vec![Reply::text("first answer"), Reply::text("recovered answer")],
        vec![],
        Duration::from_secs(30),
    )
    .await;
    let id = w.start("first", json!({"workdir": "/root/project"})).await;
    w.settled(&id).await;
    w.h.app.threads.idle_for_tests().await;
    let mut client = w.h.db.connect().await;
    let tx = client.transaction().await.unwrap();
    tx.execute(
        "UPDATE threads SET state = 'running', lease_owner = 'old-control',
            lease_expires_at = now() - interval '1 minute' WHERE id = $1::text::uuid",
        &[&id],
    )
    .await
    .unwrap();
    for (kind, payload) in [
        ("user.message", json!({"text": "unfinished turn"})),
        ("turn.started", json!({})),
        ("model.uncertain", json!({"reconciliation_required": true})),
    ] {
        let counter = tx
            .query_one(
                "UPDATE machine_event_counters SET seq = seq + 1
             WHERE machine_id = (SELECT machine_id FROM threads WHERE id = $1::text::uuid)
             RETURNING machine_id, seq",
                &[&id],
            )
            .await
            .unwrap();
        tx.execute(
            "INSERT INTO thread_events (thread_id, seq, machine_id, machine_seq, actor_kind, kind, payload)
             SELECT id, (SELECT max(seq) + 1 FROM thread_events WHERE thread_id = t.id),
                $2, $3, 'system', $4, $5 FROM threads t WHERE id = $1::text::uuid",
            &[&id, &counter.get::<_, uuid::Uuid>(0), &counter.get::<_, i64>(1), &kind, &payload],
        ).await.unwrap();
    }
    tx.commit().await.unwrap();
    drop(client);
    let pool = hearth_control::db::pool(&w.h.db.url, 1).unwrap();
    let configs = vec![model("chat", &w.chat), model("small", &w.compressor)];
    let recovery = Threads::new(
        pool,
        Models::from_config(&configs, Some("chat"), Some("small")).unwrap(),
        Duration::from_secs(30),
    );
    assert_eq!(
        tokio::time::timeout(Duration::from_secs(5), recovery.recover())
            .await
            .expect("recovery timed out")
            .unwrap(),
        1
    );
    tokio::time::timeout(Duration::from_secs(5), recovery.idle_for_tests())
        .await
        .expect("resumed turn did not finish with one connection");
    let events = w.kinds(&id).await;
    assert_eq!(
        events.last().map(String::as_str),
        Some("turn.failed"),
        "uncertain execution must stop for reconciliation: {events:?}"
    );
    let failure: Value = w.h.db.connect().await.query_one(
        "SELECT payload FROM thread_events WHERE thread_id = $1::text::uuid AND kind = 'turn.failed' ORDER BY seq DESC LIMIT 1",
        &[&id],
    ).await.unwrap().get(0);
    assert!(
        failure["error"]
            .as_str()
            .is_some_and(|reason| reason.contains("require reconciliation")),
        "unexpected failure: {failure}"
    );
    assert_eq!(
        w.chat.requests().len(),
        1,
        "an uncertain model call must not be reissued"
    );
}

#[tokio::test]
async fn rejected_combined_thread_patch_changes_neither_field() {
    let w = world(vec![Reply::text("ready")], vec![], Duration::from_secs(30)).await;
    let id = w.start("start", json!({"token_budget": 5000})).await;
    let before = w.settled(&id).await;
    let before_events = w.kinds(&id).await;
    let (status, _) = w
        .call(
            &w.alice,
            "PATCH",
            &format!("/api/v1/threads/{id}"),
            Some(json!({"mode": "ask", "token_budget": 0})),
        )
        .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    let after = w.settled(&id).await;
    assert_eq!(after["mode"], before["mode"]);
    assert_eq!(after["token_budget"], before["token_budget"]);
    assert_eq!(w.kinds(&id).await, before_events);
    let (status, updated) = w
        .call(
            &w.alice,
            "PATCH",
            &format!("/api/v1/threads/{id}"),
            Some(json!({"mode": "ask", "token_budget": null})),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{updated}");
    assert_eq!(updated["mode"], "ask");
    assert!(updated["token_budget"].is_null());
    let after_events = w.kinds(&id).await;
    assert_eq!(
        &after_events[before_events.len()..],
        ["thread.mode", "thread.budget"]
    );
}

#[tokio::test]
async fn combined_thread_patch_rolls_back_when_its_audit_fails() {
    let w = world(vec![Reply::text("ready")], vec![], Duration::from_secs(30)).await;
    let id = w.start("start", json!({"token_budget": 5000})).await;
    let before = w.settled(&id).await;
    let before_events = w.kinds(&id).await;
    let owner = w.h.db.connect().await;
    owner.batch_execute("CREATE FUNCTION reject_budget_audit() RETURNS trigger LANGUAGE plpgsql AS $$ BEGIN RAISE EXCEPTION 'audit unavailable'; END $$; CREATE TRIGGER reject_budget_audit BEFORE INSERT ON audit_events FOR EACH ROW WHEN (NEW.action = 'thread.message' AND NEW.outcome = 'ok') EXECUTE FUNCTION reject_budget_audit()").await.unwrap();
    let (status, _) = w
        .call(
            &w.alice,
            "PATCH",
            &format!("/api/v1/threads/{id}"),
            Some(json!({"mode": "ask", "token_budget": 6000})),
        )
        .await;
    assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR);
    let after = w.settled(&id).await;
    assert_eq!(after["mode"], before["mode"]);
    assert_eq!(after["token_budget"], before["token_budget"]);
    assert_eq!(w.kinds(&id).await, before_events);
    let audits: i64 = owner.query_one("SELECT count(*) FROM audit_events WHERE action = 'thread.mode' AND outcome = 'ok' AND detail->>'thread' = $1", &[&id]).await.unwrap().get(0);
    assert_eq!(audits, 0, "mode audit must roll back with budget audit");
}

#[tokio::test]
async fn failed_cancel_audit_does_not_cancel_the_running_turn() {
    let w = world(
        vec![Reply::text("word ".repeat(80)).slow(100)],
        vec![],
        Duration::from_secs(30),
    )
    .await;
    let id = w.start("write a lot", json!({})).await;
    tokio::time::timeout(Duration::from_secs(5), async {
        while w.chat.requests().is_empty() {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("model request did not start");
    let owner = w.h.db.connect().await;
    owner.batch_execute("CREATE FUNCTION reject_cancel_audit() RETURNS trigger LANGUAGE plpgsql AS $$ BEGIN RAISE EXCEPTION 'audit unavailable'; END $$; CREATE TRIGGER reject_cancel_audit BEFORE INSERT ON audit_events FOR EACH ROW WHEN (NEW.action = 'thread.cancel' AND NEW.outcome = 'ok') EXECUTE FUNCTION reject_cancel_audit()").await.unwrap();
    let (status, _) = w
        .call(
            &w.alice,
            "POST",
            &format!("/api/v1/threads/{id}/cancel"),
            None,
        )
        .await;
    assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR);
    tokio::time::timeout(Duration::from_secs(15), w.h.app.threads.idle_for_tests())
        .await
        .expect("turn did not finish");
    let kinds = w.kinds(&id).await;
    assert!(
        !kinds.iter().any(|kind| kind == "turn.cancel_requested"),
        "failed audit left a cancellation request: {kinds:?}"
    );
    assert_eq!(
        kinds.last().map(String::as_str),
        Some("turn.completed"),
        "failed audit must not signal cancellation: {kinds:?}"
    );
}

#[tokio::test]
async fn failed_message_audit_does_not_start_a_turn() {
    let w = world(
        vec![Reply::text("first"), Reply::text("must not run")],
        vec![],
        Duration::from_secs(30),
    )
    .await;
    let id = w.start("first", json!({})).await;
    w.settled(&id).await;
    let before = w.kinds(&id).await;
    let owner = w.h.db.connect().await;
    owner.batch_execute("CREATE FUNCTION reject_message_audit() RETURNS trigger LANGUAGE plpgsql AS $$ BEGIN RAISE EXCEPTION 'audit unavailable'; END $$; CREATE TRIGGER reject_message_audit BEFORE INSERT ON audit_events FOR EACH ROW WHEN (NEW.action = 'thread.message' AND NEW.outcome = 'ok') EXECUTE FUNCTION reject_message_audit()").await.unwrap();
    let (status, _) = w
        .call(
            &w.alice,
            "POST",
            &format!("/api/v1/threads/{id}/messages"),
            Some(json!({"text": "another turn"})),
        )
        .await;
    assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR);
    w.h.app.threads.idle_for_tests().await;
    assert_eq!(
        w.kinds(&id).await,
        before,
        "failed audit must not append or run a turn"
    );
    assert_eq!(w.chat.requests().len(), 1);
    let thread = w.settled(&id).await;
    assert_eq!(thread["state"], "idle");
}

#[tokio::test]
async fn failed_creation_audit_leaves_no_thread_or_journal() {
    let w = world(
        vec![Reply::text("must not run")],
        vec![],
        Duration::from_secs(30),
    )
    .await;
    let owner = w.h.db.connect().await;
    owner.batch_execute("CREATE FUNCTION reject_creation_audit() RETURNS trigger LANGUAGE plpgsql AS $$ BEGIN RAISE EXCEPTION 'audit unavailable'; END $$; CREATE TRIGGER reject_creation_audit BEFORE INSERT ON audit_events FOR EACH ROW WHEN (NEW.action = 'thread.create' AND NEW.outcome = 'ok') EXECUTE FUNCTION reject_creation_audit()").await.unwrap();
    let (status, _) = w
        .call(
            &w.alice,
            "POST",
            "/api/v1/teams/acme/machines/dev/threads",
            Some(json!({"message":"do not create", "mode":"auto"})),
        )
        .await;
    assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR);
    let row = owner
        .query_one(
            "SELECT (SELECT count(*) FROM threads), (SELECT count(*) FROM thread_events)",
            &[],
        )
        .await
        .unwrap();
    assert_eq!(
        row.get::<_, i64>(0),
        0,
        "failed creation audit must roll back the thread"
    );
    assert_eq!(
        row.get::<_, i64>(1),
        0,
        "failed creation audit must roll back its journal"
    );
    assert!(w.chat.requests().is_empty());
}
