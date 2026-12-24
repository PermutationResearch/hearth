//! Skills (docs/plans/skills.md, phases 1 and 2): members draft, admins
//! publish a version only on a passing `improve` run whose candidate adds
//! it, a thread is offered the published index it started with and loads the
//! versions it named, and the eval runner loads a skill, then grades.
//!
//! Real PostgreSQL, scripted models (one answers the threads, one the
//! evals), FakeRpc hosts.
use crate::common;

use std::time::Duration;

use axum::http::StatusCode;
use common::harness::Harness;
use hearth_control::eval::{Arm, Case, Split, arm_order, split_for};
use hearth_control::models::{ModelConfig, ModelKind, Models};
use hearth_control::principal::Principal;
use hearth_control::skills::INDEX_HEADER;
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
    chat: ScriptedModel,
    judge: ScriptedModel,
    _small: ScriptedModel,
    /// A team admin, who owns machine `dev`.
    alice: String,
    /// A member, with no role on `dev`.
    bob: String,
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
                        // The judge with a larger reply allowance, so a test
                        // can count how many replies an estimate allows for.
                        ModelConfig {
                            max_output_tokens: 10_256,
                            ..model("wide", &urls.2)
                        },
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
        let bob = h.login("bob").await;
        for (route, body) in [
            ("/api/v1/teams", json!({"slug": "acme", "name": "Acme"})),
            (
                "/api/v1/teams/acme/members",
                json!({"email": "alice@example.test", "role": "admin"}),
            ),
            (
                "/api/v1/teams/acme/members",
                json!({"email": "bob@example.test", "role": "member"}),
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
            chat,
            judge,
            _small: small,
            alice,
            bob,
        }
    }

    async fn call(&self, method: &str, route: &str, body: Option<Value>) -> (StatusCode, Value) {
        self.call_as(&self.alice, method, route, body).await
    }

    async fn call_as(
        &self,
        token: &str,
        method: &str,
        route: &str,
        body: Option<Value>,
    ) -> (StatusCode, Value) {
        let (status, reply, _) = self.h.call(method, route, Some(token), body).await;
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

    async fn message(&self, thread: Uuid, text: &str) {
        let (status, body) = self
            .call(
                "POST",
                &format!("/api/v1/threads/{thread}/messages"),
                Some(json!({"text": text})),
            )
            .await;
        assert!(status.is_success(), "{body}");
        self.h.app.threads.idle_for_tests().await;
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

    /// A suite `name` with one held-out case on `thread`, graded on zooming.
    async fn suite(&self, name: &str, thread: Uuid) {
        let alice = self.alice().await;
        let (threads, control) = (&self.h.app.threads, &self.h.app.control);
        threads
            .create_eval_suite(control, &alice, "acme", name)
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
                "UPDATE eval_suites SET split_salt = $1 WHERE name = $2",
                &[&salt, &name],
            )
            .await
            .unwrap();
        let turn = self.turn(thread).await;
        let case: Case = serde_json::from_value(json!({
            "name": "only", "thread": thread, "turn": turn, "step": 0,
            "grader": {"next_action": {"tool": "zoom"}},
            "replies": {
                "pass": [{"calls": [{"name": "zoom", "arguments": {"id": 0, "n": 1}}]}],
                "fail": [{"reply": {"text": "done"}, "reason": "next_action.answered"}],
            },
        }))
        .unwrap();
        threads
            .add_eval_case(control, &alice, "acme", name, &case)
            .await
            .unwrap();
    }

    async fn draft(&self, name: &str, description: &str, body: &str) -> Uuid {
        let (status, made) = self
            .call(
                "POST",
                "/api/v1/teams/acme/skills",
                Some(json!({"name": name, "description": description, "body": body})),
            )
            .await;
        assert_eq!(status, StatusCode::CREATED, "{made}");
        made["id"].as_str().unwrap().parse().unwrap()
    }

    fn new_run(skill: Value, mode: &str) -> NewRun {
        serde_json::from_value(json!({
            "candidate": {"skill": skill}, "model": "judge", "repeats": 1,
            "mode": mode, "budget_tokens": 1_000_000,
        }))
        .unwrap()
    }

    /// Run `suite` with a candidate adding `skill`, to its end.
    async fn run(&self, suite: &str, skill: Value) -> (Uuid, String) {
        let (threads, control) = (&self.h.app.threads, &self.h.app.control);
        let alice = self.alice().await;
        let run = threads
            .start_eval_run(
                control,
                &alice,
                "acme",
                suite,
                Self::new_run(skill, "improve"),
            )
            .await
            .unwrap();
        while threads.advance_evals(control).await.unwrap() > 0 {}
        let done = threads
            .eval_run(control, &alice, "acme", run.id)
            .await
            .unwrap();
        (run.id, done.state)
    }

    async fn publish(&self, id: Uuid) -> (StatusCode, Value) {
        self.call(
            "POST",
            &format!("/api/v1/teams/acme/skills/{id}/publish"),
            None,
        )
        .await
    }

    async fn block(&self, thread: Uuid) -> Option<String> {
        self.h
            .db
            .connect()
            .await
            .query_opt(
                "SELECT text FROM thread_notes WHERE thread_id = $1",
                &[&thread],
            )
            .await
            .unwrap()
            .map(|r| r.get(0))
    }

    async fn state(&self, id: Uuid) -> String {
        self.h
            .db
            .connect()
            .await
            .query_one("SELECT state FROM skills WHERE id = $1", &[&id])
            .await
            .unwrap()
            .get(0)
    }
}

