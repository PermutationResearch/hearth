//! Goal runs, phase 2 (docs/plans/boards-and-goal-waves.md): no wave starts
//! but from a goal a person accepted; accepting reserves the wave's tokens
//! once, under the board's lock; a goal failing its mechanical checks is
//! never accepted; a run's threads alone get the board tools; and a review
//! proposes the next goal and starts nothing.
//!
//! Real thread runner, PostgreSQL and SSH tools; scripted model. The runner
//! moves runs when a test calls it. The last test runs the exit check over
//! SSH, as loops' tests do, so it needs a Linux host (`setpriv`).
use crate::common;

use std::time::Duration;

use axum::http::StatusCode;
use common::agent::{World, world};
use futures_util::future::join;
use hearth_control::integrity;
use hearth_control::redaction::rules::{RuleSet, install};
use hearth_testmodel::Reply;
use serde_json::{Value, json};

const LEASE: Duration = Duration::from_secs(30);
const RUNS: &str = "/api/v1/teams/acme/machines/dev/goal-runs";

async fn start(w: &World, extra: Value) -> Value {
    let mut body = json!({
        "name": "notes", "token_budget": 100000, "goal": "Write NOTES.md listing the tools.",
        "tokens": 20000, "exit": "test -f NOTES.md", "max_waves": 3, "review_tokens": 10000,
        "workdir": w.sshd.work().display().to_string(),
    });
    for (k, v) in extra.as_object().unwrap() {
        body[k] = v.clone();
    }
    let (status, run) = w.call(&w.alice, "POST", RUNS, Some(body)).await;
    assert_eq!(status, StatusCode::CREATED, "{run}");
    run
}

fn id(run: &Value) -> String {
    run["id"].as_str().unwrap().to_owned()
}

async fn get(w: &World, run: &str) -> Value {
    let (status, r) = w
        .call(&w.alice, "GET", &format!("{RUNS}/{run}"), None)
        .await;
    assert_eq!(status, StatusCode::OK, "{r}");
    r
}

async fn decide(w: &World, token: &str, run: &str, seq: i64, verb: &str) -> (StatusCode, Value) {
    w.call(
        token,
        "POST",
        &format!("{RUNS}/{run}/goals/{seq}/{verb}"),
        None,
    )
    .await
}

async fn advance(w: &World) -> usize {
    w.h.app.threads.idle_for_tests().await;
    let n =
        w.h.app
            .threads
            .advance_goal_runs(&w.h.app.control)
            .await
            .unwrap();
    w.h.app.threads.idle_for_tests().await;
    n
}

fn posts(run: &Value) -> Vec<Value> {
    run["board"]["posts"].as_array().unwrap().clone()
}

#[tokio::test]
async fn no_wave_starts_until_a_person_accepts_its_goal() {
    let w = world(vec![Reply::text("wrote it")], LEASE).await;
    let run = start(&w, json!({})).await;
    let rid = id(&run);
    assert_eq!(
        (run["state"].as_str(), run["stage"].as_str()),
        (Some("waiting"), Some("decide"))
    );
    let goal = &posts(&run)[0];
    assert_eq!(
        (goal["seq"].as_i64(), goal["kind"].as_str()),
        (Some(1), Some("goal"))
    );
    assert_eq!(goal["checks"]["passed"], true, "{goal}");
    // The runner starts nothing from a goal no one decided on.
    advance(&w).await;
    assert_eq!(
        get(&w, &rid).await["threads"],
        json!([]),
        "the runner started a wave no person accepted"
    );
    assert!(w.chat.requests().is_empty(), "no model was called");

    let (status, run) = decide(&w, &w.alice, &rid, 1, "accept").await;
    assert_eq!(status, StatusCode::OK, "{run}");
    w.h.app.threads.idle_for_tests().await;
    let run = get(&w, &rid).await;
    let threads = run["threads"].as_array().unwrap();
    assert_eq!(threads.len(), 1, "{run}");
    assert_eq!(
        (
            threads[0]["wave"].as_i64(),
            threads[0]["role"].as_str(),
            threads[0]["goal"].as_i64()
        ),
        (Some(1), Some("wave"), Some(1))
    );
    // The decision is a person's post, with the tokens it reserved.
    let decision = &posts(&run)[1];
    assert_eq!(decision["kind"], "decision");
    assert_eq!(decision["author"]["kind"], "user");
    assert_eq!(
        decision["checks"],
        json!({"accepted": 1, "wave": 1, "tokens": 20000})
    );
    assert_eq!(run["board"]["tokens_reserved"], 20000);
    // The wave started with the goal as its first message.
    let first = &w.chat.requests()[0].body["messages"];
    let last = first.as_array().unwrap().last().unwrap();
    assert!(
        last["content"]
            .to_string()
            .contains("Write NOTES.md listing the tools."),
        "{last}"
    );
    let report = integrity::verify(&w.h.db.connect().await, None)
        .await
        .unwrap();
    assert!(report.ok(), "{:?}", report.problems);
}

