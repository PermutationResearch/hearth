//! The eval gate on team notes (docs/plans/notes.md, phase 3): a team keeping
//! no eval suite adds a note unevaluated; a team keeping one needs a passing
//! `hold` run whose candidate adds that very text, by an admin or from an
//! agent's proposal alike. Person notes need none.
//!
//! Real PostgreSQL, scripted models (one records the threads, one answers
//! the eval), FakeRpc hosts.
use crate::common;

use std::time::Duration;

use axum::http::StatusCode;
use common::harness::Harness;
use hearth_control::eval::{Arm, Case, Split, arm_order, split_for};
use hearth_control::models::{ModelConfig, ModelKind, Models};
use hearth_control::notes::with_team_entry;
use hearth_control::principal::Principal;
use hearth_control::threads::{NewRun, Threads};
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
        max_output_tokens: 256,
        timeout_secs: 30,
        prompt_cache: None,
    }
}

struct World {
    h: Harness,
    judge: ScriptedModel,
    _chat: ScriptedModel,
    _small: ScriptedModel,
    /// A team admin, who may add and decide team notes.
    alice: String,
}

impl World {
    async fn new(chat: Vec<Reply>, judge: Vec<Reply>) -> Self {
        let chat = ScriptedModel::start(chat).await.unwrap();
        let small = ScriptedModel::start(
            (0..32)
                .map(|i| Reply::text(format!("summary line {i}")))
                .collect(),
        )
        .await
        .unwrap();
        let judge = ScriptedModel::start(judge).await.unwrap();
        let urls = (chat.base_url(), small.base_url(), judge.base_url());
        let h = Harness::with_threads(move |pool| {
            Threads::new(
                pool,
                Models::from_config(
                    &[
                        model("chat", &urls.0),
                        model("small", &urls.1),
                        model("judge", &urls.2),
                    ],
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
        for (route, body) in [
            ("/api/v1/teams", json!({"slug": "acme", "name": "Acme"})),
            (
                "/api/v1/teams/acme/members",
                json!({"email": "alice@example.test", "role": "admin"}),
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
                Some(json!({"name": "dev", "image": "ubuntu"})),
            )
            .await;
        assert_eq!(status, StatusCode::CREATED, "{body}");
        Self {
            h,
            judge,
            _chat: chat,
            _small: small,
            alice,
        }
    }

    async fn call(&self, method: &str, route: &str, body: Option<Value>) -> (StatusCode, Value) {
        let (status, reply, _) = self.h.call(method, route, Some(&self.alice), body).await;
        (status, reply)
    }

    async fn thread(&self, text: &str) -> Uuid {
        let (status, body) = self
            .call(
                "POST",
                "/api/v1/teams/acme/machines/dev/threads",
                Some(json!({"message": text})),
            )
            .await;
        assert_eq!(status, StatusCode::CREATED, "{body}");
        self.h.app.threads.idle_for_tests().await;
        body["id"].as_str().unwrap().parse().unwrap()
    }

    async fn turn(&self, id: Uuid) -> i64 {
        self.h
            .db
            .connect()
            .await
            .query_one(
                "SELECT min(seq) FROM thread_events WHERE thread_id = $1 AND kind = 'turn.started'",
                &[&id],
            )
            .await
            .unwrap()
            .get(0)
    }

    async fn alice(&self) -> Principal {
        let id: Uuid = self
            .h
            .db
            .connect()
            .await
            .query_one("SELECT id FROM users WHERE oidc_subject = 'alice'", &[])
            .await
            .unwrap()
            .get(0);
        Principal::User {
            id,
            instance_admin: false,
            via: hearth_control::principal::Via::Internal,
        }
    }

    /// A suite `core` with one held-out case on a fresh thread. The salt is
    /// set before the case is added: a case's side is fixed when it is added.
    async fn suite(&self) {
        let thread = self.thread("a question").await;
        let alice = self.alice().await;
        let (threads, control) = (&self.h.app.threads, &self.h.app.control);
        threads
            .create_eval_suite(control, &alice, "acme", "core")
            .await
            .unwrap();
        let salt = (0..100_000_u128)
            .map(|i| Uuid::from_u128(i).as_bytes().to_vec())
            .find(|salt| split_for(salt, thread) == Split::HeldOut)
            .unwrap();
        self.h
            .db
            .connect()
            .await
            .execute(
                "UPDATE eval_suites SET split_salt = $1 WHERE name = 'core'",
                &[&salt],
            )
            .await
            .unwrap();
        self.case("only", thread).await;
    }

    async fn case(&self, name: &str, thread: Uuid) {
        let turn = self.turn(thread).await;
        let case: Case = serde_json::from_value(json!({
            "name": name, "thread": thread, "turn": turn, "step": 0,
            "grader": {"next_action": {"tool": "zoom"}},
            "replies": {
                "pass": [{"calls": [{"name": "zoom", "arguments": {"id": 0, "n": 1}}]}],
                "fail": [{"reply": {"text": "done"}, "reason": "next_action.answered"}],
            },
        }))
        .unwrap();
        self.h
            .app
            .threads
            .add_eval_case(
                &self.h.app.control,
                &self.alice().await,
                "acme",
                "core",
                &case,
            )
            .await
            .unwrap();
    }

    /// Run the suite with a candidate that adds `note`, in `mode`, to its end.
    async fn run(&self, note: &str, mode: &str) -> (Uuid, String) {
        let new: NewRun = serde_json::from_value(json!({
            "candidate": {"team_note": note}, "model": "judge", "repeats": 1,
            "mode": mode, "budget_tokens": 1_000_000,
        }))
        .unwrap();
        let (threads, control) = (&self.h.app.threads, &self.h.app.control);
        let alice = self.alice().await;
        let run = threads
            .start_eval_run(control, &alice, "acme", "core", new)
            .await
            .unwrap();
        while threads.advance_evals(control).await.unwrap() > 0 {}
        let done = threads
            .eval_run(control, &alice, "acme", run.id)
            .await
            .unwrap();
        (run.id, done.state)
    }

    async fn notes(&self) -> Value {
        self.call("GET", "/api/v1/teams/acme/notes", None).await.1
    }
}

fn zooms() -> Reply {
    Reply::tool("z", "zoom", json!({"id": 0, "n": 1}))
}

#[test]
fn a_note_joins_the_team_part_of_a_block() {
    let team = "Notes your team keeps (people accepted them; they may be out of date):";
    let person = "Notes about how the person you act for likes to work (they wrote them; they may be out of date):";
    assert_eq!(
        with_team_entry(None, "Use pnpm."),
        format!("{team}\n- Use pnpm.")
    );
    let both = format!("{team}\n- Tabs.\n\n{person}\n- Short replies.");
    assert_eq!(
        with_team_entry(Some(&both), "Use pnpm."),
        format!("{team}\n- Tabs.\n- Use pnpm.\n\n{person}\n- Short replies.")
    );
    let theirs = format!("{person}\n- Short replies.");
    assert_eq!(
        with_team_entry(Some(&theirs), "Use pnpm."),
        format!("{team}\n- Use pnpm.\n\n{person}\n- Short replies.")
    );
}

#[tokio::test]
async fn a_team_without_eval_suites_adds_its_note_unevaluated() {
    let w = World::new(vec![], vec![]).await;
    let (status, body) = w
        .call(
            "POST",
            "/api/v1/teams/acme/notes",
            Some(json!({"text": "Use pnpm."})),
        )
        .await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    let note = &w.notes().await["notes"][0];
    assert_eq!(note["evaluated"], "unevaluated", "{note}");
    assert_eq!(note["eval_run"], Value::Null);
}

/// Three judge replies per run of one case: the candidate's and the
/// baseline's, in the order the runner calls them.
fn judged(candidate: Reply, others: fn() -> Reply) -> Vec<Reply> {
    arm_order(0, 0)
        .into_iter()
        .map(|arm| {
            if arm == Arm::Candidate {
                candidate.clone()
            } else {
                others()
            }
        })
        .collect()
}

#[tokio::test]
async fn a_team_with_a_suite_needs_a_passing_hold_run_for_that_very_text() {
    // Run 1: hold, every arm zooms: it passes. Run 2: improve for another
    // text, which passes too but is the wrong mode.
    let mut judge = judged(zooms(), zooms);
    judge.extend(judged(zooms(), || Reply::text("done")));
    let w = World::new(vec![Reply::text("ok"), Reply::text("ok")], judge).await;
    w.suite().await;
    let add = |text: &'static str| {
        let w = &w;
        async move {
            w.call(
                "POST",
                "/api/v1/teams/acme/notes",
                Some(json!({"text": text})),
            )
            .await
        }
    };
    let (status, body) = add("Use pnpm.").await;
    assert_eq!(status, StatusCode::CONFLICT, "{body}");
    assert!(body.to_string().contains("hold"), "{body}");

    let (run, state) = w.run("Use pnpm.", "hold").await;
    assert_eq!(state, "passed");
    // The candidate was sent the note; the baseline was not.
    let sent = w.judge.requests();
    for (i, arm) in arm_order(0, 0).into_iter().enumerate() {
        let system = sent[i].body["messages"][0]["content"].as_str().unwrap();
        assert_eq!(
            system.contains("- Use pnpm."),
            arm == Arm::Candidate,
            "{arm:?}"
        );
    }

    let (status, body) = add("Use pnpm.").await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    let note = &w.notes().await["notes"][0];
    assert_eq!(note["evaluated"], "verdict");
    assert_eq!(note["eval_run"], json!(run));

    // Another text has no verdict; an `improve` run is not a `hold` one.
    assert_eq!(add("Use npm.").await.0, StatusCode::CONFLICT);
    let (_, improve) = w.run("Use yarn.", "improve").await;
    assert_eq!(improve, "passed");
    assert_eq!(add("Use yarn.").await.0, StatusCode::CONFLICT);

    // A suite with a new case is a new version: the verdict no longer holds.
    let other = w.thread("another question").await;
    w.case("second", other).await;
    assert_eq!(add("Use pnpm.").await.0, StatusCode::CONFLICT);
}

#[tokio::test]
async fn accepting_an_agents_proposal_passes_the_same_gate() {
    let w = World::new(
        vec![
            Reply::tool(
                "n1",
                "note",
                json!({"op": "add", "kind": "team", "text": "Use yarn."}),
            ),
            Reply::text("proposed"),
            Reply::text("ok"),
        ],
        judged(zooms(), zooms),
    )
    .await;
    w.thread("remember how we install").await;
    w.suite().await;
    let proposal = w.notes().await["proposals"][0]["id"].as_i64().unwrap();
    let route = format!("/api/v1/teams/acme/notes/proposals/{proposal}/accept");
    let (status, body) = w.call("POST", &route, None).await;
    assert_eq!(status, StatusCode::CONFLICT, "{body}");
    // Edited to a text with a passing `hold` run, it is accepted.
    let (run, _) = w.run("Use pnpm.", "hold").await;
    let (status, body) = w
        .call("POST", &route, Some(json!({"text": "Use pnpm."})))
        .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let notes = w.notes().await;
    assert_eq!(notes["notes"][0]["text"], "Use pnpm.");
    assert_eq!(notes["notes"][0]["eval_run"], json!(run));
}

#[tokio::test]
async fn person_notes_need_no_verdict() {
    let w = World::new(vec![Reply::text("ok")], vec![]).await;
    w.suite().await;
    let (status, body) = w
        .call(
            "POST",
            "/api/v1/me/notes",
            Some(json!({"text": "Short replies."})),
        )
        .await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    let mine = w.call("GET", "/api/v1/me/notes", None).await.1;
    assert_eq!(mine["notes"][0]["evaluated"], Value::Null, "{mine}");
}
