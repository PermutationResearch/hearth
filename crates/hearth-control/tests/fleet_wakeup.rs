//! Fleet outcomes resume their coordinator through durable system inputs.
use crate::common;

use common::agent::{World, model, service, world};
use hearth_control::fleet::integration::{ArtifactReceipt, Proposal, manifest_digest};
use hearth_control::fleet::store::{Attempt, FleetStore, NewFleet};
use hearth_control::principal::Principal;
use hearth_control::tasks::{self, Actor, NewTask, Scope};
use hearth_control::threads::{MachineAccess, Threads};
use hearth_testmodel::Reply;
use serde_json::{Value, json};
use std::sync::Arc;
use std::time::Duration;
use uuid::Uuid;

struct Fixture {
    w: World,
    thread: Uuid,
    run: Uuid,
    who: Principal,
    scope: Scope,
    store: FleetStore,
}
impl Fixture {
    async fn new(mut replies: Vec<Reply>) -> Self {
        replies[0].usage.input_tokens = 10;
        let w = world(replies, Duration::from_secs(30)).await;
        let thread: Uuid = w
            .start("Delegate the work and yield.", json!({}))
            .await
            .parse()
            .unwrap();
        w.settled(&thread.to_string()).await;
        let row =
            w.h.db
                .connect()
                .await
                .query_one(
                    "SELECT started_by,team_id,machine_id FROM threads WHERE id=$1",
                    &[&thread],
                )
                .await
                .unwrap();
        let who = Principal::User {
            id: row.get(0),
            instance_admin: false,
            via: hearth_control::principal::Via::Internal,
        };
        let scope = Scope {
            team: row.get(1),
            machine: row.get(2),
        };
        let store = FleetStore::new(w.h.db.pool.clone());
        let run = store
            .create(
                &who,
                NewFleet {
                    coordinator: thread,
                    repo: "/home/alice/project".into(),
                    target_ref: "refs/heads/main".into(),
                    verify: vec!["true".into()],
                    max_parallel: 2,
                    max_attempts: 1,
                    timeout_secs: 60,
                },
            )
            .await
            .unwrap();
        Self {
            w,
            thread,
            run,
            who,
            scope,
            store,
        }
    }
    async fn task(&self, name: &str) -> Attempt {
        let mut c = self.w.h.db.pool.get().await.unwrap();
        let tx = c.transaction().await.unwrap();
        let task = tasks::add(
            &tx,
            self.scope,
            Actor::Person(self.who.user_id().unwrap()),
            NewTask {
                title: name,
                detail: "",
                blocked_by: &[],
                parent: None,
            },
        )
        .await
        .unwrap();
        tx.commit().await.unwrap();
        self.store
            .enqueue(&self.who, self.run, task, vec![name.into()])
            .await
            .unwrap();
        self.store
            .claim_next(self.run, Uuid::new_v4(), 30)
            .await
            .unwrap()
            .unwrap()
    }
    async fn accept(&self, attempt: &Attempt) {
        self.store
            .reserve_environment(attempt, "heartbox", &format!("worker-{}", attempt.id))
            .await
            .unwrap();
        self.store
            .environment_ready(attempt, "job", &attempt.id.to_string(), &"a".repeat(40))
            .await
            .unwrap();
        let proposal = Proposal {
            task: Some(attempt.task),
            attempt: attempt.id,
            epoch: attempt.epoch,
            base: "a".repeat(40),
            head: "b".repeat(40),
            allowed_paths: attempt.paths.clone(),
        };
        let receipt = ArtifactReceipt {
            attempt: attempt.id,
            epoch: attempt.epoch,
            manifest_sha256: manifest_digest(&proposal).unwrap(),
            bundle_sha256: "a".repeat(64),
            bundle_bytes: 42,
            bundle_path: "/durable/proposal.bundle".into(),
            receipt_path: "/durable/receipt.json".into(),
        };
        self.store
            .submit(attempt, &proposal, &receipt)
            .await
            .unwrap();
        self.store
            .prepare_integration(attempt, &"a".repeat(40))
            .await
            .unwrap();
        self.store
            .verified(attempt, &"c".repeat(40), json!({"status":0}))
            .await
            .unwrap();
        self.store
            .published(attempt, &"c".repeat(40))
            .await
            .unwrap();
    }
    fn restarted_threads(&self) -> Threads {
        let configs = [
            model("chat", &self.w.chat),
            model("small", &self.w.compressor),
        ];
        let threads = service(
            self.w.h.db.pool.clone(),
            &configs,
            Duration::from_secs(30),
            &self.w.key,
            &self.w.sshd,
            &self.w.deploys,
        );
        let access: Arc<dyn MachineAccess> = self.w.h.app.clone();
        threads.attach(Arc::downgrade(&access));
        threads
    }
    async fn notifications(&self) -> Vec<Value> {
        self.w.h.db.connect().await.query(
            "SELECT jsonb_build_object('actor',actor_kind,'payload',payload,'seq',seq) FROM thread_events WHERE thread_id=$1 AND kind='fleet.ready' ORDER BY seq", &[&self.thread]
        ).await.unwrap().iter().map(|row|row.get(0)).collect()
    }
}
fn replies() -> Vec<Reply> {
    vec![
        Reply::text("Delegated; yielding."),
        Reply::tool("status", "fleet_status", json!({})),
        Reply::text("Reviewed the settled fleet."),
    ]
}

