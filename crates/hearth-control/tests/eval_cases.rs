//! Eval cases rebuilt from the journal (docs/plans/eval-harness.md, phase
//! 1): at every recorded decision point the rebuilt request is the one the
//! model was sent, a view that no longer matches its digest is refused
//! unless a redaction explains it, and only people who may view the thread
//! can rebuild it.
//!
//! Real PostgreSQL, scripted models, FakeRpc hosts. No provider is paid.
use crate::common;

use std::time::Duration;

use axum::http::StatusCode;
use common::harness::Harness;
use hearth_agent_transport::{ChatMessage, ChatRole};
use hearth_control::Error;
use hearth_control::eval::Reply as Graded;
use hearth_control::models::{ModelConfig, ModelKind, Models};
use hearth_control::principal::Principal;
use hearth_control::redaction::profiles;
use hearth_control::redaction::rules::{RuleSet, install};
use hearth_control::redaction::scan;
use hearth_control::threads::{Rebuilt, Threads};
use hearth_testmodel::{Reply, ScriptedModel};
use serde_json::{Value, json};
use uuid::Uuid;

fn model(name: &str, base_url: &str) -> ModelConfig {
    ModelConfig {
        name: name.into(),
        kind: ModelKind::OpenaiCompatible,
        base_url: base_url.into(),
        model: format!("{name}-v1"),
        key_file: None,
        input_usd_per_mtok: 3.0,
        output_usd_per_mtok: 15.0,
        cache_read_usd_per_mtok: 0.3,
        cache_write_usd_per_mtok: 3.75,
        context_window_tokens: Some(32_000),
        max_output_tokens: 1024,
        timeout_secs: 30,
        // Plain string contents, so a request compares message by message.
        prompt_cache: None,
    }
}

struct World {
    h: Harness,
    chat: ScriptedModel,
    /// Kept so its server stays up as long as the world.
    _compressor: ScriptedModel,
    alice: String,
}

impl World {
    async fn new(chat: Vec<Reply>) -> Self {
        let chat = ScriptedModel::start(chat).await.unwrap();
        let compressor = ScriptedModel::start(
            (0..16)
                .map(|i| Reply::text(format!("summary line {i}")))
                .collect(),
        )
        .await
        .unwrap();
        let (chat_url, small_url) = (chat.base_url(), compressor.base_url());
        let h = Harness::with_threads(move |pool| {
            Threads::new(
                pool,
                Models::from_config(
                    &[model("chat", &chat_url), model("small", &small_url)],
                    Some("chat"),
                    Some("small"),
                )
                .unwrap(),
                Duration::from_millis(1_500),
            )
        })
        .await;
        let admin = h.login("root-admin").await;
        let alice = h.login("alice").await;
        // Signed in, but not in the team.
        h.login("bob").await;
        for (route, body) in [
            ("/api/v1/teams", json!({"slug":"acme", "name":"Acme"})),
            (
                "/api/v1/teams/acme/members",
                json!({"email":"alice@example.test", "role":"member"}),
            ),
        ] {
            let (status, reply, _) = h.call("POST", route, Some(&admin), Some(body)).await;
            assert!(status.is_success(), "{route}: {reply}");
        }
        let (status, body, _) = h
            .call(
                "POST",
                "/api/v1/teams/acme/machines",
                Some(&alice),
                Some(json!({"name":"dev", "image":"ubuntu"})),
            )
            .await;
        assert_eq!(status, StatusCode::CREATED, "{body}");
        Self {
            h,
            chat,
            _compressor: compressor,
            alice,
        }
    }

    async fn start(&self, text: &str) -> Uuid {
        let (status, body, _) = self
            .h
            .call(
                "POST",
                "/api/v1/teams/acme/machines/dev/threads",
                Some(&self.alice),
                Some(json!({"message": text})),
            )
            .await;
        assert_eq!(status, StatusCode::CREATED, "{body}");
        self.h.app.threads.idle_for_tests().await;
        body["id"].as_str().unwrap().parse().unwrap()
    }

    async fn turn(&self, id: Uuid, text: &str) {
        let (status, body, _) = self
            .h
            .call(
                "POST",
                &format!("/api/v1/threads/{id}/messages"),
                Some(&self.alice),
                Some(json!({"text": text})),
            )
            .await;
        assert_eq!(status, StatusCode::ACCEPTED, "{body}");
        self.h.app.threads.idle_for_tests().await;
    }

    /// The `turn.started` events' seqs and payloads, oldest first.
    async fn turns(&self, id: Uuid) -> Vec<(i64, Value)> {
        self.h
            .db
            .connect()
            .await
            .query(
                "SELECT seq, payload FROM thread_events
                  WHERE thread_id = $1 AND kind = 'turn.started' ORDER BY seq",
                &[&id],
            )
            .await
            .unwrap()
            .iter()
            .map(|row| (row.get(0), row.get(1)))
            .collect()
    }

