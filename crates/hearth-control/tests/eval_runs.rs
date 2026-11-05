//! Eval suites and runs (docs/plans/eval-harness.md, phase 2): cases land on
//! their chain's side and held-out ones stay hidden; a run calls every arm
//! in turn, records each result as it lands, carries on after another
//! control plane, and reaches the gate's verdict, which is reused only while
//! everything it was reached on still holds. A call runs under a lease that
//! outlasts it, and a reason too long to store is cut to fit. A candidate's
//! tool set (docs/plans/eval-tool-sets.md) replaces the tools within each
//! thread's selection, its renamed calls are graded as the baseline tool,
//! `trim` needs a smaller tool block, and a model change is rechecked.
//!
//! Real PostgreSQL, scripted models (one records the threads, one answers
//! the eval), FakeRpc hosts. No provider is paid.
mod common;

use std::time::Duration;

use axum::http::StatusCode;
use common::harness::Harness;
use hearth_control::Error;
use hearth_control::eval::{Arm, Case, Configuration, Mode, Split, arm_order, split_for};
use hearth_control::models::{ModelConfig, ModelKind, Models};
use hearth_control::principal::Principal;
use hearth_control::threads::{NewRun, RunView, Threads, code_candidate};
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
        edit_format: None,
    }
}

const OVERRIDE: &str =
    "You are being evaluated. Zoom before you answer. Work in {workdir}.{verify}";

struct World {
    h: Harness,
    /// Answers the eval's calls, separately from the threads' own model.
    judge: ScriptedModel,
    _chat: ScriptedModel,
    _small: ScriptedModel,
    alice: String,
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
                        // Longer than a run's lease between results (60 s),
                        // so a lease that did not cover a call would lapse.
                        ModelConfig {
                            timeout_secs: 120,
                            ..model("judge", &urls.2)
                        },
                        // Offered a model-specific tool block, which the eval
                        // arms do not build: no verdict may cover it.
                        ModelConfig {
                            edit_format: Some(
                                hearth_control::improvement::EditFormat::StringReplace,
                            ),
                            ..model("edit", &urls.2)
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
        h.login("carol").await;
        for (route, body) in [
            ("/api/v1/teams", json!({"slug": "acme", "name": "Acme"})),
            (
                "/api/v1/teams/acme/members",
                json!({"email": "alice@example.test", "role": "member"}),
            ),
            // In the team, with no grant on alice's machine.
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
            judge,
            _chat: chat,
            _small: small,
            alice,
            bob,
        }
    }

    async fn call(
        &self,
        token: &str,
        method: &str,
        route: &str,
        body: Option<Value>,
    ) -> (StatusCode, Value) {
        let (status, reply, _) = self.h.call(method, route, Some(token), body).await;
        (status, reply)
    }

    /// A thread with one turn, run to its end.
    async fn thread(&self, text: &str) -> Uuid {
        let (status, body) = self
            .call(
                &self.alice,
                "POST",
                "/api/v1/teams/acme/machines/dev/threads",
                Some(json!({"message": text})),
            )
            .await;
        assert_eq!(status, StatusCode::CREATED, "{body}");
        self.h.app.threads.idle_for_tests().await;
        body["id"].as_str().unwrap().parse().unwrap()
    }

    /// The thread that continues `id` on the small model.
    async fn successor(&self, id: Uuid) -> Uuid {
        let (status, body) = self
            .call(
                &self.alice,
                "POST",
                &format!("/api/v1/threads/{id}/successor"),
                Some(json!({"model": "small", "message": "go on"})),
            )
            .await;
        assert!(status.is_success(), "{body}");
        self.h.app.threads.idle_for_tests().await;
        body["id"].as_str().unwrap().parse().unwrap()
    }

    /// The first `turn.started` of a thread.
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
        }
    }

    /// Give the suite a salt that puts each root on the side asked for.
    async fn salt_for(&self, suite: &str, sides: &[(Uuid, Split)]) {
        let salt = (0..100_000_u128)
            .map(|i| Uuid::from_u128(i).as_bytes().to_vec())
            .find(|salt| {
                sides
                    .iter()
                    .all(|(root, side)| split_for(salt, *root) == *side)
            })
            .expect("a salt with those sides");
        self.h
            .db
            .connect()
            .await
            .execute(
                "UPDATE eval_suites SET split_salt = $2 WHERE name = $1",
                &[&suite, &salt],
            )
            .await
            .unwrap();
    }

    async fn advance(&self) -> usize {
        let mut made = 0;
        loop {
            let n = self
                .h
                .app
                .threads
                .advance_evals(&self.h.app.control)
                .await
                .unwrap();
            if n == 0 {
                return made;
            }
            made += n;
        }
    }

    async fn run(&self, who: &Principal, id: Uuid) -> RunView {
        self.h
            .app
            .threads
            .eval_run(&self.h.app.control, who, "acme", id)
            .await
            .unwrap()
    }
}