fn zooms() -> Reply {
    Reply::tool("z", "zoom", json!({"id": 0, "n": 1}))
}

fn loads(name: &str) -> Reply {
    Reply::tool("s", "skill", json!({"name": name}))
}

fn skill(name: &str, description: &str, body: &str) -> Value {
    json!({"name": name, "description": description, "body": body})
}

/// One case's judge replies in the runner's order: the candidate gets
/// `candidate` (two replies when it loads its skill), the other arms
/// `others`.
fn judged(candidate: &[Reply], others: &[Reply]) -> Vec<Reply> {
    arm_order(0, 0)
        .into_iter()
        .flat_map(|arm| {
            if arm == Arm::Candidate {
                candidate.to_vec()
            } else {
                others.to_vec()
            }
        })
        .collect()
}

/// Where in a run's judge requests each arm's first call is.
fn first_calls(candidate_calls: usize, other_calls: usize) -> Vec<(Arm, usize)> {
    let mut at = 0;
    arm_order(0, 0)
        .into_iter()
        .map(|arm| {
            let here = at;
            at += if arm == Arm::Candidate {
                candidate_calls
            } else {
                other_calls
            };
            (arm, here)
        })
        .collect()
}

#[tokio::test]
async fn publishing_needs_a_passing_improve_run_for_that_very_version() {
    // Two passing runs: v1, then v2 of the same skill. The candidate loads
    // its skill and then zooms; the other arms answer.
    let mut judge = judged(&[loads("deploy"), zooms()], &[Reply::text("done")]);
    judge.extend(judged(&[loads("deploy"), zooms()], &[Reply::text("done")]));
    let w = World::new(
        vec![
            Reply::text("ok"),
            Reply::text("ok"),
            loads("deploy"),
            Reply::text("followed it"),
            Reply::text("ok"),
        ],
        judge,
    )
    .await;

    // Any member drafts; only an admin publishes.
    let (status, body) = w
        .call_as(
            &w.bob,
            "POST",
            "/api/v1/teams/acme/skills",
            Some(skill("by-bob", "When bob writes one.", "Bob's steps.")),
        )
        .await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    let bobs: Uuid = body["id"].as_str().unwrap().parse().unwrap();
    let (status, _) = w
        .call_as(
            &w.bob,
            "POST",
            &format!("/api/v1/teams/acme/skills/{bobs}/publish"),
            None,
        )
        .await;
    assert_eq!(status, StatusCode::FORBIDDEN, "a member does not publish");

    let v1 = w
        .draft(
            "deploy",
            "When you deploy.",
            "Run make deploy, then check health.",
        )
        .await;
    // A team that keeps no suite with cases cannot publish a skill at all.
    let (status, body) = w.publish(v1).await;
    assert_eq!(status, StatusCode::CONFLICT, "{body}");
    assert!(body.to_string().contains("keeps no eval suite"), "{body}");

    let t0 = w.thread("a question").await;
    w.suite("core", t0).await;
    // A suite but no run for this version.
    let (status, body) = w.publish(v1).await;
    assert_eq!(status, StatusCode::CONFLICT, "{body}");
    assert!(body.to_string().contains("improve"), "{body}");

    let (run1, state) = w
        .run(
            "core",
            skill(
                "deploy",
                "When you deploy.",
                "Run make deploy, then check health.",
            ),
        )
        .await;
    assert_eq!(state, "passed");
    let (status, body) = w.publish(v1).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(w.state(v1).await, "published");
    let listed = &body["skills"]
        .as_array()
        .unwrap()
        .iter()
        .find(|s| s["id"] == json!(v1))
        .unwrap()
        .clone();
    assert_eq!(listed["eval_run"], json!(run1));

    // A thread started now is given the index, and offered `skill`; drafts
    // are not in it.
    let t1 = w.thread("first after publishing").await;
    let block = w.block(t1).await.unwrap();
    assert!(block.contains(INDEX_HEADER), "{block}");
    assert!(block.contains("- deploy: When you deploy."), "{block}");
    assert!(
        !block.contains("by-bob"),
        "drafts stay out of the index: {block}"
    );
    let sent = w.chat.requests();
    let tools = |i: usize| -> Vec<String> {
        sent[i].body["tools"]
            .as_array()
            .map(|t| {
                t.iter()
                    .map(|t| t["function"]["name"].as_str().unwrap_or("").to_owned())
                    .collect()
            })
            .unwrap_or_default()
    };
    assert!(
        !tools(0).contains(&"skill".to_owned()),
        "a thread without skills is not offered the tool"
    );
    assert!(
        tools(1).contains(&"skill".to_owned()),
        "a thread with an index is"
    );

    // v2 publishes on its own run and retires v1.
    let v2 = w.draft("deploy", "When you ship.", "Run make ship.").await;
    let (status, _) = w.publish(v2).await;
    assert_eq!(status, StatusCode::CONFLICT, "v1's run does not judge v2");
    let (_, state) = w
        .run("core", skill("deploy", "When you ship.", "Run make ship."))
        .await;
    assert_eq!(state, "passed");
    let (status, body) = w.publish(v2).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(w.state(v1).await, "retired");
    assert_eq!(w.state(v2).await, "published");

    // t1's index is frozen: loading `deploy` gives the v1 body it named.
    w.message(t1, "deploy it").await;
    let results: Vec<String> =
        w.h.db
            .connect()
            .await
            .query(
                "SELECT payload->>'output' FROM thread_events
              WHERE thread_id = $1 AND kind = 'tool.result' ORDER BY seq",
                &[&t1],
            )
            .await
            .unwrap()
            .iter()
            .map(|r| r.get(0))
            .collect();
    assert_eq!(
        results,
        vec!["Skill deploy:\n\nRun make deploy, then check health.".to_owned()]
    );
    assert!(w.block(t1).await.unwrap().contains("When you deploy."));
    let t2 = w.thread("after v2").await;
    let block = w.block(t2).await.unwrap();
    assert!(block.contains("- deploy: When you ship."), "{block}");

    // The trigger refuses a published state without a passing run.
    let failed = w.draft("other", "When other.", "Other steps.").await;
    let refused =
        w.h.db
            .connect()
            .await
            .execute(
                "UPDATE skills SET state = 'published', eval_run = $2, eval_candidate = 'sha256:x',
                    published_at = clock_timestamp() WHERE id = $1",
                &[&failed, &run1],
            )
            .await
            .unwrap_err();
    let message = refused
        .as_db_error()
        .map(|e| e.message().to_owned())
        .unwrap_or_default();
    assert!(message.contains("passing improve run"), "{message}");
}