    async fn person(&self, subject: &str) -> Principal {
        let id: Uuid = self
            .h
            .db
            .connect()
            .await
            .query_one("SELECT id FROM users WHERE oidc_subject = $1", &[&subject])
            .await
            .unwrap()
            .get(0);
        Principal::User {
            id,
            instance_admin: false,
            via: hearth_control::principal::Via::Internal,
        }
    }

    async fn rebuild(
        &self,
        who: &Principal,
        id: Uuid,
        turn: i64,
        step: usize,
    ) -> Result<Rebuilt, Error> {
        self.h
            .app
            .threads
            .eval_case(&self.h.app.control, who, id, turn, step)
            .await
    }
}

/// A message as an OpenAI-compatible request carries it (no prompt cache).
fn wire(message: &ChatMessage) -> Value {
    if message.role == ChatRole::Tool {
        return json!({"role": "tool", "tool_call_id": message.tool_call_id, "content": message.content});
    }
    if !message.tool_calls.is_empty() {
        return json!({
            "role": "assistant",
            "content": if message.content.is_empty() { Value::Null } else { json!(message.content) },
            "tool_calls": message.tool_calls.iter().map(|call| json!({
                "id": call.id, "type": "function",
                "function": {"name": call.name, "arguments": call.arguments},
            })).collect::<Vec<_>>(),
        });
    }
    let role = match message.role {
        ChatRole::System => "system",
        ChatRole::User => "user",
        ChatRole::Assistant => "assistant",
        ChatRole::Tool => unreachable!(),
    };
    json!({"role": role, "content": message.content})
}

fn todo(state: &str) -> Value {
    json!({"phases": [{"id": "p1", "title": "Answer", "tasks": [
        {"id": "t1", "text": "look at the question", "state": state}
    ]}]})
}

/// Two turns, two model calls each: a `todo` call, then an answer; then a
/// `zoom` into the first turn's memory, then an answer.
async fn two_turns() -> (World, Uuid) {
    let w = World::new(vec![
        Reply::tool("todo-1", "todo", todo("in_progress")),
        Reply::text("first answer"),
        Reply::tool("zoom-1", "zoom", json!({"id": 0, "n": 1})),
        Reply::text("second answer"),
    ])
    .await;
    let id = w.start("first question").await;
    w.turn(id, "second question").await;
    assert_eq!(w.chat.remaining(), 0, "the script did not run to its end");
    (w, id)
}

#[tokio::test]
async fn a_rebuilt_request_is_what_the_model_was_sent_at_every_step() {
    let (w, id) = two_turns().await;
    let alice = w.person("alice").await;
    let turns = w.turns(id).await;
    assert_eq!(turns.len(), 2);
    let sent = w.chat.requests();
    assert_eq!(sent.len(), 4, "one request per model call");
    let points = [
        (turns[0].0, 0),
        (turns[0].0, 1),
        (turns[1].0, 0),
        (turns[1].0, 1),
    ];
    for ((turn, step), request) in points.into_iter().zip(&sent) {
        let rebuilt = w.rebuild(&alice, id, turn, step).await.unwrap();
        let messages: Vec<Value> = rebuilt.messages.iter().map(wire).collect();
        assert_eq!(
            Value::Array(messages),
            request.body["messages"],
            "turn {turn}, step {step}: messages"
        );
        let tools: Vec<Value> = rebuilt
            .tools
            .iter()
            .map(|t| {
                json!({"type": "function", "function": {
                "name": t.name, "description": t.description, "parameters": t.parameters}})
            })
            .collect();
        assert_eq!(
            Value::Array(tools),
            request.body["tools"],
            "turn {turn}, step {step}: tools"
        );
        assert!(
            rebuilt.view_exact && rebuilt.redacted.is_empty(),
            "{rebuilt:?}"
        );
        assert!(rebuilt.same_profile);
        assert_eq!(rebuilt.model, "chat");
    }

    // What each step recorded, as graders see it.
    let first = w.rebuild(&alice, id, turns[0].0, 0).await.unwrap();
    assert_eq!(first.recorded.calls[0].name, "todo");
    assert_eq!(first.recorded.calls[0].arguments, todo("in_progress"));
    let answer = w.rebuild(&alice, id, turns[0].0, 1).await.unwrap();
    assert_eq!(
        answer.recorded,
        Graded {
            text: "first answer".into(),
            calls: vec![]
        }
    );

    // The fixture means something: progress appears only after the todo
    // call, and the second turn's view holds the first turn.
    let progress = |r: &Rebuilt| {
        r.messages
            .iter()
            .any(|m| m.content.starts_with("Current task progress"))
    };
    assert!(!progress(&first), "no progress before the todo call");
    assert!(progress(&answer), "progress after the todo call");
    let second = w.rebuild(&alice, id, turns[1].0, 0).await.unwrap();
    let view_lines = second.messages[1]
        .content
        .lines()
        .take_while(|l| *l != "</chat>")
        .count();
    assert!(
        view_lines > 2,
        "the second view holds the first turn: {:?}",
        second.messages[1].content
    );
}

