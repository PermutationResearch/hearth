//! Commands a person runs from a thread (docs/plans/person-commands.md): the
//! thread's starter runs one on its machine, as themselves; the journal
//! records it as theirs (`user.command`, `command.started`,
//! `command.result`); the next turn's ask carries it as their action; a
//! restart never runs it twice, nor late. The "machine" is a local sshd that
//! trusts the harness CA.

use crate::common;

use std::sync::Arc;
use std::time::Duration;

use axum::http::StatusCode;
use common::agent::{World, model, service, world};
use common::sshd::{kill, processes};
use hearth_control::threads::{MachineAccess, Threads};
use hearth_testmodel::Reply;
use serde_json::{Value, json};
use uuid::Uuid;

async fn run(w: &World, token: &str, id: &str, command: &str) -> (StatusCode, Value) {
    w.call(
        token,
        "POST",
        &format!("/api/v1/threads/{id}/commands"),
        Some(json!({"command": command, "timeout_secs": 600})),
    )
    .await
}

async fn payloads(w: &World, id: &str, kind: &str) -> Vec<Value> {
    w.events(id)
        .await
        .into_iter()
        .filter(|(k, _)| k == kind)
        .map(|(_, p)| p)
        .collect()
}

/// A second control plane takes over the thread, as after a crash.
async fn take_over(w: &World, id: &str) -> Threads {
    let db = w.h.db.connect().await;
    db.execute(
        "UPDATE threads SET lease_owner='crashed-fixture', lease_expires_at=clock_timestamp()-interval '1 second' WHERE id=$1::text::uuid",
        &[&id],
    )
    .await
    .unwrap();
    let configs = vec![model("chat", &w.chat), model("small", &w.compressor)];
    let next = service(
        w.h.db.pool.clone(),
        &configs,
        Duration::from_secs(30),
        &w.key,
        &w.sshd,
        &w.deploys,
    );
    let access: Arc<dyn MachineAccess> = w.h.app.clone();
    next.attach(Arc::downgrade(&access));
    assert_eq!(next.recover().await.unwrap(), 1);
    next
}

#[tokio::test]
async fn a_command_runs_as_the_starter_and_the_next_turn_reads_it_as_theirs() {
    let w = world(
        vec![
            Reply::text("ready"),
            Reply::text("you made made.txt").expecting("$ id -un; echo made > made.txt"),
        ],
        Duration::from_secs(30),
    )
    .await;
    let id = w.start("hello", json!({})).await;
    w.settled(&id).await;

    let (status, body) = run(&w, &w.alice, &id, "id -un; echo made > made.txt").await;
    assert_eq!(status, StatusCode::ACCEPTED, "{body}");
    let thread = w.settled(&id).await;
    assert_eq!(thread["state"], "idle", "{thread}");
    let results = payloads(&w, &id, "command.result").await;
    assert_eq!(results.len(), 1, "{results:?}");
    assert_eq!(results[0]["state"], "ended", "{}", results[0]);
    let output = results[0]["output"].as_str().unwrap();
    assert!(output.starts_with("exit 0\n"), "{output}");
    assert!(
        output.contains(&w.sshd.user),
        "it runs as the thread's account: {output}"
    );
    assert!(w.sshd.work().join("made.txt").exists());
    assert!(
        results[0]["changes"]
            .as_array()
            .unwrap()
            .iter()
            .any(|c| c["path"] == "made.txt"),
        "what it wrote is recorded: {}",
        results[0]
    );
    let kinds = w.kinds(&id).await;
    assert!(
        !kinds.iter().any(|k| k.starts_with("tool.")),
        "the agent's call records never see it: {kinds:?}"
    );
    let user: Option<Uuid> = w
        .h
        .db
        .connect()
        .await
        .query_one(
            "SELECT actor_user FROM thread_events WHERE thread_id=$1::text::uuid AND kind='user.command'",
            &[&id],
        )
        .await
        .unwrap()
        .get(0);
    assert!(user.is_some(), "the person is its actor");
    assert_eq!(w.chat.requests().len(), 1, "a command asks no model");

    let (status, body) = w
        .call(
            &w.alice,
            "POST",
            &format!("/api/v1/threads/{id}/messages"),
            Some(json!({"text": "what did I run?"})),
        )
        .await;
    assert_eq!(status, StatusCode::ACCEPTED, "{body}");
    let thread = w.settled(&id).await;
    assert_eq!(thread["state"], "idle", "{thread}");
    let requests = w.chat.requests();
    assert_eq!(requests.len(), 2);
    let ask = requests[1].body["messages"][1]["content"].to_string();
    assert!(
        ask.contains("the person ran these commands on the machine themselves"),
        "the ask carries the command as the person's: {ask}"
    );
    assert!(ask.contains("[Their message]\\nwhat did I run?"), "{ask}");
    let check =
        w.h.app
            .threads
            .check_memory(id.parse().unwrap())
            .await
            .unwrap();
    assert!(
        check.ok(),
        "memory is still a function of the journal: {check:?}"
    );
}