/// A case whose grader wants a `zoom` first, proved by its replies.
fn case(name: &str, thread: Uuid, turn: i64, must_pass: bool) -> Case {
    serde_json::from_value(json!({
        "name": name, "thread": thread, "turn": turn, "step": 0, "must_pass": must_pass,
        "grader": {"next_action": {"tool": "zoom"}},
        "replies": {
            "pass": [{"calls": [{"name": "zoom", "arguments": {"id": 0, "n": 1}}]}],
            "fail": [{"reply": {"text": "done"}, "reason": "next_action.answered"}],
        },
    }))
    .unwrap()
}

fn zooms() -> Reply {
    Reply::tool("z", "zoom", json!({"id": 0, "n": 1}))
}

fn answers() -> Reply {
    Reply::text("done")
}

fn run_of(candidate: Value, repeats: i32, budget: i64) -> NewRun {
    serde_json::from_value(json!({
        "candidate": candidate, "model": "judge", "repeats": repeats,
        "mode": "improve", "budget_tokens": budget,
    }))
    .unwrap()
}

#[tokio::test]
async fn a_case_lands_on_its_chains_side_and_held_out_cases_stay_hidden() {
    let w = World::new(vec![answers(), answers()], vec![]).await;
    let alice = w.person("alice").await;
    let first = w.thread("first conversation").await;
    let next = w.successor(first).await;
    let other = w.thread("another conversation").await;
    let threads = &w.h.app.threads;
    let control = &w.h.app.control;
    threads
        .create_eval_suite(control, &alice, "acme", "core")
        .await
        .unwrap();
    // The chain's root held out; its successor alone, and the other thread,
    // on the dev side: a split by case would put the successor on dev.
    w.salt_for(
        "core",
        &[
            (first, Split::HeldOut),
            (next, Split::Dev),
            (other, Split::Dev),
        ],
    )
    .await;
    for (name, thread) in [("root", first), ("successor", next), ("other", other)] {
        let turn = w.turn(thread).await;
        threads
            .add_eval_case(
                control,
                &alice,
                "acme",
                "core",
                &case(name, thread, turn, false),
            )
            .await
            .unwrap();
    }
    let listed = threads
        .eval_cases(control, &alice, "acme", "core")
        .await
        .unwrap();
    let names: Vec<&str> = listed.cases.iter().map(|c| c.name.as_str()).collect();
    assert_eq!(names, ["other"], "held-out cases are never listed");
    assert_eq!(
        listed.held_out_cases, 2,
        "the successor stays with its chain"
    );
    assert_eq!(listed.version, 4, "each case added a version");
    let suites = threads.eval_suites(control, &alice, "acme").await.unwrap();
    assert_eq!((suites[0].dev_cases, suites[0].held_out_cases), (1, 2));

    // Through the API too: no route reads a held-out case.
    let (status, body) = w
        .call(&w.alice, "GET", "/api/v1/teams/acme/evals/core/cases", None)
        .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["cases"].as_array().unwrap().len(), 1);
    assert!(!body.to_string().contains("successor"), "{body}");
}

#[tokio::test]
async fn a_case_needs_a_proved_grader_a_viewable_point_and_its_own_name() {
    let w = World::new(vec![answers()], vec![]).await;
    let (alice, bob, carol) = (
        w.person("alice").await,
        w.person("bob").await,
        w.person("carol").await,
    );
    let id = w.thread("a question").await;
    let turn = w.turn(id).await;
    let threads = &w.h.app.threads;
    let control = &w.h.app.control;
    threads
        .create_eval_suite(control, &alice, "acme", "core")
        .await
        .unwrap();
    let add = |who: &Principal, c: Case| {
        let who = who.clone();
        async move {
            threads
                .add_eval_case(control, &who, "acme", "core", &c)
                .await
        }
    };
    // A grader its own replies do not prove.
    let mut unproved = case("x", id, turn, false);
    unproved.replies.fail[0].reason = "never.called:deploy".into();
    assert!(
        matches!(add(&alice, unproved).await, Err(Error::Invalid(m)) if m.contains("does not prove"))
    );
    // A member who may not view the thread, and someone outside the team.
    assert!(matches!(
        add(&bob, case("x", id, turn, false)).await,
        Err(Error::Denied(_) | Error::NotFound(_))
    ));
    assert!(matches!(
        add(&carol, case("x", id, turn, false)).await,
        Err(Error::Denied(_) | Error::NotFound(_))
    ));
    // A step the run does not have.
    let mut far = case("x", id, turn, false);
    far.step = 5;
    assert!(matches!(add(&alice, far).await, Err(Error::Invalid(_))));
    let added = add(&alice, case("x", id, turn, false)).await.unwrap();
    assert_eq!(added.version, 2);
    assert!(matches!(
        add(&alice, case("x", id, turn, false)).await,
        Err(Error::Conflict(_))
    ));
    // Bob cannot remove what he may not view; alice can, once.
    assert!(matches!(
        threads
            .remove_eval_case(control, &bob, "acme", "core", "x")
            .await,
        Err(Error::NotFound(_))
    ));
    let removed = threads
        .remove_eval_case(control, &alice, "acme", "core", "x")
        .await
        .unwrap();
    assert_eq!(removed.version, 3);
    assert_eq!(removed.dev_cases + removed.held_out_cases, 0);
    assert!(matches!(
        threads
            .remove_eval_case(control, &alice, "acme", "core", "x")
            .await,
        Err(Error::NotFound(_))
    ));
}

