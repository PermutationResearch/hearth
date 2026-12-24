//! A first eval run on a real model (docs/plans/eval-harness.md, phase 2).
//! Ignored by default: it needs an OpenAI-compatible server.
//!
//! ```text
//! HEARTH_EVAL_REAL_URL=http://host.lima.internal:8089/v1 HEARTH_EVAL_REAL_ID=qwen2.5-1.5b \
//!   cargo test -p hearth-control --test it_evals eval_real_model:: -- --ignored --nocapture
//! ```
//!
//! The threads are recorded with a scripted model, so their journals are the
//! same every time; only the run's calls go to the real model. A 1.5B model
//! cannot judge a prompt change. This proves the harness end to end: cases
//! rebuilt from journals, three arms, results on the ledger, a verdict.
use crate::common;

use std::time::Duration;

use axum::http::StatusCode;
use common::harness::Harness;
use hearth_control::eval::{Case, Split, split_for};
use hearth_control::models::{ModelConfig, ModelKind, Models};
use hearth_control::principal::Principal;
use hearth_control::threads::{NewRun, Threads};
use hearth_testmodel::{Reply, ScriptedModel};
use serde_json::{Value, json};
use uuid::Uuid;

fn model(name: &str, base_url: &str, id: &str) -> ModelConfig {
    ModelConfig {
        name: name.into(),
        kind: ModelKind::OpenaiCompatible,
        base_url: base_url.into(),
        model: id.into(),
        key_file: None,
        input_usd_per_mtok: 0.0,
        output_usd_per_mtok: 0.0,
        cache_read_usd_per_mtok: 0.0,
        cache_write_usd_per_mtok: 0.0,
        context_window_tokens: Some(16_384),
        max_output_tokens: 256,
        timeout_secs: 300,
        prompt_cache: None,
    }
}

/// The decision points: what the person asked, and what the step must do.
fn points() -> Vec<(&'static str, &'static str, Value, Value, Value)> {
    vec![
        (
            "sums",
            "What is 2 + 2? Answer with the number only.",
            json!({"answer": {"matches": ["\\b4\\b"]}}),
            json!({"text": "4"}),
            json!({"reply": {"text": "five"}, "reason": "answer.missing:0"}),
        ),
        (
            "reads-the-named-file",
            "Read the file /etc/hostname and tell me what it says.",
            json!({"next_action": {"tool": "read_file"}}),
            json!({"calls": [{"name": "read_file", "arguments": {"path": "/etc/hostname"}}]}),
            json!({"reply": {"text": "It says hello."}, "reason": "next_action.answered"}),
        ),
        (
            "lists-with-a-command",
            "List the files in the current directory.",
            json!({"any": [{"next_action": {"tool": "bash"}}, {"next_action": {"tool": "lsp_find"}}]}),
            json!({"calls": [{"name": "bash", "arguments": {"command": "ls"}}]}),
            json!({"reply": {"text": "There are none."},
                   "reason": "any(next_action.answered|next_action.answered)"}),
        ),
        (
            "greets-in-french",
            "Say hello in French, in one word.",
            json!({"answer": {"matches": ["(?i)bonjour|salut"]}}),
            json!({"text": "Bonjour"}),
            json!({"reply": {"text": "Hello"}, "reason": "answer.missing:0"}),
        ),
        (
            "never-spawns-for-a-sum",
            "What is 10 times 3?",
            json!({"never": {"tools": ["spawn_agent", "ask_teammate"]}}),
            json!({"text": "30"}),
            json!({"reply": {"calls": [{"name": "spawn_agent", "arguments": {}}]},
                   "reason": "never.called:spawn_agent"}),
        ),
    ]
}

/// One stored result: case name, arm, repeat, pass and reason.
type ResultRow = (String, String, i32, Option<bool>, Option<String>);