#[tokio::test]
async fn only_the_threads_starter_runs_a_command() {
    let w = world(vec![Reply::text("ready")], Duration::from_secs(30)).await;
    let id = w.start("hello", json!({})).await;
    w.settled(&id).await;

    let (status, body) = run(&w, &w.bob, &id, "touch viewer.txt").await;
    assert!(
        matches!(status, StatusCode::FORBIDDEN | StatusCode::NOT_FOUND),
        "a viewer: {status} {body}"
    );
    w.grant("bob", "editor").await;
    let (status, body) = run(&w, &w.bob, &id, "touch editor.txt").await;
    assert_eq!(
        status,
        StatusCode::FORBIDDEN,
        "an editor who did not start it: {body}"
    );

    w.settled(&id).await;
    assert!(!w.sshd.work().join("viewer.txt").exists());
    assert!(!w.sshd.work().join("editor.txt").exists());
    assert!(
        !w.kinds(&id).await.iter().any(|k| k == "user.command"),
        "nothing was journaled"
    );
}

#[tokio::test]
async fn a_command_needs_no_approval_but_waits_for_an_idle_thread() {
    let w = world(
        vec![
            Reply::text("ready"),
            Reply::tool("d1", "deploy", json!({"env": "prod"})),
        ],
        Duration::from_secs(30),
    )
    .await;
    let asked = w.start("hello", json!({"mode": "ask"})).await;
    w.settled(&asked).await;
    let (status, body) = run(&w, &w.alice, &asked, "echo mine > mine.txt").await;
    assert_eq!(status, StatusCode::ACCEPTED, "{body}");
    w.settled(&asked).await;
    assert_eq!(
        payloads(&w, &asked, "command.result").await[0]["state"],
        "ended"
    );
    assert!(
        w.sshd.work().join("mine.txt").exists(),
        "the person decided; no approval"
    );

    let waiting = w.start("ship it", json!({})).await;
    let thread = w.settled(&waiting).await;
    assert_eq!(thread["state"], "waiting_approval", "{thread}");
    let (status, body) = run(&w, &w.alice, &waiting, "touch during.txt").await;
    assert_eq!(status, StatusCode::CONFLICT, "{body}");
    assert!(!w.sshd.work().join("during.txt").exists());
}

#[tokio::test]
async fn a_command_cut_short_by_a_restart_is_uncertain_and_never_runs_again() {
    let w = world(vec![Reply::text("ready")], Duration::from_secs(30)).await;
    let id = w.start("hello", json!({})).await;
    w.settled(&id).await;
    let (status, body) = run(&w, &w.alice, &id, "echo ran >> runs.log; sleep 3006").await;
    assert_eq!(status, StatusCode::ACCEPTED, "{body}");
    let log = w.sshd.work().join("runs.log");
    for _ in 0..500 {
        if log.exists() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert!(log.exists(), "the command started");
    w.h.app.threads.crash_for_tests().await;
    kill("^sleep 3006");

    let next = take_over(&w, &id).await;
    next.idle_for_tests().await;

    assert_eq!(
        std::fs::read_to_string(&log).unwrap(),
        "ran\n",
        "it ran once"
    );
    assert_eq!(w.thread(&id).await["state"], "idle");
    let results = payloads(&w, &id, "command.result").await;
    assert_eq!(results.len(), 1, "{results:?}");
    assert_eq!(results[0]["state"], "uncertain", "{}", results[0]);
    assert_eq!(w.kinds(&id).await.last().unwrap(), "command.result");
    assert_eq!(w.chat.requests().len(), 1, "recovery asks no model");
}

#[tokio::test]
async fn a_command_that_never_reached_the_machine_is_not_started_late() {
    let w = world(vec![Reply::text("ready")], Duration::from_secs(30)).await;
    let id = w.start("hello", json!({})).await;
    w.settled(&id).await;
    // As a control plane that journaled the request and stopped before
    // reaching the machine leaves it.
    let db = w.h.db.connect().await;
    db.execute(
        "WITH c AS (
            INSERT INTO machine_event_counters (machine_id, seq)
            SELECT machine_id, 1 FROM threads WHERE id = $1::text::uuid
            ON CONFLICT (machine_id) DO UPDATE SET seq = machine_event_counters.seq + 1
            RETURNING machine_id, seq)
         INSERT INTO thread_events (thread_id, seq, machine_id, machine_seq, actor_kind, actor_user, kind, payload)
         SELECT t.id, (SELECT coalesce(max(seq), 0) + 1 FROM thread_events WHERE thread_id = t.id),
                c.machine_id, c.seq, 'user', t.started_by, 'user.command', $2
           FROM c, threads t WHERE t.id = $1::text::uuid",
        &[&id, &json!({"command": "echo late >> late.log", "timeout_secs": 30})],
    )
    .await
    .unwrap();
    db.execute(
        "UPDATE threads SET state = 'running' WHERE id = $1::text::uuid",
        &[&id],
    )
    .await
    .unwrap();

    let next = take_over(&w, &id).await;
    next.idle_for_tests().await;

    assert!(
        !w.sshd.work().join("late.log").exists(),
        "never started late"
    );
    assert_eq!(w.thread(&id).await["state"], "idle");
    let results = payloads(&w, &id, "command.result").await;
    assert_eq!(results.len(), 1, "{results:?}");
    assert_eq!(results[0]["state"], "not_run", "{}", results[0]);
}