#[tokio::test]
async fn the_database_refuses_a_wave_no_person_accepted() {
    let w = world(vec![], LEASE).await;
    let run = start(&w, json!({})).await;
    let rid: uuid::Uuid = id(&run).parse().unwrap();
    let thread = w.start("an ordinary thread", json!({})).await;
    w.settled(&thread).await;
    let thread: uuid::Uuid = thread.parse().unwrap();
    let client = w.h.db.connect().await;
    let err = client
        .execute(
            "INSERT INTO goal_threads (thread_id, goal_run_id, wave, role, goal_seq)
             VALUES ($1, $2, 1, 'wave', 1)",
            &[&thread, &rid],
        )
        .await
        .unwrap_err();
    let refused = err.as_db_error().map(|e| e.message().to_owned());
    assert!(
        refused
            .as_deref()
            .is_some_and(|m| m.contains("a person accepted")),
        "{refused:?}"
    );
}

#[tokio::test]
async fn accepting_reserves_once_under_the_boards_lock() {
    let w = world(vec![Reply::text("one"), Reply::text("two")], LEASE).await;
    let run = start(&w, json!({})).await;
    let rid = id(&run);
    // A second goal, from a person, waits beside the first.
    let (status, body) = w
        .call(
            &w.alice,
            "POST",
            &format!("{RUNS}/{rid}/goals"),
            Some(json!({"goal": "Write README.md instead.", "tokens": 30000})),
        )
        .await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    // Both accepted at once: one wave, one reservation, one decision. The
    // test holds the board's row lock until both have read the run, so
    // they overlap for certain.
    let board = run["board"]["id"].as_str().unwrap().to_owned();
    let blocker = w.h.db.connect().await;
    blocker
        .batch_execute(&format!(
            "BEGIN; SELECT 1 FROM boards WHERE id = '{board}' FOR UPDATE"
        ))
        .await
        .unwrap();
    let release = async {
        tokio::time::sleep(Duration::from_millis(500)).await;
        blocker.batch_execute("COMMIT").await.unwrap();
    };
    let (((a, _), (b, _)), ()) = join(
        join(
            decide(&w, &w.alice, &rid, 1, "accept"),
            decide(&w, &w.alice, &rid, 2, "accept"),
        ),
        release,
    )
    .await;
    let accepted = [a, b].iter().filter(|s| **s == StatusCode::OK).count();
    assert_eq!(accepted, 1, "one acceptance wins: {a} {b}");
    assert!([a, b].contains(&StatusCode::CONFLICT), "{a} {b}");
    w.h.app.threads.idle_for_tests().await;
    let run = get(&w, &rid).await;
    let decisions: Vec<Value> = posts(&run)
        .into_iter()
        .filter(|p| p["kind"] == "decision")
        .collect();
    assert_eq!(decisions.len(), 1, "{run}");
    let tokens = decisions[0]["checks"]["tokens"].as_i64().unwrap();
    assert_eq!(run["board"]["tokens_reserved"], tokens);
    assert_eq!(run["threads"].as_array().unwrap().len(), 1);
}