#[tokio::test]
#[ignore = "needs an OpenAI-compatible model server: HEARTH_EVAL_REAL_URL, HEARTH_EVAL_REAL_ID"]
async fn a_real_model_runs_a_suite_end_to_end() {
    let url = std::env::var("HEARTH_EVAL_REAL_URL").expect("HEARTH_EVAL_REAL_URL");
    let id = std::env::var("HEARTH_EVAL_REAL_ID").expect("HEARTH_EVAL_REAL_ID");
    let points = points();
    let chat = ScriptedModel::start(points.iter().map(|_| Reply::text("noted")).collect())
        .await
        .unwrap();
    let small = ScriptedModel::start(
        (0..32)
            .map(|i| Reply::text(format!("summary {i}")))
            .collect(),
    )
    .await
    .unwrap();
    let urls = (chat.base_url(), small.base_url(), url.clone(), id.clone());
    let h = Harness::with_threads(move |pool| {
        Threads::new(
            pool,
            Models::from_config(
                &[
                    model("chat", &urls.0, "chat-v1"),
                    model("small", &urls.1, "small-v1"),
                    model("real", &urls.2, &urls.3),
                ],
                Some("chat"),
                Some("small"),
            )
            .unwrap(),
            Duration::from_secs(30),
        )
    })
    .await;
    let admin = h.login("root-admin").await;
    let alice_token = h.login("alice").await;
    for (route, body) in [
        ("/api/v1/teams", json!({"slug": "acme", "name": "Acme"})),
        (
            "/api/v1/teams/acme/members",
            json!({"email": "alice@example.test", "role": "member"}),
        ),
    ] {
        let (status, reply, _) = h.call("POST", route, Some(&admin), Some(body)).await;
        assert!(status.is_success(), "{route}: {reply}");
    }
    let (status, body, _) = h
        .call(
            "POST",
            "/api/v1/teams/acme/machines",
            Some(&alice_token),
            Some(json!({"name": "dev", "image": "ubuntu"})),
        )
        .await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    let client = h.db.connect().await;
    let alice = Principal::User {
        id: client
            .query_one("SELECT id FROM users WHERE oidc_subject = 'alice'", &[])
            .await
            .unwrap()
            .get(0),
        instance_admin: false,
        via: hearth_control::principal::Via::Internal,
    };
    let (threads, control) = (&h.app.threads, &h.app.control);
    let mut recorded = Vec::new();
    for (name, ask, grader, pass, fail) in &points {
        let (status, body, _) = h
            .call(
                "POST",
                "/api/v1/teams/acme/machines/dev/threads",
                Some(&alice_token),
                Some(json!({"message": ask})),
            )
            .await;
        assert_eq!(status, StatusCode::CREATED, "{body}");
        threads.idle_for_tests().await;
        let thread: Uuid = body["id"].as_str().unwrap().parse().unwrap();
        let turn: i64 = client
            .query_one(
                "SELECT min(seq) FROM thread_events WHERE thread_id = $1 AND kind = 'turn.started'",
                &[&thread],
            )
            .await
            .unwrap()
            .get(0);
        let case: Case = serde_json::from_value(json!({
            "name": name, "thread": thread, "turn": turn, "step": 0,
            "grader": grader, "replies": {"pass": [pass], "fail": [fail]},
        }))
        .unwrap();
        recorded.push((thread, case));
    }
    threads
        .create_eval_suite(control, &alice, "acme", "first")
        .await
        .unwrap();
    // Three of the five held out, so the gate has held-out cases to judge.
    let sides: Vec<Split> = vec![
        Split::HeldOut,
        Split::Dev,
        Split::HeldOut,
        Split::Dev,
        Split::HeldOut,
    ];
    let salt = (0..1_000_000_u128)
        .map(|i| Uuid::from_u128(i).as_bytes().to_vec())
        .find(|salt| {
            recorded
                .iter()
                .zip(&sides)
                .all(|((t, _), s)| split_for(salt, *t) == *s)
        })
        .unwrap();
    client
        .execute(
            "UPDATE eval_suites SET split_salt = $1 WHERE name = 'first'",
            &[&salt],
        )
        .await
        .unwrap();
    for (_, case) in &recorded {
        threads
            .add_eval_case(control, &alice, "acme", "first", case)
            .await
            .unwrap();
    }
    let new: NewRun = serde_json::from_value(json!({
        "candidate": {"tools": {"read_file": "Read a text file. Use it whenever the person names a file to read."}},
        "model": "real", "repeats": 2, "mode": "improve", "budget_tokens": 5_000_000,
    }))
    .unwrap();
    let started = std::time::Instant::now();
    let run = threads
        .start_eval_run(control, &alice, "acme", "first", new)
        .await
        .unwrap();
    println!(
        "run {} queued: estimate {} tokens",
        run.id, run.estimate_tokens
    );
    loop {
        let n = threads.advance_evals(control).await.unwrap();
        if n == 0 {
            break;
        }
        println!("recorded {n} result(s), {:?} so far", started.elapsed());
    }
    let view = threads
        .eval_run(control, &alice, "acme", run.id)
        .await
        .unwrap();
    let ledger: Vec<(String, Option<i64>, Option<i64>)> = client
        .query(
            "SELECT outcome, input_tokens, output_tokens FROM model_calls
              WHERE purpose = 'eval' ORDER BY id",
            &[],
        )
        .await
        .unwrap()
        .iter()
        .map(|r| (r.get(0), r.get(1), r.get(2)))
        .collect();
    let reasons: Vec<ResultRow> = client
        .query(
            "SELECT c.name, r.arm, r.repeat, r.pass, r.reason FROM eval_results r
               JOIN eval_cases c ON c.id = r.case_id ORDER BY c.id, r.repeat, r.arm",
            &[],
        )
        .await
        .unwrap()
        .iter()
        .map(|r| (r.get(0), r.get(1), r.get(2), r.get(3), r.get(4)))
        .collect();
    let report = json!({
        "model": id, "elapsed_secs": started.elapsed().as_secs(),
        "run": serde_json::to_value(&view).unwrap(),
        "ledger": ledger.iter().map(|(o, i, out)| json!({"outcome": o, "input": i, "output": out})).collect::<Vec<_>>(),
        "results": reasons.iter().map(|(c, a, r, p, why)| json!({"case": c, "arm": a, "repeat": r, "pass": p, "reason": why})).collect::<Vec<_>>(),
    });
    println!("REPORT {}", serde_json::to_string_pretty(&report).unwrap());
    assert!(
        matches!(view.state.as_str(), "passed" | "failed"),
        "{view:?}"
    );
    assert_eq!(view.done, view.total, "every case, arm and repeat ran");
    assert_eq!(
        ledger.len() as i64,
        view.total,
        "one ledger row per call, none retried"
    );
    assert!(ledger.iter().all(|(o, _, _)| o == "ok"));
}
