//! Built-in coordinator tools exercise the actual model loop and task ledger.
use crate::common;
use common::agent::{World, model, service, world};
use hearth_control::Result;
use hearth_control::fleet::store::{FleetStore, NewFleet};
use hearth_control::principal::Principal;
use hearth_control::threads::{BoundFleetCommand, FleetTools, MachineAccess, Threads};
use hearth_control::tools::{self, Class, Replay};
use hearth_testmodel::{Reply, ScriptedModel};
use serde_json::{Value, json};
use std::sync::Arc;
use std::time::Duration;
use uuid::Uuid;
struct NoWorker {
    pool: deadpool_postgres::Pool,
}
struct RefuseCommands;
#[async_trait::async_trait]
impl tools::MachineCommand for RefuseCommands {
    async fn run(
        &self,
        _: &hearth_control::sshexec::SshTarget,
        _: &str,
        _: Option<Vec<u8>>,
        _: Duration,
        _: &mut tokio::sync::watch::Receiver<bool>,
    ) -> Result<hearth_control::sshexec::Output> {
        Err(hearth_control::Error::Host(
            "unexpected machine execution in a coordinator-tool test".into(),
        ))
    }
}
#[async_trait::async_trait]
impl FleetTools for NoWorker {
    async fn command_for(&self, id: Uuid) -> Result<Option<BoundFleetCommand>> {
        let c = self.pool.get().await?;
        let worker: bool = c
            .query_one(
                "SELECT EXISTS(SELECT 1 FROM fleet_attempts WHERE id=$1 OR worker_thread=$1)",
                &[&id],
            )
            .await?
            .get(0);
        Ok(worker.then(|| BoundFleetCommand {
            command: Arc::new(RefuseCommands),
            target: hearth_control::sshexec::SshTarget {
                addr: "127.0.0.1:1".parse().unwrap(),
                user: "worker".into(),
                host_key: "unused".into(),
                certificate: "unused".into(),
            },
        }))
    }
}
fn create_args() -> Value {
    json!({"repo":"/home/alice/repo","target_ref":"refs/heads/main","verify":["true"],"max_parallel":2,"max_attempts":2,"timeout_secs":60})
}
fn spec(name: &str) -> tools::Spec {
    tools::builtin()
        .into_iter()
        .find(|s| s.name == name)
        .unwrap_or_else(|| panic!("missing coordinator tool {name}"))
}
#[test]
fn coordinator_creation_and_enqueue_require_spend_approval_and_never_replay() {
    for name in ["fleet_create", "fleet_enqueue"] {
        let s = spec(name);
        assert_eq!(s.class, Class::Outside);
        assert!(s.changes);
        assert!(!s.machine);
        assert_eq!(s.replay_on_restart(), Replay::Never);
        assert!(tools::needs_approval(&s, "auto", &json!({})));
        assert!(!tools::TASK_GRAPH.contains(&name));
    }
}
#[test]
fn fleet_status_is_safe_read_and_cancel_retains_change_approval() {
    let status = spec("fleet_status");
    assert_eq!(status.class, Class::Inside);
    assert!(!status.changes);
    assert_eq!(status.replay_on_restart(), Replay::Safe);
    assert!(!tools::needs_approval(&status, "ask", &json!({})));
    let cancel = spec("fleet_cancel");
    assert_eq!(cancel.class, Class::Inside);
    assert!(cancel.changes);
    assert_eq!(cancel.replay_on_restart(), Replay::Never);
    assert!(tools::needs_approval(&cancel, "ask", &json!({})));
    assert!(!tools::TASK_GRAPH.contains(&cancel.name));
}
#[tokio::test]
async fn status_reads_this_coordinators_fleets_without_a_configured_backend() {
    let w = world(
        vec![
            Reply::tool("status", "fleet_status", json!({})),
            Reply::text("No fleet work."),
        ],
        Duration::from_secs(30),
    )
    .await;
    let id = w.start("report fleet status", json!({"mode":"ask"})).await;
    assert_eq!(w.settled(&id).await["state"], "idle");
    let result = w
        .results(&id)
        .await
        .into_iter()
        .find(|r| r["call_id"] == "status")
        .expect("recorded status tool result");
    assert_eq!(result["is_error"], false, "{result}");
    assert_eq!(
        serde_json::from_str::<Value>(result["output"].as_str().unwrap()).unwrap(),
        json!([])
    );
}
#[tokio::test]
async fn create_waits_in_auto_and_refuses_an_unconfigured_backend_after_approval() {
    let w = world(
        vec![
            Reply::tool("create", "fleet_create", create_args()),
            Reply::text("No runtime is configured."),
        ],
        Duration::from_secs(30),
    )
    .await;
    let id = w.start("start a fleet", json!({"mode":"auto"})).await;
    assert_eq!(
        w.settled(&id).await["state"],
        "waiting_approval",
        "creating disposable work always requires spend approval"
    );
    assert!(
        w.decide(&w.alice, &id, "create", "approve")
            .await
            .is_success()
    );
    assert_eq!(w.settled(&id).await["state"], "idle");
    let result = w
        .results(&id)
        .await
        .into_iter()
        .find(|r| r["call_id"] == "create")
        .unwrap();
    assert_eq!(result["is_error"], true);
    assert!(
        result["output"].as_str().unwrap().contains("configured"),
        "{result}"
    );
    let c = w.h.db.connect().await;
    let count: i64 = c
        .query_one("SELECT count(*) FROM fleet_runs", &[])
        .await
        .unwrap()
        .get(0);
    assert_eq!(count, 0);
}
async fn fixture(replies: Vec<Reply>) -> (World, Threads, ScriptedModel, Uuid, Principal) {
    let w = world(vec![Reply::text("Ready.")], Duration::from_secs(30)).await;
    let id = w.start("prepare coordinator", json!({"mode":"auto"})).await;
    assert_eq!(w.settled(&id).await["state"], "idle");
    let id: Uuid = id.parse().unwrap();
    let c = w.h.db.connect().await;
    let user = c
        .query_one("SELECT started_by FROM threads WHERE id=$1", &[&id])
        .await
        .unwrap()
        .get(0);
    let who = Principal::User {
        id: user,
        instance_admin: false,
        via: hearth_control::principal::Via::Internal,
    };
    drop(c);
    let chat = ScriptedModel::start(replies).await.unwrap();
    let threads = service(
        w.h.db.pool.clone(),
        &[model("chat", &chat), model("small", &w.compressor)],
        w.lease,
        &w.key,
        &w.sshd,
        &w.deploys,
    )
    .with_fleet_tools(Arc::new(NoWorker {
        pool: w.h.db.pool.clone(),
    }));
    let access: Arc<dyn MachineAccess> = w.h.app.clone();
    threads.attach(Arc::downgrade(&access));
    (w, threads, chat, id, who)
}
async fn finish(threads: &Threads) {
    tokio::time::timeout(Duration::from_secs(10), threads.idle_for_tests())
        .await
        .unwrap();
}
#[tokio::test]
async fn approved_creation_is_bound_to_the_current_coordinator_and_person() {
    let (w, threads, _chat, id, who) = fixture(vec![
        Reply::tool("create", "fleet_create", create_args()),
        Reply::text("Fleet recorded."),
    ])
    .await;
    threads
        .message(&w.h.app.control, &who, id, "start fleet")
        .await
        .unwrap();
    finish(&threads).await;
    assert_eq!(w.thread(&id.to_string()).await["state"], "waiting_approval");
    threads
        .decide(&w.h.app.control, &who, id, "create", true)
        .await
        .unwrap();
    finish(&threads).await;
    let result = w
        .results(&id.to_string())
        .await
        .into_iter()
        .find(|r| r["call_id"] == "create")
        .unwrap();
    assert_eq!(result["is_error"], false, "{result}");
    let view: Value = serde_json::from_str(result["output"].as_str().unwrap()).unwrap();
    assert_eq!(view["coordinator"], id.to_string());
    assert_eq!(view["started_by"], who.user_id().unwrap().to_string());
    threads.crash_for_tests().await;
}
#[tokio::test]
async fn complete_tool_reaches_the_ledger_and_refuses_an_empty_fleet() {
    let run = Uuid::new_v4();
    let (w, threads, _chat, id, who) = fixture(vec![
        Reply::tool("complete", "fleet_complete", json!({"run":run})),
        Reply::text("The fleet still needs integrated work."),
    ])
    .await;
    let c = w.h.db.connect().await;
    c.execute("INSERT INTO fleet_runs(id,coordinator,team_id,machine_id,started_by,repo,target_ref,verify,max_parallel,max_attempts,timeout_secs) SELECT $1,id,team_id,machine_id,started_by,'/repo','refs/heads/main','[\"true\"]'::jsonb,2,2,60 FROM threads WHERE id=$2", &[&run,&id]).await.unwrap();
    drop(c);
    threads
        .message(&w.h.app.control, &who, id, "complete this fleet")
        .await
        .unwrap();
    finish(&threads).await;
    let result = w
        .results(&id.to_string())
        .await
        .into_iter()
        .find(|r| r["call_id"] == "complete")
        .unwrap();
    assert_eq!(result["is_error"], true, "{result}");
    assert!(
        result["output"]
            .as_str()
            .unwrap()
            .contains("only nonempty fully integrated fleets can complete"),
        "completion must reach the ledger gate: {result}"
    );
    let view = FleetStore::new(w.h.db.pool.clone())
        .view(&who, run)
        .await
        .unwrap();
    assert_eq!(view["state"], "active");
    threads.crash_for_tests().await;
}
#[tokio::test]
async fn a_coordinator_cannot_cancel_another_threads_fleet() {
    let other_run = Uuid::new_v4();
    let (w, threads, _chat, id, who) = fixture(vec![
        Reply::tool("cancel", "fleet_cancel", json!({"run":other_run})),
        Reply::text("That fleet belongs to another coordinator."),
    ])
    .await;
    let c = w.h.db.connect().await;
    let other = Uuid::new_v4();
    c.execute("INSERT INTO threads(id,team_id,machine_id,started_by,title,model,profile_digest,workdir) SELECT $1,team_id,machine_id,started_by,'Other coordinator',model,profile_digest,workdir FROM threads WHERE id=$2",&[&other,&id]).await.unwrap();
    c.execute("INSERT INTO fleet_runs(id,coordinator,team_id,machine_id,started_by,repo,target_ref,verify,max_parallel,max_attempts,timeout_secs) SELECT $1,$2,team_id,machine_id,started_by,'/repo','refs/heads/main','[\"true\"]'::jsonb,2,2,60 FROM threads WHERE id=$3",&[&other_run,&other,&id]).await.unwrap();
    drop(c);
    threads
        .message(&w.h.app.control, &who, id, "cancel other run")
        .await
        .unwrap();
    finish(&threads).await;
    let result = w
        .results(&id.to_string())
        .await
        .into_iter()
        .find(|r| r["call_id"] == "cancel")
        .unwrap();
    assert_eq!(result["is_error"], true);
    assert!(
        result["output"].as_str().unwrap().contains("coordinator"),
        "{result}"
    );
    let c = w.h.db.connect().await;
    let state: String = c
        .query_one("SELECT state FROM fleet_runs WHERE id=$1", &[&other_run])
        .await
        .unwrap()
        .get(0);
    assert_eq!(state, "active");
    threads.crash_for_tests().await;
}
#[tokio::test]
async fn a_recorded_worker_cannot_recursively_create_a_fleet() {
    let (w, threads, _chat, id, who) = fixture(vec![
        Reply::tool("create", "fleet_create", create_args()),
        Reply::text("Workers cannot coordinate fleets."),
    ])
    .await;
    let store = FleetStore::new(w.h.db.pool.clone());
    let run = store
        .create(
            &who,
            NewFleet {
                coordinator: id,
                repo: "/repo".into(),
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
                hearth_control::tasks::NewTask {
                    title: "worker",
                    detail: "",
                    blocked_by: &[],
                    parent: None,
                },
            )
            .await
            .unwrap()["id"]
            .as_i64()
            .unwrap();
    store
        .enqueue(&who, run, task, vec!["src".into()])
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
    let worker = threads
        .start_fleet_worker(&attempt, "/workspace", "recursively create")
        .await
        .unwrap();
    finish(&threads).await;
    assert_eq!(
        w.thread(&worker.to_string()).await["state"],
        "waiting_approval"
    );
    threads
        .decide(&w.h.app.control, &who, worker, "create", true)
        .await
        .unwrap();
    finish(&threads).await;
    let result = w
        .results(&worker.to_string())
        .await
        .into_iter()
        .find(|r| r["call_id"] == "create")
        .unwrap();
    assert_eq!(result["is_error"], true);
    assert!(
        result["output"].as_str().unwrap().contains("worker"),
        "{result}"
    );
    let c = w.h.db.connect().await;
    let count: i64 = c
        .query_one("SELECT count(*) FROM fleet_runs", &[])
        .await
        .unwrap()
        .get(0);
    assert_eq!(count, 1);
    threads.crash_for_tests().await;
}
