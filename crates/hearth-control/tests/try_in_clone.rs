//! `try_in_clone` (docs/plans/machine-aware-tools.md, slice 2): one command in
//! a throwaway copy of the thread's machine. The copy is reserved like any
//! clone (it counts toward the quota), recorded with its call, and gone when
//! the call ends: after it ran, when its source is deleted, and when a restart
//! cut the call short.
//!
//! Real PostgreSQL and an in-process host (FakeRpc over FakeSys). Every
//! machine's SSH goes to one local sshd, so here the copy and its source share
//! a directory: that a copy's writes never reach its source is ZFS's part,
//! shown by `hearth-host/tests/trial_clone.rs` and on a real host.

use crate::common;

use std::sync::Arc;
use std::time::Duration;

use axum::http::StatusCode;
use common::agent::{World, model, service, world};
use common::sshd::kill;
use hearth_control::threads::{MachineAccess, Threads};
use hearth_control::tools::FileChange;
use hearth_control::tools::try_in_clone::{arguments, render};
use hearth_testmodel::Reply;
use serde_json::json;

async fn trials(w: &World) -> Vec<String> {
    let db = w.h.db.connect().await;
    db.query(
        "SELECT name FROM machines WHERE trial_of IS NOT NULL ORDER BY name",
        &[],
    )
    .await
    .unwrap()
    .iter()
    .map(|row| row.get(0))
    .collect()
}

async fn machines(w: &World) -> i64 {
    let db = w.h.db.connect().await;
    db.query_one("SELECT count(*) FROM machines", &[])
        .await
        .unwrap()
        .get(0)
}

async fn output(w: &World, id: &str, call: &str) -> String {
    w.results(id)
        .await
        .into_iter()
        .find(|r| r["call_id"] == call)
        .unwrap_or_else(|| panic!("no result for {call}"))["output"]
        .as_str()
        .unwrap()
        .to_owned()
}