#[tokio::test]
async fn the_candidate_loads_its_skill_then_its_next_reply_is_graded() {
    // Run 1: the candidate loads, then zooms. Run 2: it loads twice; the
    // second load is graded as it stands, so it fails.
    let mut judge = judged(&[loads("deploy"), zooms()], &[Reply::text("done")]);
    judge.extend(judged(
        &[loads("deploy"), loads("deploy")],
        &[Reply::text("done")],
    ));
    let w = World::new(vec![Reply::text("ok")], judge).await;
    let t0 = w.thread("a question").await;
    w.suite("core", t0).await;
    let body = "Run make deploy, then check health.";
    let (_, state) = w
        .run("core", skill("deploy", "When you deploy.", body))
        .await;
    assert_eq!(state, "passed");

    let sent = w.judge.requests();
    let at = first_calls(2, 1);
    let candidate = at.iter().find(|(arm, _)| *arm == Arm::Candidate).unwrap().1;
    let first = sent[candidate].body["messages"].as_array().unwrap().clone();
    let second = sent[candidate + 1].body["messages"]
        .as_array()
        .unwrap()
        .clone();
    // The second request is the first, the assistant's call and the tool's
    // output, byte for byte.
    assert_eq!(second.len(), first.len() + 2, "{second:?}");
    assert_eq!(&second[..first.len()], &first[..]);
    assert_eq!(second[first.len()]["role"], "assistant");
    assert_eq!(
        second[first.len()]["tool_calls"][0]["function"]["name"],
        "skill"
    );
    assert_eq!(second[first.len() + 1]["role"], "tool");
    assert_eq!(
        second[first.len() + 1]["content"],
        format!("Skill deploy:\n\n{body}")
    );
    // The candidate's index line is in its system text; the baseline's is not.
    for (arm, i) in &at {
        let system = sent[*i].body["messages"][0]["content"].as_str().unwrap();
        assert_eq!(
            system.contains("- deploy: When you deploy."),
            *arm == Arm::Candidate,
            "{arm:?}"
        );
    }
    let client = w.h.db.connect().await;
    let reasons: Vec<Option<String>> = client
        .query(
            "SELECT reason FROM eval_results WHERE arm = 'candidate' ORDER BY model_call",
            &[],
        )
        .await
        .unwrap()
        .iter()
        .map(|r| r.get(0))
        .collect();
    assert_eq!(reasons[0].as_deref(), Some("skill.loaded:deploy"));

    // A second load is not answered: two calls, and the reply graded as is.
    let before = w.judge.requests().len();
    let (_, state) = w
        .run("core", skill("deploy", "When you deploy.", "Again."))
        .await;
    assert_eq!(state, "failed");
    assert_eq!(
        w.judge.requests().len() - before,
        4,
        "two for the candidate, one per other arm"
    );
    let reasons: Vec<Option<String>> = client
        .query(
            "SELECT reason FROM eval_results WHERE arm = 'candidate' ORDER BY model_call",
            &[],
        )
        .await
        .unwrap()
        .iter()
        .map(|r| r.get(0))
        .collect();
    assert!(
        reasons[1]
            .as_deref()
            .is_some_and(|r| r.starts_with("skill.loaded:deploy; ")),
        "{reasons:?}"
    );
}