#[tokio::test]
async fn a_goal_that_fails_its_checks_is_never_accepted() {
    let w = world(vec![], LEASE).await;
    // More tokens than the board holds, and a control character.
    let run = start(&w, json!({"tokens": 500000, "goal": "Do it\u{7}"})).await;
    let rid = id(&run);
    let checks = &posts(&run)[0]["checks"];
    assert_eq!(checks["passed"], false, "{checks}");
    assert!(
        checks["budget"].as_str().unwrap().contains("left"),
        "{checks}"
    );
    assert!(checks["lint"].as_str().is_some(), "{checks}");
    let (status, body) = decide(&w, &w.alice, &rid, 1, "accept").await;
    assert_eq!(status, StatusCode::CONFLICT, "{body}");
    assert!(
        body.to_string().contains("did not pass its checks"),
        "{body}"
    );

    // A secret a published redaction profile finds fails the data check.
    // Tests migrate the schema only: install the rule set `migrate` would.
    let mut client = w.h.db.connect().await;
    install(&mut client, &RuleSet::embedded().unwrap())
        .await
        .unwrap();
    drop(client);
    let (status, profile) = w
        .call(
            &w.admin,
            "POST",
            "/api/v1/redaction/profiles",
            Some(json!({"name": "keys", "rules": ["aws-access-token"]})),
        )
        .await;
    assert_eq!(status, StatusCode::CREATED, "{profile}");
    let publish = format!(
        "/api/v1/redaction/profiles/{}/publish",
        profile["id"].as_str().unwrap()
    );
    let (status, body) = w.call(&w.admin, "POST", &publish, None).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let key = ["AKIA", "Q7XKZ2LMN4PRS3TV"].concat();
    let (status, run) = w
        .call(
            &w.alice,
            "POST",
            &format!("{RUNS}/{rid}/goals"),
            Some(json!({"goal": format!("Use the key {key} to deploy."), "tokens": 1000})),
        )
        .await;
    assert_eq!(status, StatusCode::CREATED, "{run}");
    let checks = &posts(&run)[1]["checks"];
    assert_eq!(checks["passed"], false, "{checks}");
    assert!(
        checks["data"]
            .as_str()
            .unwrap()
            .contains("aws-access-token"),
        "{checks}"
    );
    let (status, _) = decide(&w, &w.alice, &rid, 2, "accept").await;
    assert_eq!(status, StatusCode::CONFLICT);
    assert!(
        get(&w, &rid).await["threads"]
            .as_array()
            .unwrap()
            .is_empty()
    );
}

#[tokio::test]
async fn a_refused_goal_never_runs_and_only_editors_decide() {
    let w = world(vec![], LEASE).await;
    let run = start(&w, json!({})).await;
    let rid = id(&run);
    // Bob holds a viewer grant: he reads the run, and may not decide.
    let (status, _) = w.call(&w.bob, "GET", &format!("{RUNS}/{rid}"), None).await;
    assert_eq!(status, StatusCode::OK);
    let (status, _) = decide(&w, &w.bob, &rid, 1, "accept").await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    let (status, run) = decide(&w, &w.alice, &rid, 1, "refuse").await;
    assert_eq!(status, StatusCode::OK, "{run}");
    assert_eq!(posts(&run)[1]["checks"], json!({"refused": 1}));
    let (status, body) = decide(&w, &w.alice, &rid, 1, "accept").await;
    assert_eq!(status, StatusCode::CONFLICT, "{body}");
    assert_eq!(advance(&w).await, 0);
    assert!(
        get(&w, &rid).await["threads"]
            .as_array()
            .unwrap()
            .is_empty()
    );
    // Stopping a run that waits ends it at once.
    let (status, run) = w
        .call(&w.alice, "POST", &format!("{RUNS}/{rid}/stop"), None)
        .await;
    assert_eq!(status, StatusCode::OK, "{run}");
    assert_eq!(run["state"], "stopped");
    assert!(run["ended_at_unix"].is_i64());
    let actions: Vec<String> =
        w.h.db
            .connect()
            .await
            .query(
                "SELECT action FROM audit_events WHERE action LIKE 'goal%' ORDER BY id",
                &[],
            )
            .await
            .unwrap()
            .iter()
            .map(|r| r.get(0))
            .collect();
    assert_eq!(
        actions,
        [
            "goal_run.start",
            "goal.refuse",
            "goal_run.end",
            "goal_run.stop"
        ]
    );
}