#[tokio::test]
async fn completion_is_aggregated_durable_and_claimed_once_across_instances() {
    let f = Fixture::new(replies()).await;
    let first = f.task("a.py").await;
    let second = f.task("b.py").await;
    f.accept(&first).await;
    assert_eq!(f.w.h.app.threads.recover().await.unwrap(), 0);
    assert!(
        f.notifications().await.is_empty(),
        "one finished worker must not interrupt the coordinator"
    );
    f.accept(&second).await;
    let restarted = f.restarted_threads();
    let (a, b) = tokio::join!(restarted.recover(), f.w.h.app.threads.recover());
    assert_eq!(
        a.unwrap() + b.unwrap(),
        1,
        "two instances must claim one completion input"
    );
    restarted.idle_for_tests().await;
    f.w.h.app.threads.idle_for_tests().await;
    let events = f.notifications().await;
    assert_eq!(events.len(), 1);
    assert_eq!(events[0]["actor"], "system");
    assert_eq!(events[0]["payload"]["run"], f.run.to_string());
    assert_eq!(events[0]["payload"]["items"], 2);
    assert_eq!(events[0]["payload"]["outcomes"]["integrated"], 2);
    assert_eq!(
        restarted.recover().await.unwrap(),
        0,
        "a repeated scan must not deliver again"
    );
    assert_eq!(
        f.w.chat.remaining(),
        0,
        "the real model loop must receive and finish the autonomous continuation"
    );
    let person_messages: i64 =
        f.w.h
            .db
            .connect()
            .await
            .query_one(
                "SELECT count(*) FROM thread_events WHERE thread_id=$1 AND kind='user.message'",
                &[&f.thread],
            )
            .await
            .unwrap()
            .get(0);
    assert_eq!(
        person_messages, 1,
        "no synthetic user completion message is permitted"
    );
    let memory = restarted.check_memory(f.thread).await.unwrap();
    assert!(
        memory.ok(),
        "autonomous input must replay into the same memory: {memory:?}"
    );
}

