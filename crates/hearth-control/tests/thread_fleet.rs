//! Bound workers use the admitted environment and cannot fall back to home SSH.
use crate::common;
use common::agent::{World, model, service, world};
use hearth_control::fleet::store::{Attempt, FleetStore, NewFleet};
use hearth_control::principal::Principal;
use hearth_control::sshexec::{Output, SshTarget};
use hearth_control::tasks::NewTask;
use hearth_control::threads::{BoundFleetCommand, FleetTools, MachineAccess, Threads};
use hearth_control::tools::MachineCommand;
use hearth_control::{Error, Result};
use hearth_testmodel::Reply;
use serde_json::json;
use std::os::unix::fs::PermissionsExt;
use std::path::PathBuf;
use std::process::Stdio;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;
use tokio::sync::watch;
use uuid::Uuid;

struct WorkerCommand {
    calls: AtomicUsize,
    project_bin: Option<PathBuf>,
}
#[async_trait::async_trait]
impl MachineCommand for WorkerCommand {
    async fn run(
        &self,
        _: &SshTarget,
        script: &str,
        _: Option<Vec<u8>>,
        _: Duration,
        _: &mut watch::Receiver<bool>,
    ) -> Result<Output> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        if let Some(bin) = &self.project_bin {
            // Mock the external worker, but let a real shell resolve programs.
            // Only controlled fixture variables can reach this observer.
            let output = tokio::process::Command::new("/bin/sh")
                .args(["-c", script])
                .env_clear()
                .env(
                    "PATH",
                    format!("{}:{}", bin.display(), hearth_control::sshexec::PINNED_PATH),
                )
                .env("HOME", bin.parent().unwrap())
                .env("USER", "worker")
                .env("LOGNAME", "worker")
                .env("HEARTH_PROJECT_VAR", "set-by-the-worker")
                .stdin(Stdio::null())
                .kill_on_drop(true)
                .output()
                .await
                .expect("fixture worker shell must start and complete");
            return Ok(Output {
                stdout: output.stdout,
                stderr: output.stderr,
                status: output.status.code(),
                ..Output::default()
            });
        }
        Ok(Output {
            stdout: b"disposable worker file\n".to_vec(),
            status: Some(0),
            ..Output::default()
        })
    }
}
struct Provider {
    attempt: Attempt,
    store: FleetStore,
    command: Arc<WorkerCommand>,
    calls: AtomicUsize,
    expire_after_admission: bool,
    expire_after_command: bool,
}
#[async_trait::async_trait]
impl FleetTools for Provider {
    async fn command_for(&self, id: Uuid) -> Result<Option<BoundFleetCommand>> {
        if id != self.attempt.id {
            return Ok(None);
        }
        self.store.ensure_current(&self.attempt).await?;
        if self.expire_after_admission && self.calls.fetch_add(1, Ordering::SeqCst) > 0 {
            return Err(Error::Conflict("attempt expired after admission".into()));
        }
        if self.expire_after_command && self.command.calls.load(Ordering::SeqCst) > 0 {
            return Err(Error::Conflict(
                "attempt expired during machine execution".into(),
            ));
        }
        Ok(Some(BoundFleetCommand {
            command: self.command.clone(),
            target: SshTarget {
                addr: "127.0.0.1:1".parse().unwrap(),
                user: "worker".into(),
                host_key: "unused".into(),
                certificate: "unused".into(),
            },
        }))
    }
}
async fn fixture(
    replies: Vec<Reply>,
    expire: bool,
) -> (World, Threads, Attempt, Arc<WorkerCommand>) {
    fixture_with_expiry(replies, expire, false).await
}
async fn fixture_with_expiry(
    replies: Vec<Reply>,
    expire: bool,
    expire_after_command: bool,
) -> (World, Threads, Attempt, Arc<WorkerCommand>) {
    fixture_with_options(replies, expire, expire_after_command, "auto", false).await
}
async fn fixture_with_options(
    replies: Vec<Reply>,
    expire: bool,
    expire_after_command: bool,
    mode: &str,
    shell: bool,
) -> (World, Threads, Attempt, Arc<WorkerCommand>) {
    let w = world(replies, Duration::from_secs(30)).await;
    let parent = w.start("coordinate", json!({"mode":mode})).await;
    assert_eq!(w.settled(&parent).await["state"], "idle");
    let parent: Uuid = parent.parse().unwrap();
    let c = w.h.db.connect().await;
    let user: Uuid = c
        .query_one("SELECT started_by FROM threads WHERE id=$1", &[&parent])
        .await
        .unwrap()
        .get(0);
    let who = Principal::User {
        id: user,
        instance_admin: false,
        via: hearth_control::principal::Via::Internal,
    };
    let store = FleetStore::new(w.h.db.pool.clone());
    let run = store
        .create(
            &who,
            NewFleet {
                coordinator: parent,
                repo: w.sshd.work().display().to_string(),
                target_ref: "refs/heads/main".into(),
                verify: vec!["true".into()],
                max_parallel: 2,
                max_attempts: 2,
                timeout_secs: 60,
            },
        )
        .await
        .unwrap();
    let task =
        w.h.app
            .control
            .add_task(
                &who,
                "acme",
                "dev",
                NewTask {
                    title: "worker task",
                    detail: "read the worker file",
                    blocked_by: &[],
                    parent: None,
                },
            )
            .await
            .unwrap()["id"]
            .as_i64()
            .unwrap();
    store
        .enqueue(&who, run, task, vec!["file.txt".into()])
        .await
        .unwrap();
    let attempt = store
        .claim_next(run, Uuid::new_v4(), 30)
        .await
        .unwrap()
        .unwrap();
    store
        .reserve_environment(&attempt, "heartbox", &format!("worker-{}", attempt.id))
        .await
        .unwrap();
    store
        .environment_ready(&attempt, "job", "box", &"a".repeat(40))
        .await
        .unwrap();
    let project_bin = if shell {
        let bin = w.sshd.work().join("worker-project-bin");
        std::fs::create_dir(&bin).unwrap();
        std::fs::write(bin.join("cat"), "#!/bin/sh\necho project-cat-ran\n").unwrap();
        std::fs::set_permissions(bin.join("cat"), std::fs::Permissions::from_mode(0o755)).unwrap();
        Some(bin)
    } else {
        None
    };
    let command = Arc::new(WorkerCommand {
        calls: AtomicUsize::new(0),
        project_bin,
    });
    let provider = Arc::new(Provider {
        attempt: attempt.clone(),
        store,
        command: command.clone(),
        calls: AtomicUsize::new(0),
        expire_after_admission: expire,
        expire_after_command,
    });
    let threads = service(
        w.h.db.pool.clone(),
        &[model("chat", &w.chat), model("small", &w.compressor)],
        w.lease,
        &w.key,
        &w.sshd,
        &w.deploys,
    )
    .with_fleet_tools(provider);
    let access: Arc<dyn MachineAccess> = w.h.app.clone();
    threads.attach(Arc::downgrade(&access));
    drop(c);
    (w, threads, attempt, command)
}
#[tokio::test]
async fn worker_reads_use_disposable_transport_and_skip_canonical_snapshots() {
    let (w, threads, attempt, command) = fixture(
        vec![
            Reply::text("parent done"),
            Reply::tool("read", "read_file", json!({"path":"file.txt"})),
            Reply::text("read disposable").expecting("disposable worker file"),
        ],
        false,
    )
    .await;
    let id = threads
        .start_fleet_worker(&attempt, "/workspace", "read file.txt")
        .await
        .unwrap();
    assert_eq!(id, attempt.id);
    tokio::time::timeout(Duration::from_secs(10), threads.idle_for_tests())
        .await
        .unwrap();
    assert_eq!(threads.fleet_worker_state(id).await.unwrap(), "idle");
    assert_eq!(command.calls.load(Ordering::SeqCst), 1);
    let results = w.results(&id.to_string()).await;
    assert!(results.iter().any(|r| {
        r["output"]
            .as_str()
            .is_some_and(|s| s.contains("disposable worker file"))
    }));
    let c = w.h.db.connect().await;
    let certificates: i64 = c
        .query_one(
            "SELECT count(*) FROM ssh_certificates WHERE key_id LIKE $1",
            &[&format!("%thread={id}%")],
        )
        .await
        .unwrap()
        .get(0);
    assert_eq!(
        certificates, 0,
        "worker must not open canonical SSH for tools or changes snapshots"
    );
    assert!(
        threads
            .start_fleet_worker(&attempt, "/workspace", "do it again")
            .await
            .is_err(),
        "existing worker requires reconciliation"
    );
    threads.crash_for_tests().await;
}
#[tokio::test]
async fn an_unasked_worker_read_uses_only_system_programs_without_canonical_ssh() {
    let (w, threads, attempt, command) = fixture_with_options(
        vec![
            Reply::text("parent done"),
            Reply::tool(
                "read",
                "bash",
                json!({"command":"cat /proc/self/environ | tr '[:cntrl:]' ' '"}),
            ),
            Reply::text("read disposable")
                .expecting(format!("PATH={}", hearth_control::sshexec::PINNED_PATH)),
        ],
        false,
        false,
        "ask",
        true,
    )
    .await;
    let id = threads
        .start_fleet_worker(
            &attempt,
            w.sshd.work().to_str().unwrap(),
            "inspect the worker environment",
        )
        .await
        .unwrap();
    tokio::time::timeout(Duration::from_secs(10), threads.idle_for_tests())
        .await
        .unwrap();
    assert_eq!(threads.fleet_worker_state(id).await.unwrap(), "idle");
    let results = w.results(&id.to_string()).await;
    let read = results
        .iter()
        .find(|result| result["tool"] == "bash")
        .unwrap();
    let output = read["output"].as_str().unwrap();
    assert!(
        output.contains(&format!("PATH={}", hearth_control::sshexec::PINNED_PATH)),
        "{output}"
    );
    assert!(
        !output.contains("project-cat-ran"),
        "the project's cat must not run: {output}"
    );
    assert!(
        !output.contains("HEARTH_PROJECT_VAR"),
        "the worker's inherited variables must be scrubbed: {output}"
    );
    assert!(
        command.calls.load(Ordering::SeqCst) > 0,
        "the disposable transport must run"
    );
    let certificates: i64 =
        w.h.db
            .connect()
            .await
            .query_one(
                "SELECT count(*) FROM ssh_certificates WHERE key_id LIKE $1",
                &[&format!("%thread={id}%")],
            )
            .await
            .unwrap()
            .get(0);
    assert_eq!(
        certificates, 0,
        "no canonical SSH certificate may be opened for the worker"
    );
    threads.crash_for_tests().await;
}