async fn wait_file(path: &std::path::Path) {
    for _ in 0..1000 {
        if path.exists() {
            return;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    panic!("{} never appeared", path.display());
}

#[test]
fn isolated_runs_are_disabled_by_default_and_cannot_be_enabled_yet() {
    let dir = common::TempDir::new();
    let path = dir.0.join("config.toml");
    let base = "state_dir = '/tmp/hearth-state'\ndatabase_url = 'host=/tmp dbname=hearth'\n";
    std::fs::write(&path, base).unwrap();
    let config = hearth_control::config::Config::load(&path)
        .expect("the existing configuration remains valid");
    assert!(!config.isolated_runs, "isolation must default off");
    std::fs::write(&path, format!("{base}isolated_runs = true\n")).unwrap();
    let error = hearth_control::config::Config::load(&path)
        .unwrap_err()
        .to_string();
    assert!(
        error.contains("isolated runs are not available"),
        "enabling unfinished isolation must refuse startup: {error}"
    );
}

#[tokio::test]
async fn duplicate_trial_identity_leaves_no_orphan_reservation() {
    let w = common::World::new().await;
    let spec = hearth_control::service::NewMachine {
        name: "source".into(),
        image: "ubuntu".into(),
        vcpus: 1,
        mem_mib: 256,
        disk_gib: None,
        region: None,
    };
    w.control
        .create_machine(&w.alice, "acme", &spec)
        .await
        .unwrap();
    let thread = uuid::Uuid::new_v4();
    let trial = w
        .control
        .start_trial(&w.alice, "acme", "source", thread, "run-1")
        .await
        .unwrap();
    let duplicate = w
        .control
        .start_trial(&w.alice, "acme", "source", thread, "run-1")
        .await;
    assert!(
        duplicate.is_err(),
        "a run must not acquire two trial clones"
    );
    let db = w.db.connect().await;
    let rows = db
        .query("SELECT name FROM machines ORDER BY name", &[])
        .await
        .unwrap();
    let names: Vec<String> = rows.iter().map(|row| row.get(0)).collect();
    assert_eq!(
        names,
        vec!["source".to_owned(), trial.name],
        "a refused duplicate must not leave an unidentifiable reservation"
    );
}

#[test]
fn the_result_says_where_it_ran_and_what_changed_in_the_copy() {
    let written = [FileChange {
        path: "out/made.txt".into(),
        before_sha256: None,
        after_sha256: "ab".into(),
        by_command: true,
    }];
    let plain = render(
        "dev",
        "trial-1a2b3c4d",
        "exit 0\nbuilt\n",
        Ok("exit 0\n[not a git repository]\n"),
        &written,
    );
    assert_eq!(
        plain,
        "[ran in trial-1a2b3c4d, a power-cut copy of dev; the copy is deleted and nothing reached dev]\n\
         exit 0\nbuilt\n[what the command changed in the copy]\nout/made.txt"
    );
    let repo = render(
        "dev",
        "trial-1a2b3c4d",
        "exit 1\n",
        Ok(
            "exit 0\n[git status --porcelain]\n M src/lib.rs\n[git diff --stat]\n src/lib.rs | 2 +-\n",
        ),
        &written,
    );
    assert!(
        repo.ends_with(
            "[git status --porcelain]\n M src/lib.rs\n[git diff --stat]\n src/lib.rs | 2 +-"
        ),
        "{repo}"
    );
    assert!(render("dev", "t", "exit 0", Err("ssh failed"), &[]).ends_with("not read: ssh failed"));
    assert_eq!(
        arguments(&json!({"command": "make"})).unwrap(),
        ("make".into(), 600)
    );
    assert!(arguments(&json!({"command": "make", "timeout_secs": 1801})).is_err());
    assert!(arguments(&json!({"command": "  "})).is_err());
}

#[tokio::test]
async fn a_trial_runs_the_command_in_a_copy_that_is_gone_afterwards() {
    let w = world(
        vec![
            Reply::tool(
                "t1",
                "try_in_clone",
                json!({"command": "echo made > made-in-trial.txt; echo hello from the copy"}),
            ),
            Reply::text("tried it").expecting("hello from the copy"),
        ],
        Duration::from_secs(30),
    )
    .await;
    let before = machines(&w).await;
    let id = w.start("try it", json!({"mode": "auto"})).await;
    let thread = w.settled(&id).await;
    assert_eq!(thread["state"], "idle", "{thread}");
    let text = output(&w, &id, "t1").await;
    assert_eq!(w.call_state(&id, "t1").await, "done", "{text}");
    assert!(
        text.starts_with("[ran in trial-") && text.contains("a power-cut copy of dev"),
        "{text}"
    );
    assert!(text.contains("hello from the copy"), "{text}");
    assert!(
        text.ends_with("[what the command changed in the copy]\nmade-in-trial.txt"),
        "{text}"
    );
    assert!(trials(&w).await.is_empty(), "the copy is deleted");
    assert_eq!(machines(&w).await, before, "no machine is left behind");
    let result = w
        .results(&id)
        .await
        .into_iter()
        .find(|r| r["call_id"] == "t1")
        .unwrap();
    assert!(
        result["changes"].as_array().is_none_or(|c| c.is_empty()),
        "the copy's files are not the call's changes: {result}"
    );
}

#[tokio::test]
async fn ask_mode_waits_for_a_trial() {
    let w = world(
        vec![
            Reply::tool("t1", "try_in_clone", json!({"command": "true"})),
            Reply::text("tried"),
        ],
        Duration::from_secs(30),
    )
    .await;
    let id = w.start("try it", json!({"mode": "ask"})).await;
    let thread = w.settled(&id).await;
    assert_eq!(thread["state"], "waiting_approval", "{thread}");
    assert!(
        trials(&w).await.is_empty(),
        "nothing is copied before approval"
    );
}

#[tokio::test]
async fn a_team_at_its_quota_gets_no_copy() {
    let w = world(
        vec![
            Reply::tool("t1", "try_in_clone", json!({"command": "true"})),
            Reply::text("no room").expecting("quota"),
        ],
        Duration::from_secs(30),
    )
    .await;
    let db = w.h.db.connect().await;
    db.execute(
        "INSERT INTO team_quotas (team_id, max_machines)
         SELECT id, 1 FROM teams WHERE slug = 'acme'",
        &[],
    )
    .await
    .unwrap();
    let id = w.start("try it", json!({"mode": "auto"})).await;
    w.settled(&id).await;
    assert_eq!(w.call_state(&id, "t1").await, "failed");
    let text = output(&w, &id, "t1").await;
    assert!(
        text.contains("no copy of dev could be made") && text.contains("quota is 1 machines"),
        "{text}"
    );
    assert!(trials(&w).await.is_empty());
}

#[tokio::test]
async fn deleting_the_source_removes_its_running_trial_first() {
    let w = world(
        vec![
            Reply::tool(
                "t1",
                "try_in_clone",
                json!({"command": "touch trial-started; while [ ! -f trial-go ]; do sleep 0.05; done"}),
            ),
            Reply::text("done"),
        ],
        Duration::from_secs(30),
    )
    .await;
    let id = w.start("try it", json!({"mode": "auto"})).await;
    wait_file(&w.sshd.work().join("trial-started")).await;
    assert_eq!(trials(&w).await.len(), 1, "the trial is running");
    let (status, body) = w
        .call(
            &w.alice,
            "POST",
            "/api/v1/teams/acme/machines/dev/stop",
            None,
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let (status, body) = w
        .call(&w.alice, "DELETE", "/api/v1/teams/acme/machines/dev", None)
        .await;
    assert!(status.is_success(), "{status}: {body}");
    assert!(trials(&w).await.is_empty(), "the trial went first");
    assert_eq!(machines(&w).await, 0, "and then its source");
    std::fs::write(w.sshd.work().join("trial-go"), "").unwrap();
    // The thread's machine is gone, so its API no longer answers; read the
    // call where it is recorded.
    let db = w.h.db.connect().await;
    let mut state = String::new();
    for _ in 0..500 {
        state = db
            .query_one(
                "SELECT state FROM thread_tool_calls WHERE thread_id = $1::text::uuid AND call_id = 't1'",
                &[&id],
            )
            .await
            .unwrap()
            .get(0);
        if state != "running" {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert_ne!(state, "running", "the call ended");
}

#[tokio::test]
async fn a_lost_clone_reply_stops_the_run_and_retains_the_copy_for_reconciliation() {
    let w = world(
        vec![
            Reply::tool(
                "t1",
                "try_in_clone",
                json!({"command": "touch must-not-run-after-lost-reply"}),
            ),
            Reply::text("must not be asked to continue"),
        ],
        Duration::from_secs(30),
    )
    .await;
    let before = machines(&w).await;
    w.h.app
        .control
        .rpc()
        .override_trial_reply(Err("trial clone reply was lost".into()));

    let id = w.start("try it", json!({"mode": "auto"})).await;
    w.settled(&id).await;
    let copies = trials(&w).await;
    assert_eq!(copies.len(), 1, "the created copy remains discoverable");
    assert_eq!(machines(&w).await, before + 1, "the copy still counts");
    assert_eq!(w.call_state(&id, "t1").await, "failed");
    let result = w.results(&id).await;
    assert_eq!(result[0]["reconciliation_required"], true, "{result:?}");
    let text = output(&w, &id, "t1").await;
    assert!(
        text.contains(&copies[0]),
        "the result identifies the copy: {text}"
    );
    assert!(text.contains("reconciliation"), "{text}");
    assert!(
        !text.contains("no copy"),
        "a lost reply cannot prove absence: {text}"
    );
    assert!(
        !w.sshd.work().join("must-not-run-after-lost-reply").exists(),
        "the command must not run after uncertain clone creation"
    );
    assert_eq!(w.chat.requests().len(), 1, "the model must not continue");
}

#[tokio::test]
async fn a_trial_cut_short_by_a_restart_is_uncertain_and_its_copy_deleted() {
    let w = world(
        vec![
            Reply::tool(
                "t1",
                "try_in_clone",
                json!({"command": "echo ran >> trial-runs.log; sleep 3007"}),
            ),
            Reply::text("must not be asked to continue"),
        ],
        Duration::from_secs(30),
    )
    .await;
    let id = w.start("try it", json!({"mode": "auto"})).await;
    let log = w.sshd.work().join("trial-runs.log");
    wait_file(&log).await;
    assert_eq!(trials(&w).await.len(), 1);
    w.h.app.threads.crash_for_tests().await;
    kill("^sleep 3007");

    let next = take_over(&w, &id).await;
    next.idle_for_tests().await;
    assert_eq!(w.call_state(&id, "t1").await, "uncertain");
    let text = output(&w, &id, "t1").await;
    assert!(
        text.contains("Its copy trial-") && text.contains(" was deleted."),
        "{text}"
    );
    assert!(trials(&w).await.is_empty(), "recovery deleted the copy");
    assert_eq!(
        std::fs::read_to_string(&log).unwrap(),
        "ran\n",
        "it was never run again"
    );
    assert_eq!(w.chat.requests().len(), 1);
}

#[tokio::test]
async fn a_trial_left_running_when_a_cancel_beats_recovery_has_its_copy_deleted() {
    let w = world(
        vec![Reply::tool(
            "t2",
            "try_in_clone",
            json!({"command": "echo ran >> trial-runs.log; sleep 3010"}),
        )],
        Duration::from_secs(30),
    )
    .await;
    let id = w.start("try it", json!({"mode": "auto"})).await;
    let log = w.sshd.work().join("trial-runs.log");
    wait_file(&log).await;
    assert_eq!(trials(&w).await.len(), 1);
    w.h.app.threads.crash_for_tests().await;
    kill("^sleep 3010");

    let cancel = format!("/api/v1/threads/{id}/cancel");
    let (status, body) = w.call(&w.alice, "POST", &cancel, None).await;
    assert_eq!(status, StatusCode::ACCEPTED, "{body}");
    let next = take_over(&w, &id).await;
    next.idle_for_tests().await;

    assert_eq!(w.kinds(&id).await.last().unwrap(), "turn.cancelled");
    assert_eq!(w.call_state(&id, "t2").await, "uncertain");
    let text = output(&w, &id, "t2").await;
    assert!(
        text.contains("Its copy trial-") && text.contains(" was deleted."),
        "{text}"
    );
    assert!(trials(&w).await.is_empty(), "the cancel deleted the copy");
}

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