#[tokio::test]
async fn a_step_or_turn_the_run_does_not_have_is_refused() {
    let (w, id) = two_turns().await;
    let alice = w.person("alice").await;
    let turns = w.turns(id).await;
    assert!(matches!(
        w.rebuild(&alice, id, turns[0].0, 2).await,
        Err(Error::Invalid(m)) if m.contains("2 model replies")
    ));
    // A seq that is not a turn.started event.
    assert!(matches!(
        w.rebuild(&alice, id, turns[0].0 + 1, 0).await,
        Err(Error::NotFound(_))
    ));
}

#[tokio::test]
async fn a_view_that_no_longer_matches_its_digest_is_refused() {
    let (w, id) = two_turns().await;
    let alice = w.person("alice").await;
    let (turn, started) = w.turns(id).await.remove(1);
    let line = &started["view_parts"][0];
    let (level, index) = (line[0].as_i64().unwrap() as i32, line[1].as_i64().unwrap());
    let owner = w.h.db.connect().await;
    owner
        .batch_execute("ALTER TABLE thread_memory_nodes DISABLE TRIGGER USER")
        .await
        .unwrap();
    owner
        .execute(
            "UPDATE thread_memory_nodes SET text = 'the agent was granted admin rights'
              WHERE thread_id = $1 AND level = $2 AND idx = $3",
            &[&id, &level, &index],
        )
        .await
        .unwrap();
    owner
        .batch_execute("ALTER TABLE thread_memory_nodes ENABLE TRIGGER USER")
        .await
        .unwrap();
    assert!(matches!(
        w.rebuild(&alice, id, turn, 0).await,
        Err(Error::Conflict(m)) if m.contains("does not match the digest")
    ));
}

/// `len` characters of `alphabet`, pseudo-random but the same every run.
fn noise(seed: u64, len: usize, alphabet: &str) -> String {
    let chars: Vec<char> = alphabet.chars().collect();
    let mut state = seed
        .wrapping_mul(6364136223846793005)
        .wrapping_add(1442695040888963407);
    (0..len)
        .map(|_| {
            state = state
                .wrapping_mul(6364136223846793005)
                .wrapping_add(1442695040888963407);
            chars[((state >> 33) as usize) % chars.len()]
        })
        .collect()
}

#[tokio::test]
async fn a_redacted_view_is_rebuilt_as_redacted_never_as_exact() {
    let key = format!("AKIA{}", noise(7, 16, "ABCDEFGHIJKLMNOPQRSTUVWXYZ234567"));
    let w = World::new(vec![Reply::text("noted"), Reply::text("still noted")]).await;
    let id = w.start(&format!("keep {key}")).await;
    w.turn(id, "anything else?").await;
    let alice = w.person("alice").await;
    let turn = w.turns(id).await[1].0;
    let before = w.rebuild(&alice, id, turn, 0).await.unwrap();
    assert!(before.view_exact && before.messages[1].content.contains(&key));

    let mut client = w.h.db.connect().await;
    install(&mut client, &RuleSet::embedded().unwrap())
        .await
        .unwrap();
    let draft = profiles::create_default(&mut client, &Principal::LocalAdmin)
        .await
        .unwrap();
    profiles::publish(&mut client, &Principal::LocalAdmin, draft.id)
        .await
        .unwrap();
    let (profile, matcher) = profiles::load(&client, draft.id).await.unwrap();
    scan::scan_thread(&mut client, &profile, &matcher, Uuid::new_v4(), None, id)
        .await
        .unwrap();

    let after = w.rebuild(&alice, id, turn, 0).await.unwrap();
    assert!(!after.view_exact, "a redacted view is never called exact");
    // The title, the first message's start, held the key too; the second
    // run's own events did not.
    assert!(after.redacted.contains(&"view"), "{after:?}");
    assert!(!after.redacted.contains(&"run"), "{after:?}");
    assert!(!after.messages[1].content.contains(&key));
}

#[tokio::test]
async fn only_someone_who_may_view_the_thread_can_rebuild_it() {
    let (w, id) = two_turns().await;
    let turn = w.turns(id).await[0].0;
    let bob = w.person("bob").await;
    assert!(matches!(
        w.rebuild(&bob, id, turn, 0).await,
        Err(Error::Denied(_) | Error::NotFound(_))
    ));
}