#[tokio::test]
async fn no_call_follows_a_load_once_another_control_plane_holds_the_run() {
    // The candidate's loading reply streams slowly. While it is out, another
    // control plane takes the run: the follow-up is never asked, and the
    // case is left unrecorded for the run's new holder.
    let judge = judged(
        &[loads("deploy").slow(300), zooms()],
        &[Reply::text("done")],
    );
    let w = World::new(vec![Reply::text("ok")], judge).await;
    let t0 = w.thread("a question").await;
    w.suite("core", t0).await;
    let at = first_calls(2, 1);
    let candidate = at.iter().find(|(arm, _)| *arm == Arm::Candidate).unwrap().1;
    let take = async {
        let client = w.h.db.connect().await;
        for _ in 0..500 {
            if w.judge.requests().len() > candidate {
                client
                    .execute(
                        "UPDATE eval_runs SET lease_owner = 'another',
                                lease_expires_at = clock_timestamp() + interval '1 hour'",
                        &[],
                    )
                    .await
                    .unwrap();
                return;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        panic!("the candidate was never called");
    };
    let ((_, state), ()) = tokio::join!(
        w.run(
            "core",
            skill("deploy", "When you deploy.", "Run make deploy.")
        ),
        take
    );
    assert_eq!(state, "running", "the run is the other control plane's now");
    assert_eq!(
        w.judge.requests().len(),
        candidate + 1,
        "no call after the run was taken"
    );
    let recorded: i64 =
        w.h.db
            .connect()
            .await
            .query_one(
                "SELECT count(*) FROM eval_results WHERE arm = 'candidate'",
                &[],
            )
            .await
            .unwrap()
            .get(0);
    assert_eq!(recorded, 0);
}

#[tokio::test]
async fn an_arm_whose_own_index_lists_a_skill_loads_it_too() {
    // Publish `deploy` on suite `boot`; a thread started afterwards has it in
    // its index. On suite `core`, cased on that thread, the baseline loads
    // `deploy` from its own index, then zooms.
    let mut judge = judged(&[loads("deploy"), zooms()], &[Reply::text("done")]);
    judge.extend(judged(&[zooms()], &[loads("deploy"), zooms()]));
    let w = World::new(vec![Reply::text("ok"), Reply::text("ok")], judge).await;
    let t0 = w.thread("a question").await;
    w.suite("boot", t0).await;
    let v1 = w.draft("deploy", "When you deploy.", "Deploy steps.").await;
    let (_, state) = w
        .run("boot", skill("deploy", "When you deploy.", "Deploy steps."))
        .await;
    assert_eq!(state, "passed");
    assert_eq!(w.publish(v1).await.0, StatusCode::OK);
    let t1 = w.thread("with an index").await;
    w.suite("core", t1).await;

    let before = w.judge.requests().len();
    let (_, _) = w
        .run("core", skill("other", "When other.", "Other steps."))
        .await;
    let sent = &w.judge.requests()[before..];
    for (arm, i) in first_calls(1, 2) {
        if arm == Arm::Candidate {
            continue;
        }
        let follow = sent[i + 1].body["messages"].as_array().unwrap();
        assert_eq!(
            follow.last().unwrap()["content"],
            "Skill deploy:\n\nDeploy steps.",
            "{arm:?} loads from its own index"
        );
    }
}

#[tokio::test]
async fn the_estimate_counts_the_call_after_a_load() {
    let w = World::new(vec![Reply::text("ok")], vec![]).await;
    let t0 = w.thread("a question").await;
    w.suite("core", t0).await;
    let (threads, control) = (&w.h.app.threads, &w.h.app.control);
    let alice = w.alice().await;
    let estimate = |body: String| {
        let alice = alice.clone();
        async move {
            threads
                .start_eval_run(
                    control,
                    &alice,
                    "acme",
                    "core",
                    World::new_run(skill("deploy", "When you deploy.", &body), "improve"),
                )
                .await
                .unwrap()
                .estimate_tokens
        }
    };
    let small = estimate("x".repeat(100)).await;
    let large = estimate("x".repeat(20_000)).await;
    // The body is sent only in the call after a load: without counting it,
    // the two estimates would be all but equal.
    assert!(
        large - small > 3_000,
        "the estimate left out the call after a load: {small} {large}"
    );
}

#[tokio::test]
async fn a_load_counts_the_reply_it_sends_back_and_the_next_one() {
    let w = World::new(vec![Reply::text("ok")], vec![]).await;
    let t0 = w.thread("a question").await;
    w.suite("core", t0).await;
    let (threads, control) = (&w.h.app.threads, &w.h.app.control);
    let alice = w.alice().await;
    let estimate = |model: &'static str| {
        let alice = alice.clone();
        async move {
            let run: NewRun = serde_json::from_value(json!({
                "candidate": {"skill": skill("deploy", "When you deploy.", "Run make deploy.")},
                "model": model, "repeats": 1, "mode": "improve", "budget_tokens": 1_000_000,
            }))
            .unwrap();
            threads
                .start_eval_run(control, &alice, "acme", "core", run)
                .await
                .unwrap()
                .estimate_tokens
        }
    };
    // "wide" allows 10,000 more output tokens per reply than "judge", and the
    // requests are the same, so the difference counts the replies allowed.
    let replies = (estimate("wide").await - estimate("judge").await) / 10_000;
    // One reply per arm, and two more for the candidate's load: the loading
    // reply, which the second request sends back, and the reply after it.
    assert_eq!(
        replies, 5,
        "the estimate left out the loading reply that the second call sends back"
    );
}

#[tokio::test]
async fn redacting_a_published_version_retires_it() {
    let judge = judged(&[loads("deploy"), zooms()], &[Reply::text("done")]);
    let w = World::new(vec![Reply::text("ok")], judge).await;
    let t0 = w.thread("a question").await;
    w.suite("core", t0).await;
    let v1 = w
        .draft("deploy", "When you deploy.", "Use the key AKIA-in-a-body.")
        .await;
    let (_, state) = w
        .run(
            "core",
            skill("deploy", "When you deploy.", "Use the key AKIA-in-a-body."),
        )
        .await;
    assert_eq!(state, "passed");
    assert_eq!(w.publish(v1).await.0, StatusCode::OK);

    let client = w.h.db.connect().await;
    client
        .batch_execute(&format!(
            "BEGIN;
             SET LOCAL hearth.redacting = 'skills';
             UPDATE skills SET body = 'Use the key [redacted].' WHERE id = '{v1}';
             COMMIT;"
        ))
        .await
        .map_err(|e| format!("{e:?}"))
        .unwrap();
    assert_eq!(
        w.state(v1).await,
        "retired",
        "a published text never changes in place"
    );
    let body: String = client
        .query_one("SELECT body FROM skills WHERE id = $1", &[&v1])
        .await
        .unwrap()
        .get(0);
    assert_eq!(body, "Use the key [redacted].");
    // Outside a redaction the text does not change.
    let refused = client
        .execute("UPDATE skills SET body = 'other' WHERE id = $1", &[&v1])
        .await
        .unwrap_err();
    let message = refused
        .as_db_error()
        .map(|e| e.message().to_owned())
        .unwrap_or_default();
    assert!(message.contains("does not change"), "{message}");
}

#[tokio::test]
async fn reload_uses_published_skill_versions_and_keeps_its_predecessors_version() {
    let mut judge = judged(&[loads("deploy"), zooms()], &[Reply::text("done")]);
    judge.extend(judged(&[loads("deploy"), zooms()], &[Reply::text("done")]));
    let w = World::new(
        vec![
            Reply::text("seed"),
            loads("deploy"),
            Reply::text("v1"),
            loads("deploy"),
            Reply::text("v2"),
            Reply::tool("s-again", "skill", json!({"name": "deploy"})),
            Reply::text("v1 again"),
        ],
        judge,
    )
    .await;
    let seed = w.thread("begin before any skill is published").await;
    w.suite("core", seed).await;
    let mut predecessors = Vec::new();
    let mut from = seed;
    let mut versions = Vec::new();
    for body in ["Deploy version one.", "Deploy version two."] {
        let version = w.draft("deploy", "When you deploy.", body).await;
        assert_eq!(
            w.run("core", skill("deploy", "When you deploy.", body))
                .await
                .1,
            "passed"
        );
        assert_eq!(w.publish(version).await.0, StatusCode::OK);
        let (status, next) = w
            .call(
                "POST",
                &format!("/api/v1/threads/{from}/configuration/reload"),
                Some(json!({"message": "load the current deployment procedure"})),
            )
            .await;
        assert_eq!(status, StatusCode::CREATED, "{next}");
        w.h.app.threads.idle_for_tests().await;
        let id: Uuid = next["id"].as_str().unwrap().parse().unwrap();
        assert_eq!(
            next["configuration"]["skills"],
            json!([version]),
            "reload must pin the published skill version"
        );
        let results: Vec<Value> =
            w.h.db
                .connect()
                .await
                .query(
                    "SELECT payload FROM thread_events WHERE thread_id=$1 AND kind='tool.result'",
                    &[&id],
                )
                .await
                .unwrap()
                .iter()
                .map(|r| r.get(0))
                .collect();
        assert!(
            results.iter().any(|p| p.to_string().contains(body)),
            "reload must load the body of its indexed version: {results:?}"
        );
        predecessors.push(from);
        versions.push(version);
        from = id;
    }
    let first = predecessors[1];
    w.message(first, "load deployment again").await;
    let results: Vec<Value> = w.h.db.connect().await.query("SELECT payload FROM thread_events WHERE thread_id=$1 AND kind='tool.result' ORDER BY seq", &[&first]).await.unwrap().iter().map(|r| r.get(0)).collect();
    assert_eq!(results.len(), 2);
    assert!(
        results[1].to_string().contains("Deploy version one."),
        "predecessor must keep its skill version: {results:?}"
    );
    assert_ne!(versions[0], versions[1]);
}