#[tokio::test]
async fn an_expired_worker_binding_never_falls_back_to_the_home_machine() {
    let (w, threads, attempt, command) = fixture(
        vec![
            Reply::text("parent done"),
            Reply::tool("read", "read_file", json!({"path":"file.txt"})),
        ],
        true,
    )
    .await;
    let id = threads
        .start_fleet_worker(&attempt, "/workspace", "read file.txt")
        .await
        .unwrap();
    tokio::time::timeout(Duration::from_secs(10), threads.idle_for_tests())
        .await
        .unwrap();
    assert_eq!(threads.fleet_worker_state(id).await.unwrap(), "failed");
    let kinds = w.kinds(&id.to_string()).await;
    assert!(kinds.iter().any(|kind| kind == "turn.failed"), "{kinds:?}");
    assert!(
        !kinds.iter().any(|kind| kind == "turn.completed"),
        "expired authority cannot complete a worker: {kinds:?}"
    );
    assert_eq!(
        w.chat.requests().len(),
        2,
        "expired authority must not cause another worker model request"
    );
    assert_eq!(command.calls.load(Ordering::SeqCst), 0);
    let c = w.h.db.connect().await;
    let certificates: i64 = c
        .query_one(
            "SELECT count(*) FROM ssh_certificates WHERE key_id LIKE $1",
            &[&format!("%thread={id}%")],
        )
        .await
        .unwrap()
        .get(0);
    assert_eq!(certificates, 0);
    threads.crash_for_tests().await;
}
#[tokio::test]
async fn a_workers_task_is_written_by_its_coordinators_agent() {
    let (w, threads, attempt, _) = fixture(
        vec![Reply::text("parent done"), Reply::text("worker done")],
        false,
    )
    .await;
    let id = threads
        .start_fleet_worker(&attempt, "/workspace", "do one task")
        .await
        .unwrap();
    tokio::time::timeout(Duration::from_secs(10), threads.idle_for_tests())
        .await
        .unwrap();
    let id = id.to_string();
    let coordinator: String =
        w.h.db
            .connect()
            .await
            .query_one(
                "SELECT parent_thread_id::text FROM threads WHERE id = $1::text::uuid",
                &[&id],
            )
            .await
            .unwrap()
            .get(0);
    let written = w.written(&id).await;
    let task = written.iter().find(|e| e.kind == "user.message").unwrap();
    assert_eq!(task.actor_kind, "agent", "{task:?}");
    assert_eq!(task.payload["by_thread"], coordinator.as_str(), "{task:?}");
    threads.crash_for_tests().await;
}

