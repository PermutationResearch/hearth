//! `bash` calls that outlive their control plane
//! (docs/plans/detached-tool-calls.md): with `[tools] detached_bash`, a call
//! that may change the machine keeps its status and output in a directory
//! on the machine, and a control plane that takes the run over collects
//! them instead of calling the call uncertain. The "machine" is a local sshd
//! logging in as the user running the tests, so the call directories are
//! under that user's home; each test removes its own.

use crate::common;

use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use common::FakeRpc;
use common::agent::{World, model, service, world, world_detached};
use hearth_control::service::Control;
use hearth_control::sshexec::call_key;
use hearth_control::threads::{MachineAccess, Threads};
use hearth_testmodel::Reply;
use serde_json::{Value, json};

/// Where the machine keeps call `call` of thread `id`.
fn call_dir(id: &str, call: &str) -> PathBuf {
    let home = std::env::var_os("HOME").expect("a home directory");
    PathBuf::from(home)
        .join(".local/state/hearth/calls")
        .join(call_key(id.parse().unwrap(), call))
}

/// Removes a call's directory when the test ends, however it ends.
struct Cleanup(PathBuf);

impl Drop for Cleanup {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

async fn until(what: &str, done: impl Fn() -> bool) {
    for _ in 0..500 {
        if done() {
            return;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    panic!("{what}");
}

/// Another control plane over the same database and machines, which takes
/// `id` over once its lease has run out (made to run out at once here). It
/// has no `[tools]`: collecting a call depends on what its start recorded.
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

async fn payloads(w: &World, id: &str, kind: &str) -> Vec<Value> {
    w.events(id)
        .await
        .into_iter()
        .filter(|(k, _)| k == kind)
        .map(|(_, p)| p)
        .collect()
}

/// A call that logs its start, waits for `gate` in the working directory,
/// then prints `finished`.
fn gated(call: &str) -> Reply {
    Reply::tool(
        call,
        "bash",
        json!({
            "command": "echo ran >> runs.log; while [ ! -e gate ]; do sleep 0.05; done; echo finished",
            "timeout_secs": 600,
        }),
    )
}

async fn started(w: &World) {
    let log = w.sshd.work().join("runs.log");
    until("the command started", || log.exists()).await;
}

fn ran(w: &World) -> String {
    std::fs::read_to_string(w.sshd.work().join("runs.log")).unwrap()
}

#[tokio::test]
async fn a_call_that_finished_while_no_control_plane_ran_is_collected() {
    let w = world_detached(
        vec![
            gated("d1"),
            Reply::text("it finished").expecting("finished"),
        ],
        Duration::from_secs(30),
    )
    .await;
    let id = w.start("run it", json!({})).await;
    let _cleanup = Cleanup(call_dir(&id, "d1"));
    started(&w).await;
    w.h.app.threads.crash_for_tests().await;
    std::fs::write(w.sshd.work().join("gate"), "").unwrap();
    until("the command finished on its own", || {
        call_dir(&id, "d1").join("status").exists()
    })
    .await;

    let next = take_over(&w, &id).await;
    next.idle_for_tests().await;

    assert_eq!(ran(&w), "ran\n", "it ran once");
    assert_eq!(w.call_state(&id, "d1").await, "done");
    assert_eq!(w.kinds(&id).await.last().unwrap(), "turn.completed");
    let results = w.results(&id).await;
    let output = results[0]["output"].as_str().unwrap();
    assert!(output.starts_with("exit 0\n"), "{output}");
    assert!(
        output.contains("finished"),
        "the command's own output: {output}"
    );
    let starts = payloads(&w, &id, "tool.started").await;
    assert_eq!(starts.len(), 1, "never started again: {starts:?}");
    assert_eq!(starts[0]["detached"], true);
    let found = payloads(&w, &id, "tool.reattached").await;
    assert_eq!(found.len(), 1, "{found:?}");
    assert_eq!(found[0]["found"], "ended");
    assert_eq!(w.chat.requests().len(), 2, "the model got the result");
    assert!(w.papercut("uncertain").await.is_none());
    w.export_journal(
        &id,
        "a_call_that_finished_while_no_control_plane_ran_is_collected",
    )
    .await;
}

#[tokio::test]
async fn a_call_still_running_after_a_restart_is_waited_for() {
    let w = world_detached(
        vec![
            gated("d2"),
            Reply::text("it finished").expecting("finished"),
        ],
        Duration::from_secs(30),
    )
    .await;
    let id = w.start("run it", json!({})).await;
    let _cleanup = Cleanup(call_dir(&id, "d2"));
    started(&w).await;
    w.h.app.threads.crash_for_tests().await;

    let next = take_over(&w, &id).await;
    // The new run reattaches and waits; the command is still going.
    tokio::time::sleep(Duration::from_millis(500)).await;
    assert_eq!(w.call_state(&id, "d2").await, "running");
    std::fs::write(w.sshd.work().join("gate"), "").unwrap();
    next.idle_for_tests().await;

    assert_eq!(ran(&w), "ran\n");
    assert_eq!(w.call_state(&id, "d2").await, "done");
    assert_eq!(w.kinds(&id).await.last().unwrap(), "turn.completed");
}

#[tokio::test]
async fn a_call_killed_while_no_control_plane_ran_is_uncertain() {
    let w = world_detached(
        vec![
            gated("d3"),
            Reply::text("I will check the machine first").expecting("result is unknown"),
        ],
        Duration::from_secs(30),
    )
    .await;
    let id = w.start("run it", json!({})).await;
    let dir = call_dir(&id, "d3");
    let _cleanup = Cleanup(dir.clone());
    started(&w).await;
    w.h.app.threads.crash_for_tests().await;
    // The machine stops the command: no status is ever recorded.
    let group = std::fs::read_to_string(dir.join("pgid")).unwrap();
    assert!(
        std::process::Command::new("kill")
            .args(["-KILL", "--", &format!("-{group}")])
            .status()
            .unwrap()
            .success()
    );

    let next = take_over(&w, &id).await;
    next.idle_for_tests().await;

    assert_eq!(w.call_state(&id, "d3").await, "uncertain");
    assert_eq!(w.kinds(&id).await.last().unwrap(), "turn.failed");
    let found = payloads(&w, &id, "tool.reattached").await;
    assert_eq!(found[0]["found"], "lost", "{found:?}");
    assert!(w.papercut("uncertain").await.is_some());
    assert_eq!(
        w.chat.requests().len(),
        1,
        "recovery does not ask the model to continue uncertain work"
    );
    w.export_journal(&id, "a_call_killed_while_no_control_plane_ran_is_uncertain")
        .await;
}

#[tokio::test]
async fn a_call_the_machine_has_no_record_of_is_uncertain_and_not_launched() {
    let w = world_detached(
        vec![gated("d4"), Reply::text("unused")],
        Duration::from_secs(30),
    )
    .await;
    let id = w.start("run it", json!({})).await;
    let dir = call_dir(&id, "d4");
    let _cleanup = Cleanup(dir.clone());
    started(&w).await;
    w.h.app.threads.crash_for_tests().await;
    // As if the directory were swept, or the launch never got that far.
    let group = std::fs::read_to_string(dir.join("pgid")).unwrap();
    let _ = std::process::Command::new("kill")
        .args(["-KILL", "--", &format!("-{group}")])
        .status();
    // The old channel's script may still be writing its report there.
    for _ in 0..50 {
        if std::fs::remove_dir_all(&dir).is_ok() && !dir.exists() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert!(!dir.exists());
    // A relaunch would now finish at once, and show in the log.
    std::fs::write(w.sshd.work().join("gate"), "").unwrap();

    let next = take_over(&w, &id).await;
    next.idle_for_tests().await;

    assert_eq!(ran(&w), "ran\n", "never launched again");
    assert!(!dir.exists());
    assert_eq!(w.call_state(&id, "d4").await, "uncertain");
    let found = payloads(&w, &id, "tool.reattached").await;
    assert_eq!(
        found[0]["reason"],
        "the machine has no record of the command"
    );
    w.export_journal(
        &id,
        "a_call_the_machine_has_no_record_of_is_uncertain_and_not_launched",
    )
    .await;
}

#[tokio::test]
async fn a_detached_call_answers_as_an_attached_one_would() {
    let w = world_detached(
        vec![
            Reply::tool(
                "d5",
                "bash",
                json!({"command": "printf 'hi\\n' > note.txt; echo out; echo err >&2; exit 4"}),
            ),
            Reply::text("done").expecting("exit 4"),
        ],
        Duration::from_secs(30),
    )
    .await;
    let id = w.start("write a note", json!({})).await;
    let _cleanup = Cleanup(call_dir(&id, "d5"));
    assert_eq!(w.settled(&id).await["state"], "idle");
    assert_eq!(
        w.call_state(&id, "d5").await,
        "failed",
        "a nonzero exit is an error"
    );
    let results = w.results(&id).await;
    let output = results[0]["output"].as_str().unwrap();
    assert!(output.starts_with("exit 4\n"), "{output}");
    assert!(
        output.contains("out\n") && output.contains("err"),
        "{output}"
    );
    assert_eq!(
        results[0]["changes"][0]["path"], "note.txt",
        "its file record: {}",
        results[0]
    );
    assert!(
        call_dir(&id, "d5").join("report").exists(),
        "the report stays until it is swept"
    );
}

#[tokio::test]
async fn without_detached_bash_a_call_runs_on_its_channel() {
    let w = world(
        vec![
            Reply::tool("a1", "bash", json!({"command": "echo hi > note.txt"})),
            Reply::text("done"),
        ],
        Duration::from_secs(30),
    )
    .await;
    let id = w.start("write a note", json!({})).await;
    let dir = call_dir(&id, "a1");
    let _cleanup = Cleanup(dir.clone());
    assert_eq!(w.settled(&id).await["state"], "idle");
    assert_eq!(w.call_state(&id, "a1").await, "done");
    let starts = payloads(&w, &id, "tool.started").await;
    assert!(
        starts[0].get("detached").is_none(),
        "an attached call records no detached start: {starts:?}"
    );
    assert!(!dir.exists(), "no call directory is made");
}

#[tokio::test]
async fn a_machine_with_a_running_call_is_not_stopped_for_idleness() {
    let w = world_detached(
        vec![gated("d6"), Reply::text("it finished")],
        Duration::from_secs(30),
    )
    .await;
    let id = w.start("run it", json!({})).await;
    let _cleanup = Cleanup(call_dir(&id, "d6"));
    started(&w).await;
    w.h.app.threads.crash_for_tests().await;
    // Nobody holds the machine any more, and it looks long idle.
    let db = w.h.db.connect().await;
    db.batch_execute(
        "UPDATE machine_activity_leases SET expires_at = clock_timestamp() - interval '1 second';
         UPDATE machines SET last_activity_at = clock_timestamp() - interval '1 day',
                             state_checked_at = clock_timestamp() - interval '1 day'",
    )
    .await
    .unwrap();
    // Another instance, which holds no tunnel or session of its own.
    let other = Control::new(w.h.db.pool.clone(), FakeRpc::new());
    let swept = other.idle_sweep().await.unwrap();
    assert!(
        swept.is_empty(),
        "a running call holds the machine: {swept:?}"
    );
    assert!(
        !other.rpc().ops().iter().any(|op| *op == "stop"),
        "the host was not asked to stop it"
    );
    std::fs::write(w.sshd.work().join("gate"), "").unwrap();
    let next = take_over(&w, &id).await;
    next.idle_for_tests().await;
    assert_eq!(w.call_state(&id, "d6").await, "done");
}