#[tokio::test]
async fn approval_pause_defers_delivery_until_the_original_turn_finishes() {
    let f = Fixture::new(vec![
        Reply::tool("approval", "deploy", json!({"env":"test"})),
        Reply::text("Delegated."),
        Reply::text("Reviewed."),
    ])
    .await;
    let a = f.task("a.py").await;
    f.accept(&a).await;
    assert_eq!(
        f.w.thread(&f.thread.to_string()).await["state"],
        "waiting_approval"
    );
    assert_eq!(f.w.h.app.threads.recover().await.unwrap(), 0);
    assert!(f.notifications().await.is_empty());
    assert!(
        f.w.decide(&f.w.alice, &f.thread.to_string(), "approval", "approve")
            .await
            .is_success()
    );
    f.w.settled(&f.thread.to_string()).await;
    assert_eq!(f.w.h.app.threads.recover().await.unwrap(), 1);
    f.w.settled(&f.thread.to_string()).await;
    assert_eq!(f.notifications().await.len(), 1);
}

#[tokio::test]
async fn an_explicitly_cancelled_coordinator_is_not_restarted() {
    let f = Fixture::new(vec![
        Reply::tool("approval", "deploy", json!({"env":"test"})),
        Reply::text("Must remain unused."),
    ])
    .await;
    let a = f.task("a.py").await;
    let status =
        f.w.call(
            &f.w.alice,
            "POST",
            &format!("/api/v1/threads/{}/cancel", f.thread),
            Some(json!({})),
        )
        .await
        .0;
    assert!(status.is_success());
    f.w.settled(&f.thread.to_string()).await;
    f.accept(&a).await;
    assert_eq!(f.w.h.app.threads.recover().await.unwrap(), 0);
    assert!(f.notifications().await.is_empty());
    assert_eq!(f.w.chat.remaining(), 1);
}

#[tokio::test]
async fn revoked_access_and_spent_budget_defer_notification_without_losing_it() {
    let f = Fixture::new(vec![Reply::text("Delegated."), Reply::text("Reviewed.")]).await;
    let a = f.task("a.py").await;
    f.accept(&a).await;
    let c = f.w.h.db.connect().await;
    c.execute(
        "UPDATE machine_grants SET role='viewer' WHERE machine_id=$1 AND user_id=$2",
        &[&f.scope.machine, &f.who.user_id().unwrap()],
    )
    .await
    .unwrap();
    assert_eq!(f.w.h.app.threads.recover().await.unwrap(), 0);
    assert!(f.notifications().await.is_empty());
    c.execute(
        "UPDATE machine_grants SET role='owner' WHERE machine_id=$1 AND user_id=$2",
        &[&f.scope.machine, &f.who.user_id().unwrap()],
    )
    .await
    .unwrap();
    f.w.h
        .app
        .threads
        .set_budget(&f.w.h.app.control, &f.who, f.thread, Some(1))
        .await
        .unwrap();
    assert_eq!(f.w.h.app.threads.recover().await.unwrap(), 0);
    assert!(f.notifications().await.is_empty());
    f.w.h
        .app
        .threads
        .set_budget(&f.w.h.app.control, &f.who, f.thread, Some(1_000_000))
        .await
        .unwrap();
    assert_eq!(f.w.h.app.threads.recover().await.unwrap(), 1);
    f.w.settled(&f.thread.to_string()).await;
    assert_eq!(f.notifications().await.len(), 1);
}

#[tokio::test]
async fn a_later_batch_can_wake_again() {
    let f = Fixture::new(vec![
        Reply::text("Delegated."),
        Reply::text("Reviewed first."),
        Reply::text("Reviewed second."),
    ])
    .await;
    let a = f.task("a.py").await;
    f.accept(&a).await;
    assert_eq!(f.w.h.app.threads.recover().await.unwrap(), 1);
    f.w.settled(&f.thread.to_string()).await;
    let b = f.task("b.py").await;
    assert_eq!(f.w.h.app.threads.recover().await.unwrap(), 0);
    f.accept(&b).await;
    assert_eq!(f.w.h.app.threads.recover().await.unwrap(), 1);
    f.w.settled(&f.thread.to_string()).await;
    assert_eq!(
        f.notifications()
            .await
            .iter()
            .map(|v| v["payload"]["items"].as_i64().unwrap())
            .collect::<Vec<_>>(),
        vec![1, 2]
    );
}