#[tokio::test]
async fn a_bound_worker_cannot_spawn_nested_agents() {
    let (w, threads, attempt, _) = fixture(
        vec![
            Reply::text("parent done"),
            Reply::tool("nested", "spawn_agent", json!({"task":"another worker"})),
            Reply::text("no nesting").expecting("cannot spawn nested"),
        ],
        false,
    )
    .await;
    let id = threads
        .start_fleet_worker(&attempt, "/workspace", "do one task")
        .await
        .unwrap();
    tokio::time::timeout(Duration::from_secs(10), threads.idle_for_tests())
        .await
        .unwrap();
    assert_eq!(threads.fleet_worker_state(id).await.unwrap(), "idle");
    let c = w.h.db.connect().await;
    let children: i64 = c
        .query_one(
            "SELECT count(*) FROM threads WHERE parent_thread_id=$1",
            &[&id],
        )
        .await
        .unwrap()
        .get(0);
    assert_eq!(children, 0);
    threads.crash_for_tests().await;
}

#[tokio::test]
async fn authority_lost_during_a_machine_call_stops_before_another_model_request() {
    let (w, threads, attempt, command) = fixture_with_expiry(
        vec![
            Reply::text("parent done"),
            Reply::tool("read", "read_file", json!({"path":"file.txt"})),
        ],
        false,
        true,
    )
    .await;
    let id = threads
        .start_fleet_worker(&attempt, "/workspace", "read file.txt")
        .await
        .unwrap();
    tokio::time::timeout(Duration::from_secs(10), threads.idle_for_tests())
        .await
        .unwrap();
    assert_eq!(
        command.calls.load(Ordering::SeqCst),
        1,
        "one admitted command completed as its authority expired"
    );
    assert_eq!(threads.fleet_worker_state(id).await.unwrap(), "failed");
    let kinds = w.kinds(&id.to_string()).await;
    assert!(kinds.iter().any(|kind| kind == "turn.failed"), "{kinds:?}");
    assert!(
        !kinds.iter().any(|kind| kind == "turn.completed"),
        "expired authority cannot complete a worker: {kinds:?}"
    );
    assert_eq!(
        w.chat.requests().len(),
        2,
        "lost authority must stop before asking the worker model again"
    );
    let results = w.results(&id.to_string()).await;
    assert!(
        results.iter().any(|r| r["reconciliation_required"] == true),
        "the tool result must preserve lost-authority uncertainty: {results:?}"
    );
    let c = w.h.db.connect().await;
    let certificates: i64 = c
        .query_one(
            "SELECT count(*) FROM ssh_certificates WHERE key_id LIKE $1",
            &[&format!("%thread={id}%")],
        )
        .await
        .unwrap()
        .get(0);
    assert_eq!(
        certificates, 0,
        "lost fleet authority never admits canonical SSH"
    );
    threads.crash_for_tests().await;
}
