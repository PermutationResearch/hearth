//! Loops, phase 1 (docs/plans/loops.md): one prompt, a fresh thread each
//! time, until a command on the machine passes. Real thread runner,
//! PostgreSQL and SSH tools; scripted model. The runner moves loops when a
//! test calls it, so each step is deterministic.
mod common;

use std::time::Duration;

use axum::http::StatusCode;
use common::agent::{World, world};
use hearth_testmodel::{Reply, Usage};
use serde_json::{Value, json};

const LEASE: Duration = Duration::from_secs(30);
const LOOPS: &str = "/api/v1/teams/acme/machines/dev/loops";

async fn start(w: &World, body: Value) -> Value {
    start_as(w, &w.alice, body).await
}

async fn start_as(w: &World, token: &str, mut body: Value) -> Value {
    body["workdir"] = json!(w.sshd.work().display().to_string());
    let (status, l) = w.call(token, "POST", LOOPS, Some(body)).await;
    assert_eq!(status, StatusCode::CREATED, "{l}");
    l
}

async fn get(w: &World, id: &str) -> Value {
    let (status, l) = w
        .call(&w.alice, "GET", &format!("{LOOPS}/{id}"), None)
        .await;
    assert_eq!(status, StatusCode::OK, "{l}");
    l
}

/// Let every run finish, then move the loops on once.
async fn step(w: &World) {
    w.h.app.threads.idle_for_tests().await;
    w.h.app
        .threads
        .advance_loops(&w.h.app.control)
        .await
        .unwrap();
    w.h.app.threads.idle_for_tests().await;
}

/// Step until the loop ends, at most `rounds` times.
async fn run_out(w: &World, id: &str, rounds: usize) -> Value {
    for _ in 0..rounds {
        step(w).await;
        let l = get(w, id).await;
        if !l["ended_at_unix"].is_null() {
            return l;
        }
    }
    get(w, id).await
}

fn id(l: &Value) -> String {
    l["id"].as_str().unwrap().to_owned()
}

/// The messages of the model's `n`th request.
fn messages(w: &World, n: usize) -> Vec<Value> {
    w.chat.requests()[n].body["messages"]
        .as_array()
        .unwrap()
        .clone()
}

#[tokio::test]
async fn saying_done_ends_nothing_and_the_check_ends_the_loop() {
    let w = world(
        vec![
            Reply::text("I am done."),
            Reply::tool("b1", "bash", json!({"command": "touch done.txt"})),
            Reply::text("done.txt is there"),
        ],
        LEASE,
    )
    .await;
    let l = start(
        &w,
        json!({"prompt": "Make done.txt.", "exit": "test -f done.txt",
               "max_iterations": 5, "token_budget": 100000}),
    )
    .await;
    let l = run_out(&w, &id(&l), 5).await;
    assert_eq!(l["state"], "passed", "{l}");
    let its = l["iterations"].as_array().unwrap();
    assert_eq!(its.len(), 2, "{l}");
    assert_eq!(
        its[0]["exit_status"], 1,
        "the model said done; the check failed"
    );
    assert_eq!(its[1]["exit_status"], 0);
    assert_ne!(its[0]["thread"], its[1]["thread"]);
}

#[tokio::test]
async fn every_iteration_starts_fresh_with_the_prompt_and_the_last_check() {
    let w = world(
        vec![Reply::text("first try"), Reply::text("second try")],
        LEASE,
    )
    .await;
    let l = start(
        &w,
        json!({"prompt": "Fix the build.", "exit": "echo still broken; exit 3",
               "max_iterations": 2, "token_budget": 100000, "no_progress_after": 5}),
    )
    .await;
    run_out(&w, &id(&l), 4).await;
    let second = messages(&w, 1);
    assert_eq!(
        second.len(),
        2,
        "system and the first message only: {second:?}"
    );
    let system = second[0]["content"].as_str().unwrap();
    assert!(
        system.contains("Saying you are done does not end it."),
        "{system}"
    );
    let text = second[1]["content"].as_str().unwrap();
    // An empty memory view, then the header: nothing of the first iteration.
    assert!(
        text.starts_with("<chat>\n</chat>\n\nLoop iteration 2 of at most 2.\n"),
        "{text}"
    );
    assert!(text.contains("----\nstill broken\n----"), "{text}");
    assert!(text.contains("exited 3"), "{text}");
    assert!(text.contains("still broken"), "{text}");
    assert!(text.ends_with("Fix the build."), "{text}");
    assert!(
        !text.contains("first try"),
        "no memory of the first: {text}"
    );
    let thread = w
        .thread(
            get(&w, &id(&l)).await["iterations"][1]["thread"]
                .as_str()
                .unwrap(),
        )
        .await;
    assert!(thread["predecessor_thread_id"].is_null(), "{thread}");
}