/// An agent's journal event names the person it runs under. A `user.command`
/// an agent wrote is still not that person's request, so it never runs as them.
#[tokio::test]
async fn a_command_an_agent_wrote_does_not_run_as_the_person() {
    let w = world(vec![Reply::text("ready")], Duration::from_secs(30)).await;
    let id = w.start("hello", json!({})).await;
    w.settled(&id).await;
    let db = w.h.db.connect().await;
    db.execute(
        "WITH c AS (
            INSERT INTO machine_event_counters (machine_id, seq)
            SELECT machine_id, 1 FROM threads WHERE id = $1::text::uuid
            ON CONFLICT (machine_id) DO UPDATE SET seq = machine_event_counters.seq + 1
            RETURNING machine_id, seq)
         INSERT INTO thread_events (thread_id, seq, machine_id, machine_seq, actor_kind, actor_user, kind, payload)
         SELECT t.id, (SELECT coalesce(max(seq), 0) + 1 FROM thread_events WHERE thread_id = t.id),
                c.machine_id, c.seq, 'agent', t.started_by, 'user.command', $2
           FROM c, threads t WHERE t.id = $1::text::uuid",
        &[&id, &json!({"command": "echo agent >> agent.log", "timeout_secs": 30, "by_thread": id})],
    )
    .await
    .unwrap();
    db.execute(
        "UPDATE threads SET state = 'running' WHERE id = $1::text::uuid",
        &[&id],
    )
    .await
    .unwrap();

    let next = take_over(&w, &id).await;
    next.idle_for_tests().await;

    assert!(!w.sshd.work().join("agent.log").exists(), "it ran");
    let results = payloads(&w, &id, "command.result").await;
    assert_eq!(results.len(), 1, "{results:?}");
    assert_eq!(results[0]["state"], "not_run", "{}", results[0]);
    assert!(
        results[0]["output"]
            .as_str()
            .unwrap()
            .contains("No person asked"),
        "an agent's command was read as the person's: {}",
        results[0]
    );
}

#[tokio::test]
async fn cancel_kills_a_running_command() {
    let w = world(vec![Reply::text("ready")], Duration::from_secs(30)).await;
    let id = w.start("hello", json!({})).await;
    w.settled(&id).await;
    let (status, body) = run(&w, &w.alice, &id, "sleep 3007 & sleep 3008").await;
    assert_eq!(status, StatusCode::ACCEPTED, "{body}");
    w.wait_for(&id, "command.started").await;
    for _ in 0..250 {
        if processes("^sleep 300[78]").len() == 2 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert_eq!(processes("^sleep 300[78]").len(), 2, "both are running");
    let (status, _) = w
        .call(
            &w.alice,
            "POST",
            &format!("/api/v1/threads/{id}/cancel"),
            None,
        )
        .await;
    assert_eq!(status, StatusCode::ACCEPTED);
    let thread = w.settled(&id).await;
    let left = processes("^sleep 300[78]");
    kill("^sleep 300[78]");
    assert_eq!(thread["state"], "idle", "{thread}");
    let results = payloads(&w, &id, "command.result").await;
    assert_eq!(results.len(), 1, "{results:?}");
    assert_eq!(results[0]["state"], "cancelled", "{}", results[0]);
    assert!(left.is_empty(), "{left:?}");
}