#[tokio::test]
async fn uncertain_outcomes_are_reported_without_claiming_success_or_replaying_workers() {
    let f = Fixture::new(vec![
        Reply::text("Delegated."),
        Reply::text("Inspect the uncertainty."),
    ])
    .await;
    let a = f.task("a.py").await;
    f.store
        .mark_uncertain(&a, "unknown remote outcome")
        .await
        .unwrap();
    assert_eq!(f.w.h.app.threads.recover().await.unwrap(), 1);
    f.w.settled(&f.thread.to_string()).await;
    let events = f.notifications().await;
    assert_eq!(events[0]["payload"]["outcomes"]["uncertain"], 1);
    let row=f.w.h.db.connect().await.query_one("SELECT count(*),count(*) FILTER(WHERE state='uncertain') FROM fleet_attempts WHERE item_id=$1", &[&a.item]).await.unwrap();
    assert_eq!(row.get::<_, i64>(0), 1);
    assert_eq!(row.get::<_, i64>(1), 1);
}

#[test]
fn autonomous_turn_is_projected_with_system_origin_and_its_response() {
    use hearth_control::ahp_host::project::Projector;
    use hearth_control::threads::StoredEvent;
    let mut projection = Projector::empty(Uuid::new_v4(), "Fleet", 1, "/project").unwrap();
    let events = [
        ("fleet.ready", json!({"text":"Fleet settled."})),
        ("assistant.message", json!({"text":"Reviewed."})),
        ("turn.completed", json!({})),
    ];
    let mut actions = Vec::new();
    for (i, (kind, payload)) in events.into_iter().enumerate() {
        actions.extend(
            projection
                .apply(&StoredEvent {
                    seq: i as i64 + 1,
                    machine_seq: i as i64 + 1,
                    at_unix: 1 + i as i64,
                    actor_kind: "system".into(),
                    actor_user: None,
                    kind: kind.into(),
                    payload,
                })
                .unwrap()
                .into_iter()
                .map(|a| serde_json::to_value(a.action).unwrap()),
        );
    }
    assert_eq!(actions[0]["type"], "chat/turnStarted");
    assert_eq!(
        actions[0]["message"]["origin"]["kind"],
        "systemNotification"
    );
    assert!(
        actions
            .iter()
            .any(|a| a["type"] == "chat/responsePart" && a["part"]["content"] == "Reviewed.")
    );
    assert!(actions.iter().any(|a| a["type"] == "chat/turnComplete"));
    assert_eq!(projection.no_ops, 0);
}

#[test]
fn a_message_only_a_person_wrote_is_projected_with_user_origin() {
    use hearth_control::ahp_host::project::Projector;
    use hearth_control::threads::StoredEvent;
    let origin_of = |actor_kind: &str| {
        let mut projection = Projector::empty(Uuid::new_v4(), "Child", 1, "/project").unwrap();
        let action = projection
            .apply(&StoredEvent {
                seq: 1,
                machine_seq: 1,
                at_unix: 1,
                actor_kind: actor_kind.into(),
                actor_user: Some(Uuid::new_v4()),
                kind: "user.message".into(),
                payload: json!({"text": "count again"}),
            })
            .unwrap()
            .into_iter()
            .next()
            .unwrap();
        serde_json::to_value(action.action).unwrap()["message"]["origin"]["kind"].clone()
    };
    assert_eq!(origin_of("user"), "user");
    assert_eq!(origin_of("agent"), "systemNotification");
}

#[tokio::test]
async fn a_cancelled_fleet_cannot_wake_its_coordinator() {
    let f = Fixture::new(vec![
        Reply::text("Delegated."),
        Reply::text("Must remain unused."),
    ])
    .await;
    let a = f.task("a.py").await;
    f.accept(&a).await;
    f.store.cancel(&f.who, f.run).await.unwrap();
    assert_eq!(f.w.h.app.threads.recover().await.unwrap(), 0);
    assert!(f.notifications().await.is_empty());
    assert_eq!(f.w.chat.remaining(), 1);
}