#[tokio::test]
async fn a_runs_threads_alone_get_the_board_tools() {
    let w = world(
        vec![
            Reply::tool("p1", "board_post", json!({"text": "Started on NOTES.md."})),
            Reply::tool("r1", "board_read", json!({})),
            Reply::text("done for now"),
            Reply::text("an ordinary answer"),
        ],
        LEASE,
    )
    .await;
    let run = start(&w, json!({})).await;
    let rid = id(&run);
    decide(&w, &w.alice, &rid, 1, "accept").await;
    w.h.app.threads.idle_for_tests().await;
    let names = |n: usize| -> Vec<String> {
        w.chat.requests()[n].body["tools"]
            .as_array()
            .unwrap()
            .iter()
            .map(|t| t["function"]["name"].as_str().unwrap().to_owned())
            .collect()
    };
    let wave = names(0);
    assert!(wave.contains(&"board_post".to_owned()) && wave.contains(&"board_read".to_owned()));
    assert!(
        !wave.contains(&"propose_goal".to_owned()),
        "only a review proposes"
    );
    let run = get(&w, &rid).await;
    let note = &posts(&run)[2];
    assert_eq!(
        (note["kind"].as_str(), note["text"].as_str()),
        (Some("note"), Some("Started on NOTES.md."))
    );
    assert_eq!(note["author"]["kind"], "thread");
    // board_read showed the goal, the decision and the note.
    let read = w.chat.requests()[2].body["messages"].to_string();
    assert!(
        read.contains("#1 goal by alice") && read.contains("#3 note by a thread"),
        "{read}"
    );
    // An ordinary thread is offered none of them.
    let other = w.start("an ordinary question", json!({})).await;
    w.settled(&other).await;
    let last = names(w.chat.requests().len() - 1);
    for tool in ["board_read", "board_post", "propose_goal"] {
        assert!(!last.contains(&tool.to_owned()), "{tool}");
    }
}

/// Linux: the wave's exit check runs over SSH.
#[tokio::test]
async fn a_review_proposes_the_next_goal_and_the_run_waits_for_a_person() {
    let w = world(
        vec![
            Reply::text("did some of it"),
            Reply::tool(
                "g1",
                "propose_goal",
                json!({"goal": "Finish NOTES.md: add the board tools.", "tokens": 15000}),
            ),
            Reply::text("proposed"),
        ],
        LEASE,
    )
    .await;
    let run = start(&w, json!({"exit": "false"})).await;
    let rid = id(&run);
    decide(&w, &w.alice, &rid, 1, "accept").await;
    // The wave ends; its check fails; the report is posted and the review
    // starts with its tokens reserved.
    advance(&w).await;
    advance(&w).await;
    let run = get(&w, &rid).await;
    assert_eq!(
        (run["state"].as_str(), run["stage"].as_str()),
        (Some("waiting"), Some("decide")),
        "{run}"
    );
    let kinds: Vec<String> = posts(&run)
        .iter()
        .map(|p| p["kind"].as_str().unwrap().to_owned())
        .collect();
    assert_eq!(kinds, ["goal", "decision", "report", "goal"], "{run}");
    let proposal = &posts(&run)[3];
    assert_eq!(proposal["author"]["kind"], "thread");
    assert_eq!(proposal["checks"]["passed"], true);
    assert_eq!(
        run["board"]["tokens_reserved"], 30000,
        "the wave's and the review's"
    );
    let review = &run["threads"][1];
    assert_eq!(
        (review["role"].as_str(), review["wave"].as_i64()),
        (Some("review"), Some(1))
    );
    // Nothing more starts on the review's word.
    assert_eq!(advance(&w).await, 0);
    assert_eq!(get(&w, &rid).await["threads"].as_array().unwrap().len(), 2);
}