/// Two held-out cases, two repeats: the candidate zooms, the baseline and
/// its replica answer at once. The eval model is scripted in the order the
/// runner calls the arms.
async fn decisive(skip: usize) -> (World, Uuid, Principal) {
    let mut judge = Vec::new();
    for case in 0..2 {
        for repeat in 0..2 {
            for arm in arm_order(case, repeat) {
                judge.push(if arm == Arm::Candidate {
                    zooms()
                } else {
                    answers()
                });
            }
        }
    }
    let judge = judge.into_iter().skip(skip).collect();
    let w = World::new(vec![answers(), answers(), answers()], judge).await;
    let alice = w.person("alice").await;
    let a = w.thread("first question").await;
    let b = w.thread("second question").await;
    let threads = &w.h.app.threads;
    let control = &w.h.app.control;
    threads
        .create_eval_suite(control, &alice, "acme", "core")
        .await
        .unwrap();
    w.salt_for("core", &[(a, Split::HeldOut), (b, Split::HeldOut)])
        .await;
    for (name, id) in [("a", a), ("b", b)] {
        let turn = w.turn(id).await;
        threads
            .add_eval_case(control, &alice, "acme", "core", &case(name, id, turn, true))
            .await
            .unwrap();
    }
    let run = threads
        .start_eval_run(
            control,
            &alice,
            "acme",
            "core",
            run_of(
                json!({"system": OVERRIDE, "tools": {"zoom": "Open a line. Use it first."}}),
                2,
                1_000_000,
            ),
        )
        .await
        .unwrap();
    assert_eq!((run.state.as_str(), run.done, run.total), ("queued", 0, 12));
    (w, run.id, alice)
}