#[tokio::test]
async fn the_cap_ends_a_loop_as_exhausted() {
    let w = world(vec![Reply::text("a"), Reply::text("b")], LEASE).await;
    let l = start(
        &w,
        json!({"prompt": "Try.", "exit": "false", "max_iterations": 2,
               "token_budget": 100000, "no_progress_after": 5}),
    )
    .await;
    let l = run_out(&w, &id(&l), 5).await;
    assert_eq!(l["state"], "exhausted", "{l}");
    assert_eq!(l["iterations"].as_array().unwrap().len(), 2);
    assert!(l["reason"].as_str().unwrap().contains("the cap"), "{l}");
    assert_eq!(w.chat.remaining(), 0);
}

#[tokio::test]
async fn the_token_budget_ends_a_loop_as_exhausted() {
    let spent = Usage {
        input_tokens: 3000,
        output_tokens: 10,
        cache_read_tokens: 0,
        cache_write_tokens: 0,
    };
    let w = world(vec![Reply::text("spent").with_usage(spent)], LEASE).await;
    let l = start(
        &w,
        json!({"prompt": "Try.", "exit": "false", "max_iterations": 10,
               "token_budget": 2000, "no_progress_after": 5}),
    )
    .await;
    let l = run_out(&w, &id(&l), 5).await;
    assert_eq!(l["state"], "exhausted", "{l}");
    assert_eq!(l["iterations"].as_array().unwrap().len(), 1, "{l}");
    assert!(l["tokens_used"].as_i64().unwrap() >= 2000, "{l}");
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn a_change_beyond_the_output_limit_changes_the_workdir_digest() {
    let w = world(vec![Reply::text("first"), Reply::text("second")], LEASE).await;
    let work = w.sshd.work();
    let suffix = "a".repeat(230);
    for number in 0..15_000 {
        std::fs::write(work.join(format!("{number:05}-{suffix}")), b"").unwrap();
    }
    let l = start(
        &w,
        json!({"prompt": "Try.", "exit": "false", "max_iterations": 2,
               "token_budget": 100000, "no_progress_after": 5}),
    )
    .await;
    let id = id(&l);
    step(&w).await;
    let first = get(&w, &id).await;
    assert_eq!(first["iterations"].as_array().unwrap().len(), 1, "{first}");
    std::fs::write(work.join(format!("14999-{suffix}")), b"changed").unwrap();
    step(&w).await;
    let finished = get(&w, &id).await;
    let iterations = finished["iterations"].as_array().unwrap();
    assert_eq!(iterations.len(), 2, "{finished}");
    assert_ne!(
        iterations[0]["digest"], iterations[1]["digest"],
        "{finished}"
    );
}

#[tokio::test]
async fn iterations_that_change_nothing_stall_the_loop() {
    let w = world(
        vec![
            Reply::tool("b1", "bash", json!({"command": "echo one > progress.txt"})),
            Reply::text("wrote it"),
            Reply::text("nothing to do"),
            Reply::text("still nothing"),
            Reply::text("never asked"),
        ],
        LEASE,
    )
    .await;
    let l = start(
        &w,
        json!({"prompt": "Try.", "exit": "false", "max_iterations": 10,
               "token_budget": 100000, "no_progress_after": 2}),
    )
    .await;
    let l = run_out(&w, &id(&l), 8).await;
    assert_eq!(l["state"], "stalled", "{l}");
    let its = l["iterations"].as_array().unwrap();
    assert_eq!(its.len(), 3, "{l}");
    assert_eq!(its[1]["digest"], its[2]["digest"]);
    assert_eq!(
        its[0]["digest"], its[1]["digest"],
        "the first wrote before its check"
    );
    assert_eq!(w.chat.remaining(), 1);
}

#[tokio::test]
async fn two_runners_never_start_an_iteration_twice() {
    let w = world(
        vec![Reply::text("a"), Reply::text("b"), Reply::text("c")],
        LEASE,
    )
    .await;
    let l = start(
        &w,
        json!({"prompt": "Try.", "exit": "echo checked >> checks.log; false",
               "max_iterations": 3, "token_budget": 100000, "no_progress_after": 5}),
    )
    .await;
    w.h.app.threads.idle_for_tests().await;
    let threads = &w.h.app.threads;
    let control = &w.h.app.control;
    let (a, b) = tokio::join!(
        threads.advance_loops(control),
        threads.advance_loops(control)
    );
    a.unwrap();
    b.unwrap();
    w.h.app.threads.idle_for_tests().await;
    let client = w.h.db.connect().await;
    let started: i64 = client
        .query_one(
            "SELECT count(*) FROM threads WHERE loop_id = $1::text::uuid",
            &[&id(&l)],
        )
        .await
        .unwrap()
        .get(0);
    assert_eq!(started, 2, "iteration 1, and iteration 2 once");
    let recorded: i64 = client
        .query_one(
            "SELECT count(*) FROM loop_iterations WHERE loop_id = $1::text::uuid",
            &[&id(&l)],
        )
        .await
        .unwrap()
        .get(0);
    assert_eq!(recorded, 1);
    let checks = std::fs::read_to_string(w.sshd.work().join("checks.log")).unwrap();
    assert_eq!(checks.lines().count(), 1, "the exit check ran once");
    // The database refuses a second thread for the same iteration.
    let twice = client
        .execute(
            "INSERT INTO threads
             SELECT (jsonb_populate_record(t, jsonb_build_object('id', gen_random_uuid()))).*
               FROM threads t WHERE t.loop_id = $1::text::uuid AND t.loop_iteration = 1",
            &[&id(&l)],
        )
        .await;
    assert!(twice.is_err(), "iteration 1 started twice");
}

#[tokio::test]
async fn a_check_that_cannot_run_pauses_the_loop_and_resuming_goes_on() {
    let w = world(vec![Reply::text("a"), Reply::text("b")], LEASE).await;
    w.grant("bob", "editor").await;
    let l = start_as(
        &w,
        &w.bob,
        json!({"prompt": "Try.", "exit": "false", "max_iterations": 2,
               "token_budget": 100000, "no_progress_after": 5}),
    )
    .await;
    w.h.app.threads.idle_for_tests().await;
    // The loop's starter can no longer run anything on the machine.
    w.grant("bob", "viewer").await;
    step(&w).await;
    let paused = get(&w, &id(&l)).await;
    assert_eq!(paused["state"], "paused", "{paused}");
    assert!(
        paused["reason"]
            .as_str()
            .unwrap()
            .starts_with("the exit check could not run"),
        "{paused}"
    );
    assert_eq!(paused["iterations"], json!([]), "nothing recorded");

    w.grant("bob", "editor").await;
    let (status, body) = w
        .call(
            &w.alice,
            "POST",
            &format!("{LOOPS}/{}/resume", id(&l)),
            None,
        )
        .await;
    assert_eq!(status, StatusCode::FORBIDDEN, "only its starter: {body}");
    let (status, body) = w
        .call(&w.bob, "POST", &format!("{LOOPS}/{}/resume", id(&l)), None)
        .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let l = run_out(&w, &id(&l), 4).await;
    assert_eq!(l["state"], "exhausted", "{l}");
    assert_eq!(l["iterations"].as_array().unwrap().len(), 2);
}

#[tokio::test]
async fn a_person_pauses_and_stops_a_loop() {
    let w = world(
        vec![
            Reply::tool("d1", "deploy", json!({"env": "prod"})),
            Reply::text("a"),
        ],
        LEASE,
    )
    .await;
    let l = start(
        &w,
        json!({"prompt": "Try.", "exit": "false", "max_iterations": 5,
               "token_budget": 100000, "mode": "ask"}),
    )
    .await;
    w.h.app.threads.idle_for_tests().await;
    let l = get(&w, &id(&l)).await;
    assert_eq!(l["current"]["state"], "waiting_approval", "{l}");
    let alice: uuid::Uuid =
        w.h.db
            .connect()
            .await
            .query_one("SELECT id FROM users WHERE oidc_subject = 'alice'", &[])
            .await
            .unwrap()
            .get(0);
    assert_eq!(
        l["started_by_id"],
        json!(alice),
        "the starter, who alone resumes it"
    );
    let (status, _) = w
        .call(&w.bob, "POST", &format!("{LOOPS}/{}/stop", id(&l)), None)
        .await;
    assert_eq!(status, StatusCode::FORBIDDEN, "a viewer");
    let (status, body) = w
        .call(&w.alice, "POST", &format!("{LOOPS}/{}/pause", id(&l)), None)
        .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["state"], "paused");
    let (status, body) = w
        .call(&w.alice, "POST", &format!("{LOOPS}/{}/stop", id(&l)), None)
        .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["state"], "stopping");
    let l = run_out(&w, &id(&l), 3).await;
    assert_eq!(l["state"], "stopped", "{l}");
    let its = l["iterations"].as_array().unwrap();
    assert_eq!(its.len(), 1, "{l}");
    assert_ne!(its[0]["outcome"], "running");
    let audit: Vec<String> =
        w.h.db
            .connect()
            .await
            .query(
                "SELECT action FROM audit_events WHERE action LIKE 'loop.%' ORDER BY id",
                &[],
            )
            .await
            .unwrap()
            .iter()
            .map(|r| r.get(0))
            .collect();
    assert_eq!(
        audit,
        ["loop.start", "loop.pause", "loop.stop", "loop.end"],
        "every move"
    );
}

#[tokio::test]
async fn a_loop_keeps_its_prompt_and_checks() {
    let w = world(vec![Reply::text("a")], LEASE).await;
    let l = start(
        &w,
        json!({"prompt": "Try.", "exit": "false", "max_iterations": 1,
               "token_budget": 100000}),
    )
    .await;
    let client = w.h.db.connect().await;
    for sql in [
        "UPDATE loops SET prompt = 'Other.' WHERE id = $1::text::uuid",
        "UPDATE loops SET exit = 'true' WHERE id = $1::text::uuid",
        "UPDATE loops SET max_iterations = 50 WHERE id = $1::text::uuid",
        "DELETE FROM loops WHERE id = $1::text::uuid",
        "UPDATE threads SET loop_iteration = 7 WHERE loop_id = $1::text::uuid",
    ] {
        assert!(client.execute(sql, &[&id(&l)]).await.is_err(), "{sql}");
    }
    let l = run_out(&w, &id(&l), 3).await;
    assert_eq!(l["state"], "exhausted");
    assert!(
        client
            .execute(
                "UPDATE loops SET state = 'running', ended_at = NULL WHERE id = $1::text::uuid",
                &[&id(&l)],
            )
            .await
            .is_err(),
        "an ended loop stays ended"
    );
}

#[tokio::test]
async fn a_runner_that_stopped_after_recording_starts_the_next_iteration_once() {
    let w = world(vec![Reply::text("a"), Reply::text("b")], LEASE).await;
    let l = start(
        &w,
        json!({"prompt": "Try.", "exit": "echo checked >> checks.log; false",
               "max_iterations": 3, "token_budget": 100000, "no_progress_after": 5}),
    )
    .await;
    w.h.app.threads.idle_for_tests().await;
    // A runner recorded iteration 1, then stopped before starting the next.
    let client = w.h.db.connect().await;
    client
        .execute(
            "INSERT INTO loop_iterations
                    (loop_id, number, thread_id, outcome, exit_status, output, tokens, digest, started_at)
             SELECT loop_id, loop_iteration, id, state, 1, 'checked', tokens_used, repeat('0', 64), created_at
               FROM threads WHERE loop_id = $1::text::uuid",
            &[&id(&l)],
        )
        .await
        .unwrap();
    let threads = &w.h.app.threads;
    let control = &w.h.app.control;
    let (a, b) = tokio::join!(
        threads.advance_loops(control),
        threads.advance_loops(control)
    );
    a.unwrap();
    b.unwrap();
    w.h.app.threads.idle_for_tests().await;
    let l = get(&w, &id(&l)).await;
    assert_eq!(l["current"]["number"], 2, "{l}");
    let started: i64 = client
        .query_one(
            "SELECT count(*) FROM threads WHERE loop_id = $1::text::uuid",
            &[&id(&l)],
        )
        .await
        .unwrap()
        .get(0);
    assert_eq!(started, 2, "iteration 2, once");
    assert!(
        !w.sshd.work().join("checks.log").exists(),
        "iteration 1 was not checked again"
    );
}