#[tokio::test]
async fn a_run_calls_each_arm_in_turn_and_reaches_the_gates_verdict() {
    let (w, id, alice) = decisive(0).await;
    assert_eq!(w.advance().await, 12);
    let run = w.run(&alice, id).await;
    assert_eq!(run.state, "passed", "{run:?}");
    // A control plane with no extra tools reports the code's own digest as
    // its baseline: the one docs/verification/evals/CONFIGURATION records.
    assert_eq!(
        run.baseline,
        hearth_control::threads::code_configuration_digest()
    );
    let verdict = run.verdict.unwrap();
    assert_eq!(
        (
            verdict.baseline,
            verdict.replica,
            verdict.candidate,
            verdict.floor
        ),
        (0, 0, 4, 0)
    );
    assert_eq!(verdict.held_out_cases, 2);
    assert!(
        run.dev.is_empty(),
        "held-out cases are reported only as counts"
    );

    // Each arm was sent its own configuration, in the order it ran.
    let sent = w.judge.requests();
    assert_eq!(sent.len(), 12);
    let mut i = 0;
    for case in 0..2 {
        for repeat in 0..2 {
            for arm in arm_order(case, repeat) {
                let body = &sent[i].body;
                let system = body["messages"][0]["content"].as_str().unwrap();
                let zoom = body["tools"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .find(|t| t["function"]["name"] == "zoom")
                    .unwrap();
                let described = zoom["function"]["description"] == "Open a line. Use it first.";
                let overridden = system.starts_with("You are being evaluated.");
                assert_eq!(
                    (overridden, described),
                    (arm == Arm::Candidate, arm == Arm::Candidate),
                    "call {i}: {arm:?}"
                );
                i += 1;
            }
        }
    }

    // Spent on the ledger as alice's eval, never as the threads' turns.
    let client = w.h.db.connect().await;
    let ledger: Vec<(String, Uuid, String)> = client
        .query(
            "SELECT purpose, user_id, outcome FROM model_calls WHERE model = 'judge'",
            &[],
        )
        .await
        .unwrap()
        .iter()
        .map(|r| (r.get(0), r.get(1), r.get(2)))
        .collect();
    assert_eq!(ledger.len(), 12);
    assert!(ledger.iter().all(|(p, user, outcome)| {
        p == "eval" && Some(*user) == alice.user_id() && outcome == "ok"
    }));
}

#[tokio::test]
async fn a_model_with_its_own_edit_format_is_neither_evaluated_nor_given_a_verdict() {
    let (w, id, alice) = decisive(0).await;
    w.advance().await;
    let run = w.run(&alice, id).await;
    let threads = &w.h.app.threads;
    let control = &w.h.app.control;
    match threads
        .eval_verdict(
            control,
            &alice,
            "acme",
            "core",
            &run.candidate,
            "edit",
            None,
        )
        .await
    {
        Err(Error::Invalid(why)) => assert!(why.contains("edit_format"), "{why}"),
        other => panic!("a verdict lookup on an edit_format model must refuse: {other:?}"),
    }
    let started = threads
        .start_eval_run(
            control,
            &alice,
            "acme",
            "core",
            NewRun {
                model: Some("edit".into()),
                ..run_of(json!({}), 1, 1_000_000)
            },
        )
        .await;
    assert!(
        matches!(&started, Err(Error::Invalid(why)) if why.contains("edit_format")),
        "a run on an edit_format model must refuse: {started:?}"
    );
}

#[tokio::test]
async fn a_verdict_is_reused_only_while_its_suite_model_and_graders_hold() {
    let (w, id, alice) = decisive(0).await;
    w.advance().await;
    let run = w.run(&alice, id).await;
    let threads = &w.h.app.threads;
    let control = &w.h.app.control;
    let found = threads
        .eval_verdict(
            control,
            &alice,
            "acme",
            "core",
            &run.candidate,
            "judge",
            None,
        )
        .await
        .unwrap();
    assert_eq!(found.map(|r| r.id), Some(id));
    // Another model, or the baseline's own digest, has no verdict.
    assert!(
        threads
            .eval_verdict(
                control,
                &alice,
                "acme",
                "core",
                &run.candidate,
                "chat",
                None
            )
            .await
            .unwrap()
            .is_none()
    );
    assert!(
        threads
            .eval_verdict(
                control,
                &alice,
                "acme",
                "core",
                &run.baseline,
                "judge",
                None
            )
            .await
            .unwrap()
            .is_none()
    );
    // A new case is a new suite version: the verdict no longer holds.
    let c = w.thread("third question").await;
    let turn = w.turn(c).await;
    threads
        .add_eval_case(control, &alice, "acme", "core", &case("c", c, turn, false))
        .await
        .unwrap();
    assert!(
        threads
            .eval_verdict(
                control,
                &alice,
                "acme",
                "core",
                &run.candidate,
                "judge",
                None
            )
            .await
            .unwrap()
            .is_none()
    );
}

#[tokio::test]
async fn an_expired_run_is_uncertain_and_never_replayed() {
    // The judge is scripted from the second call on: the first was answered
    // before the other control plane stopped.
    let (w, id, alice) = decisive(1).await;
    // A control plane recorded the first case's first arm, then stopped.
    let client = w.h.db.connect().await;
    let first: i64 = client
        .query_one("SELECT min(id) FROM eval_cases", &[])
        .await
        .unwrap()
        .get(0);
    client
        .execute(
            "UPDATE eval_runs SET state = 'running', lease_owner = 'gone',
                    lease_expires_at = clock_timestamp() - interval '1 second' WHERE id = $1",
            &[&id],
        )
        .await
        .unwrap();
    client
        .execute(
            "INSERT INTO eval_results (run_id, case_id, arm, repeat, pass, reason)
             VALUES ($1, $2, $3, 0, false, 'next_action.answered')",
            &[&id, &first, &arm_order(0, 0)[0].as_str()],
        )
        .await
        .unwrap();
    assert_eq!(
        w.advance().await,
        0,
        "an expired run must not issue new calls"
    );
    let run = w.run(&alice, id).await;
    assert_eq!((run.state.as_str(), run.done), ("uncertain", 1), "{run:?}");
    let decision = json!({"job":{"type":"evaluation", "run_id":id}, "disposition":"partially_completed", "evidence":"Reviewed the recorded results."});
    let (denied, _) = w
        .call(
            &w.bob,
            "POST",
            "/api/v1/job-reconciliations",
            Some(decision.clone()),
        )
        .await;
    assert_eq!(
        denied,
        StatusCode::FORBIDDEN,
        "only the evaluation starter can record a finding"
    );
    let (status, body) = w
        .call(
            &w.alice,
            "POST",
            "/api/v1/job-reconciliations",
            Some(decision.clone()),
        )
        .await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    let (duplicate, _) = w
        .call(
            &w.alice,
            "POST",
            "/api/v1/job-reconciliations",
            Some(decision),
        )
        .await;
    assert_eq!(
        duplicate,
        StatusCode::CONFLICT,
        "a finding cannot be overwritten"
    );
    let path = format!("/api/v1/job-reconciliations?job_type=evaluation&job_key={id}");
    let (status, finding) = w.call(&w.alice, "GET", &path, None).await;
    assert_eq!(status, StatusCode::OK, "{finding}");
    assert_eq!(finding["evidence"], "Reviewed the recorded results.");
    assert_eq!(
        w.call(&w.bob, "GET", &path, None).await.0,
        StatusCode::FORBIDDEN
    );

    assert_eq!(
        w.advance().await,
        0,
        "reconciliation must not replay the evaluation"
    );
    assert!(
        w.judge.requests().is_empty(),
        "an uncertain evaluation was replayed"
    );
}

#[tokio::test]
async fn an_ambiguous_provider_error_is_uncertain_and_not_retried() {
    let w = World::new(
        vec![answers()],
        vec![
            Reply::error(500, "overloaded"),
            Reply::error(500, "overloaded"),
        ],
    )
    .await;
    let alice = w.person("alice").await;
    let id = w.thread("a question").await;
    let turn = w.turn(id).await;
    let threads = &w.h.app.threads;
    let control = &w.h.app.control;
    threads
        .create_eval_suite(control, &alice, "acme", "core")
        .await
        .unwrap();
    w.salt_for("core", &[(id, Split::HeldOut)]).await;
    threads
        .add_eval_case(
            control,
            &alice,
            "acme",
            "core",
            &case("only", id, turn, false),
        )
        .await
        .unwrap();
    let run = threads
        .start_eval_run(
            control,
            &alice,
            "acme",
            "core",
            run_of(json!({}), 1, 1_000_000),
        )
        .await
        .unwrap();
    assert_eq!(w.advance().await, 0);
    let run = w.run(&alice, run.id).await;
    assert_eq!(run.state, "uncertain", "{run:?}");
    assert_eq!(
        run.reason.as_deref(),
        Some("model outcome is uncertain and requires reconciliation")
    );
    assert!(
        run.verdict.is_none(),
        "an uncertain call cannot produce a verdict"
    );
    assert_eq!(
        w.judge.requests().len(),
        1,
        "an ambiguous call must not be retried"
    );
}

/// One held-out case on a fresh thread and a run started on it, the judge
/// answering each arm in the runner's order.
async fn single(judge: impl Fn(Arm) -> Reply) -> (World, Uuid, Principal) {
    let judge = arm_order(0, 0).into_iter().map(judge).collect();
    let w = World::new(vec![answers()], judge).await;
    let alice = w.person("alice").await;
    let id = w.thread("a question").await;
    let turn = w.turn(id).await;
    let threads = &w.h.app.threads;
    let control = &w.h.app.control;
    threads
        .create_eval_suite(control, &alice, "acme", "core")
        .await
        .unwrap();
    w.salt_for("core", &[(id, Split::HeldOut)]).await;
    threads
        .add_eval_case(
            control,
            &alice,
            "acme",
            "core",
            &case("only", id, turn, false),
        )
        .await
        .unwrap();
    let run = threads
        .start_eval_run(
            control,
            &alice,
            "acme",
            "core",
            run_of(json!({}), 1, 1_000_000),
        )
        .await
        .unwrap();
    (w, run.id, alice)
}

#[tokio::test]
async fn a_call_runs_under_a_lease_that_outlasts_its_timeout() {
    // The first call streams slowly. While it is out, the run's lease must
    // still cover the call's whole timeout, or another control plane could
    // take the run and ask the same call again.
    let (w, id, _) = single(|_| answers().slow(300)).await;
    let watch = async {
        let client = w.h.db.connect().await;
        for _ in 0..500 {
            if !w.judge.requests().is_empty() {
                return client
                    .query_one(
                        "SELECT extract(epoch FROM lease_expires_at - clock_timestamp())::float8
                           FROM eval_runs WHERE id = $1",
                        &[&id],
                    )
                    .await
                    .unwrap()
                    .get::<_, f64>(0);
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        panic!("the judge was never called");
    };
    let (made, left) = tokio::join!(w.advance(), watch);
    assert_eq!(made, 3);
    assert!(
        left > 120.0,
        "the lease had {left:.1} s left while a call with a 120 s timeout was out"
    );
}

#[tokio::test]
async fn a_reason_longer_than_a_result_keeps_is_cut_to_fit() {
    // The candidate calls a tool whose name is longer than a stored reason
    // may be, and the grader's reason names that tool.
    let long = "x".repeat(600);
    let (w, id, alice) = single(|arm| {
        if arm == Arm::Candidate {
            Reply::tool("c", &long, json!({}))
        } else {
            answers()
        }
    })
    .await;
    assert_eq!(w.advance().await, 3, "every result is recorded");
    let run = w.run(&alice, id).await;
    assert_eq!((run.state.as_str(), run.done), ("failed", 3), "{run:?}");
    let reason: String =
        w.h.db
            .connect()
            .await
            .query_one(
                "SELECT reason FROM eval_results WHERE run_id = $1 AND arm = 'candidate'",
                &[&id],
            )
            .await
            .unwrap()
            .get(0);
    assert_eq!(reason.chars().count(), 500);
    assert!(reason.starts_with("next_action.called:xxx"), "{reason}");
    assert!(reason.ends_with('…'), "{reason}");
}

#[tokio::test]
async fn a_run_over_its_budget_or_on_cases_its_starter_cannot_view_never_starts() {
    let w = World::new(vec![answers()], vec![zooms()]).await;
    let (alice, bob) = (w.person("alice").await, w.person("bob").await);
    let id = w.thread("a question").await;
    let turn = w.turn(id).await;
    let threads = &w.h.app.threads;
    let control = &w.h.app.control;
    threads
        .create_eval_suite(control, &alice, "acme", "core")
        .await
        .unwrap();
    threads
        .add_eval_case(
            control,
            &alice,
            "acme",
            "core",
            &case("only", id, turn, false),
        )
        .await
        .unwrap();
    assert!(matches!(
        threads.start_eval_run(control, &alice, "acme", "core", run_of(json!({}), 3, 10)).await,
        Err(Error::Invalid(m)) if m.contains("over its budget")
    ));
    assert!(matches!(
        threads.start_eval_run(control, &bob, "acme", "core", run_of(json!({}), 1, 1_000_000)).await,
        Err(Error::Denied(m)) if m.contains("cannot be rebuilt")
    ));
    assert!(matches!(
        threads
            .start_eval_run(control, &alice, "acme", "core", run_of(json!({"tools": {"nope": "x"}}), 1, 1_000_000))
            .await,
        Err(Error::Invalid(m)) if m.contains("no tool nope")
    ));
    assert_eq!(w.judge.requests().len(), 0, "nothing was called");
    let client = w.h.db.connect().await;
    let runs: i64 = client
        .query_one("SELECT count(*) FROM eval_runs", &[])
        .await
        .unwrap()
        .get(0);
    assert_eq!(runs, 0);
}

#[tokio::test]
async fn the_api_runs_a_suite_end_to_end() {
    let w = World::new(vec![answers()], (0..3).map(|_| zooms()).collect()).await;
    let id = w.thread("a question").await;
    let turn = w.turn(id).await;
    let (status, body) = w
        .call(
            &w.alice,
            "POST",
            "/api/v1/teams/acme/evals",
            Some(json!({"name": "core"})),
        )
        .await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    w.salt_for("core", &[(id, Split::Dev)]).await;
    let (status, body) = w
        .call(
            &w.alice,
            "POST",
            "/api/v1/teams/acme/evals/core/cases",
            Some(serde_json::to_value(case("only", id, turn, false)).unwrap()),
        )
        .await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    assert!(body.get("split").is_none(), "{body}");
    let (status, run) = w
        .call(
            &w.alice,
            "POST",
            "/api/v1/teams/acme/evals/core/runs",
            Some(json!({"model": "judge", "repeats": 1, "mode": "hold", "budget_tokens": 1000000})),
        )
        .await;
    assert_eq!(status, StatusCode::ACCEPTED, "{run}");
    w.advance().await;
    let route = format!(
        "/api/v1/teams/acme/evals/core/runs/{}",
        run["id"].as_str().unwrap()
    );
    let (status, shown) = w.call(&w.alice, "GET", &route, None).await;
    assert_eq!(status, StatusCode::OK, "{shown}");
    // A dev case only: reported per case, and no held-out case to gate on.
    assert_eq!(shown["state"], "failed", "{shown}");
    assert_eq!(shown["verdict"]["reason"], "no_held_out_cases");
    assert_eq!(shown["dev"][0]["candidate"], 1);
    // Bob is in the team but may not view the case: he sees no dev result.
    let (status, his) = w.call(&w.bob, "GET", &route, None).await;
    assert_eq!(status, StatusCode::OK, "{his}");
    assert_eq!(his["dev"], json!([]));
    let (status, _) = w
        .call(
            &w.alice,
            "GET",
            "/api/v1/teams/acme/evals/core/verdict?candidate=x&model=judge",
            None,
        )
        .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
}

/// The tool names one request offered.
fn offered(body: &Value) -> Vec<String> {
    body["tools"]
        .as_array()
        .unwrap()
        .iter()
        .map(|t| t["function"]["name"].as_str().unwrap().to_owned())
        .collect()
}

/// The code's own tools, `zoom` renamed `open_line` with its `id` called
/// `line`, and graded as `zoom`.
fn renamed_zoom() -> Configuration {
    let mut candidate = code_candidate();
    let zoom = candidate
        .tool_set
        .as_mut()
        .unwrap()
        .iter_mut()
        .find(|t| t.name == "zoom")
        .unwrap();
    zoom.name = "open_line".into();
    zoom.parameters = json!({
        "type": "object",
        "properties": {"line": {"type": "integer", "minimum": 0}, "n": {"type": "integer", "minimum": 1}},
        "required": ["line", "n"],
        "additionalProperties": false
    });
    candidate.grade_as = serde_json::from_value(json!({
        "open_line": {"tool": "zoom", "arguments": {"/id": "/line", "/n": "/n"}}
    }))
    .unwrap();
    candidate
}

#[tokio::test]
async fn a_renamed_tool_is_offered_to_the_candidate_and_graded_as_the_baseline_tool() {
    // Every arm calls `open_line`. Only the candidate was offered it, and
    // only its call is graded as `zoom`.
    let open = || Reply::tool("o", "open_line", json!({"line": 0, "n": 1}));
    let w = World::new(vec![answers()], arm_order(0, 0).map(|_| open()).to_vec()).await;
    let alice = w.person("alice").await;
    let id = w.thread("a question").await;
    let turn = w.turn(id).await;
    let threads = &w.h.app.threads;
    let control = &w.h.app.control;
    threads
        .create_eval_suite(control, &alice, "acme", "core")
        .await
        .unwrap();
    w.salt_for("core", &[(id, Split::HeldOut)]).await;
    threads
        .add_eval_case(
            control,
            &alice,
            "acme",
            "core",
            &case("only", id, turn, false),
        )
        .await
        .unwrap();
    let candidate = renamed_zoom();
    let grading = candidate.grading_digest().unwrap();
    let new = run_of(serde_json::to_value(&candidate).unwrap(), 1, 1_000_000);
    let run = threads
        .start_eval_run(control, &alice, "acme", "core", new)
        .await
        .unwrap();
    assert_eq!(run.grading.as_deref(), Some(grading.as_str()));
    assert!(
        run.baseline_tool_tokens > 0 && run.candidate_tool_tokens > 0,
        "{run:?}"
    );
    assert_eq!(run.dropped.held_out, 0, "zoom is graded as, not dropped");
    assert_eq!(w.advance().await, 3);
    let run = w.run(&alice, run.id).await;
    assert_eq!(run.state, "passed", "{run:?}");
    let verdict = run.verdict.clone().unwrap();
    assert_eq!(
        (verdict.baseline, verdict.replica, verdict.candidate),
        (0, 0, 1)
    );

    for (arm, request) in arm_order(0, 0).iter().zip(w.judge.requests()) {
        let names = offered(&request.body);
        let renamed = names.contains(&"open_line".to_owned());
        let original = names.contains(&"zoom".to_owned());
        assert_eq!(
            (renamed, original),
            (*arm == Arm::Candidate, *arm != Arm::Candidate),
            "{arm:?}"
        );
    }
    let reasons: Vec<(String, Option<String>)> =
        w.h.db
            .connect()
            .await
            .query(
                "SELECT arm, reason FROM eval_results WHERE run_id = $1 ORDER BY arm",
                &[&run.id],
            )
            .await
            .unwrap()
            .iter()
            .map(|r| (r.get(0), r.get(1)))
            .collect();
    assert_eq!(
        reasons,
        [
            (
                "baseline".into(),
                Some("next_action.called:open_line".into())
            ),
            ("candidate".into(), None),
            (
                "replica".into(),
                Some("next_action.called:open_line".into())
            ),
        ],
        "only the candidate's call is translated"
    );

    // The verdict holds for this grading only.
    let found = |grading: Option<String>| {
        let candidate = run.candidate.clone();
        let alice = alice.clone();
        async move {
            threads
                .eval_verdict(
                    control,
                    &alice,
                    "acme",
                    "core",
                    &candidate,
                    "judge",
                    grading.as_deref(),
                )
                .await
                .unwrap()
                .map(|r| r.id)
        }
    };
    assert_eq!(found(Some(grading)).await, Some(run.id));
    assert_eq!(found(None).await, None);
    let other = "sha256:".to_owned() + &"0".repeat(64);
    assert_eq!(found(Some(other)).await, None);
}

#[tokio::test]
async fn a_tool_set_keeps_each_threads_selection_and_names_the_cases_it_drops() {
    let w = World::new(
        vec![answers(), answers()],
        (0..3).map(|_| answers()).collect(),
    )
    .await;
    let alice = w.person("alice").await;
    let first = w.thread("a question").await;
    // A successor offered `read_file` alone.
    let (status, body) = w
        .call(
            &w.alice,
            "POST",
            &format!("/api/v1/threads/{first}/configuration/reload"),
            Some(json!({"message": "read only", "tools": ["read_file"]})),
        )
        .await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    w.h.app.threads.idle_for_tests().await;
    let id: Uuid = body["id"].as_str().unwrap().parse().unwrap();
    let turn = w.turn(id).await;
    let threads = &w.h.app.threads;
    let control = &w.h.app.control;
    threads
        .create_eval_suite(control, &alice, "acme", "core")
        .await
        .unwrap();
    w.salt_for("core", &[(first, Split::HeldOut)]).await;
    threads
        .add_eval_case(
            control,
            &alice,
            "acme",
            "core",
            &case("only", id, turn, false),
        )
        .await
        .unwrap();
    let mut candidate = code_candidate();
    candidate.tool_set.as_mut().unwrap().push(
        serde_json::from_value(json!({
            "name": "brand_new", "description": "A tool the code does not have yet.",
            "parameters": {"type": "object", "properties": {}}
        }))
        .unwrap(),
    );
    let new = run_of(serde_json::to_value(&candidate).unwrap(), 1, 1_000_000);
    let run = threads
        .start_eval_run(control, &alice, "acme", "core", new)
        .await
        .unwrap();
    assert_eq!(w.advance().await, 3);
    assert_eq!(w.run(&alice, run.id).await.state, "failed");
    for (arm, request) in arm_order(0, 0).iter().zip(w.judge.requests()) {
        let expected: &[&str] = if *arm == Arm::Candidate {
            &["read_file", "brand_new"]
        } else {
            &["read_file"]
        };
        assert_eq!(offered(&request.body), expected, "{arm:?}");
    }

    // A tool set without `zoom` drops the case expecting it, before any call.
    let mut without = code_candidate();
    without
        .tool_set
        .as_mut()
        .unwrap()
        .retain(|t| t.name != "zoom");
    let new = run_of(serde_json::to_value(&without).unwrap(), 1, 1_000_000);
    let queued = threads
        .start_eval_run(control, &alice, "acme", "core", new)
        .await
        .unwrap();
    assert_eq!((queued.dropped.held_out, queued.dropped.dev.len()), (1, 0));

    // Descriptions and a whole tool set are not both.
    let mut both = serde_json::to_value(code_candidate()).unwrap();
    both["tools"] = json!({"zoom": "Open a line."});
    assert!(matches!(
        threads.start_eval_run(control, &alice, "acme", "core", run_of(both, 1, 1_000_000)).await,
        Err(Error::Invalid(m)) if m.contains("not both")
    ));
}

fn todo_step(i: usize) -> Reply {
    Reply::tool(
        format!("todo-{i}"),
        "todo",
        json!({"phases": [{"id": "p1", "title": "Answer", "tasks": [
            {"id": "t1", "text": format!("step {i}"), "state": "in_progress"}
        ]}]}),
    )
}

#[tokio::test]
async fn trim_passes_a_smaller_tool_set_that_holds_and_refuses_one_that_is_not_smaller() {
    // Ten decision points of one turn: nine `todo` calls, then an answer.
    let mut chat: Vec<Reply> = (0..9).map(todo_step).collect();
    chat.push(answers());
    let w = World::new(chat, (0..60).map(|_| zooms()).collect()).await;
    let alice = w.person("alice").await;
    let id = w.thread("a long question").await;
    let turn = w.turn(id).await;
    let threads = &w.h.app.threads;
    let control = &w.h.app.control;
    threads
        .create_eval_suite(control, &alice, "acme", "core")
        .await
        .unwrap();
    w.salt_for("core", &[(id, Split::HeldOut)]).await;
    for step in 0..10 {
        let mut c = case(&format!("step-{step}"), id, turn, false);
        c.step = step;
        threads
            .add_eval_case(control, &alice, "acme", "core", &c)
            .await
            .unwrap();
    }
    let trim = |candidate: &Configuration| {
        let mut new = run_of(serde_json::to_value(candidate).unwrap(), 1, 10_000_000);
        new.mode = Mode::Trim;
        new
    };
    let mut smaller = code_candidate();
    smaller
        .tool_set
        .as_mut()
        .unwrap()
        .retain(|t| t.name != "lsp_rename");
    let run = threads
        .start_eval_run(control, &alice, "acme", "core", trim(&smaller))
        .await
        .unwrap();
    assert_eq!(w.advance().await, 30);
    let run = w.run(&alice, run.id).await;
    assert_eq!(
        (run.state.as_str(), run.mode),
        ("passed", Mode::Trim),
        "{run:?}"
    );
    let verdict = run.verdict.unwrap();
    assert!(
        verdict.candidate_tool_tokens < verdict.baseline_tool_tokens,
        "{verdict:?}"
    );
    assert_eq!(
        verdict.baseline_tool_tokens,
        run.baseline_tool_tokens as u64
    );
    let measured = verdict.measured_input.expect("the ledger's counts");
    assert_eq!(measured.calls, 30);

    // The code's own tools are no smaller than the baseline.
    let run = threads
        .start_eval_run(control, &alice, "acme", "core", trim(&code_candidate()))
        .await
        .unwrap();
    assert_eq!(w.advance().await, 30);
    let run = w.run(&alice, run.id).await;
    assert_eq!(run.state, "failed", "{run:?}");
    assert_eq!(run.verdict.unwrap().reason.as_deref(), Some("not_smaller"));
}

#[tokio::test]
async fn a_verdict_a_model_change_left_stale_is_rechecked_once() {
    let (w, id, alice) = decisive(0).await;
    w.advance().await;
    let passed = w.run(&alice, id).await;
    assert_eq!(passed.state, "passed");
    let threads = &w.h.app.threads;
    let control = &w.h.app.control;
    let recheck = |dry_run: bool| {
        let alice = alice.clone();
        async move {
            threads
                .recheck_evals(control, &alice, "acme", "core", dry_run)
                .await
                .unwrap()
        }
    };
    assert!(
        recheck(true).await.stale.is_empty(),
        "the binding still holds"
    );
    // The judge's binding moves on: the verdict was reached on another.
    w.h.db
        .connect()
        .await
        .execute(
            "UPDATE eval_runs SET binding = 'sha256:' || repeat('0', 64) WHERE id = $1",
            &[&id],
        )
        .await
        .unwrap();
    let dry = recheck(true).await;
    assert_eq!(dry.stale.len(), 1, "{dry:?}");
    assert_eq!(
        (
            dry.stale[0].run,
            dry.stale[0].mode,
            dry.stale[0].model.as_str()
        ),
        (id, Mode::Improve, "judge")
    );
    assert!(dry.queued.is_empty(), "a dry run queues nothing");
    let done = recheck(false).await;
    assert_eq!(done.queued.len(), 1);
    let again = &done.queued[0];
    assert_eq!(
        (
            again.state.as_str(),
            again.mode,
            again.candidate.as_str(),
            again.repeats
        ),
        (
            "queued",
            Mode::Improve,
            passed.candidate.as_str(),
            passed.repeats
        )
    );
    assert!(
        recheck(true).await.stale.is_empty(),
        "a recheck already started on the new binding"
    );
    // Through the API: nothing stale is left, so nothing is queued.
    let (status, body) = w
        .call(
            &w.alice,
            "POST",
            "/api/v1/teams/acme/evals/core/recheck",
            Some(json!({"dry_run": false})),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["queued"], json!([]));
}