/// Set this month's budget for alice on the team.
async fn alice_budget(w: &World, limit_micros: i64) {
    w.h.db
        .connect()
        .await
        .execute(
            "INSERT INTO gateway_budgets (team_id, person_id, limit_micros)
             VALUES ((SELECT id FROM teams WHERE slug = 'acme'),
                     (SELECT id FROM users WHERE email = 'alice@example.test'), $1)
             ON CONFLICT (team_id, month, subject) DO UPDATE SET limit_micros = EXCLUDED.limit_micros",
            &[&limit_micros],
        )
        .await
        .unwrap();
}

#[tokio::test]
async fn a_spent_budget_pauses_a_loop_until_its_starter_resumes_it() {
    let w = world(vec![Reply::text("made it")], LEASE).await;
    alice_budget(&w, 0).await;
    let l = start(
        &w,
        json!({"prompt": "Make done.txt.", "exit": "true", "max_iterations": 3,
               "token_budget": 100000}),
    )
    .await;
    let paused = get(&w, &id(&l)).await;
    assert_eq!(paused["state"], "paused", "{paused}");
    let reason = paused["reason"].as_str().unwrap();
    assert!(
        reason.starts_with("iteration 1 did not start: the person's budget for "),
        "{reason}"
    );
    assert_eq!(paused["iterations"], json!([]));
    step(&w).await;
    assert_eq!(
        get(&w, &id(&l)).await["state"],
        "paused",
        "it waits for a person"
    );
    assert!(w.chat.requests().is_empty(), "no iteration called a model");

    alice_budget(&w, 1_000_000_000).await;
    let (status, body) = w
        .call(
            &w.alice,
            "POST",
            &format!("{LOOPS}/{}/resume", id(&l)),
            None,
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let l = run_out(&w, &id(&l), 3).await;
    assert_eq!(l["state"], "passed", "{l}");
    assert_eq!(w.chat.requests().len(), 1);
}
