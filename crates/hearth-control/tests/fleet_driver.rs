//! Production-driver journeys with a native-host fixture; real PostgreSQL,
//! built-in model loops, SSH and Git. This does not establish guest isolation.
mod common;
#[path = "fixtures/fleet_driver_locked_cancel.rs"]
mod locked_cancel;
#[path = "fixtures/fleet_driver_support.rs"]
mod support;
use hearth_control::fleet::heartbox::Ownership;
use hearth_control::fleet::integration::{
    CommandResult, IntegrationExecutor, IntegrationTarget, Integrator, Proposal, PublicationState,
    Verification, manifest_digest,
};
use hearth_control::threads::HomeIntegrationExecutor;
use hearth_control::{Error, Result};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;
use support::{Journey, git};
use tokio::sync::watch;
use uuid::Uuid;
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn two_builtin_workers_overlap_park_for_review_then_publish_sequentially() {
    let f = Journey::new(2, false, true).await;
    let (signal_a, cancel_a) = watch::channel(false);
    let (signal_b, cancel_b) = watch::channel(false);
    let observe = async {
        f.native.state.started(2).await;
        assert_eq!(
            f.open_tasks().await,
            2,
            "waiting workers cannot complete tasks"
        );
        assert_eq!(git(&f.canonical, &["rev-parse", "HEAD"]), f.base);
        f.native.state.release_models();
    };
    let (a, b, ()) = tokio::time::timeout(Duration::from_secs(120), async {
        tokio::join!(
            f.runtime
                .execute_attempt(f.threads.clone(), f.attempts[0].clone(), cancel_a),
            f.runtime
                .execute_attempt(f.threads.clone(), f.attempts[1].clone(), cancel_b),
            observe
        )
    })
    .await
    .expect("both production drivers terminate");
    a.unwrap();
    b.unwrap();
    drop((signal_a, signal_b));
    assert_eq!(
        f.native.state.peak_models.load(Ordering::SeqCst),
        2,
        "actual built-in model work overlapped"
    );
    for a in &f.attempts {
        f.assert_parked(a).await;
    }
    assert_eq!(f.open_tasks().await, 2, "parked proposals close no task");
    assert_eq!(git(&f.canonical, &["rev-parse", "HEAD"]), f.base);
    for a in &f.attempts {
        let approved = f.approve(a).await;
        let (signal, cancel) = watch::channel(false);
        tokio::time::timeout(
            Duration::from_secs(90),
            f.runtime
                .execute_attempt(f.threads.clone(), approved, cancel),
        )
        .await
        .expect("an approved park lands")
        .unwrap();
        drop(signal);
    }
    assert_eq!(f.open_tasks().await, 0);
    assert_eq!(
        std::fs::read_to_string(f.canonical.join("first.txt")).unwrap(),
        "first\n"
    );
    assert_eq!(
        std::fs::read_to_string(f.canonical.join("second.txt")).unwrap(),
        "second\n"
    );
    let heads = git(
        &f.canonical,
        &["rev-list", "--first-parent", "--reverse", "main"],
    );
    let heads: Vec<_> = heads.lines().collect();
    assert_eq!(
        heads.len(),
        3,
        "one verified merge per independent proposal"
    );
    let checked = std::fs::read_to_string(&f.checks).unwrap();
    assert!(
        checked.lines().last().unwrap().ends_with(":1:1"),
        "the final combined candidate was actually checked: {checked}"
    );
    let c = f.w.h.db.connect().await;
    for a in &f.attempts {
        let r=c.query_one("SELECT a.base_head,a.proposal_head,a.receipt,a.state,e.state,e.joined FROM fleet_attempts a JOIN fleet_environments e ON e.attempt_id=a.id WHERE a.id=$1",&[&a.id]).await.unwrap();
        let receipt: Value = r.get::<_, Option<Value>>(2).unwrap();
        let base: String = r.get::<_, Option<String>>(0).unwrap();
        let head: String = r.get::<_, Option<String>>(1).unwrap();
        let proposal = Proposal {
            task: Some(a.task),
            attempt: a.id,
            epoch: a.epoch,
            base,
            head,
            allowed_paths: a.paths.clone(),
        };
        assert_eq!(
            receipt["manifest_sha256"],
            manifest_digest(&proposal).unwrap()
        );
        let bytes = std::fs::read(receipt["bundle_path"].as_str().unwrap()).unwrap();
        assert_eq!(
            format!("{:x}", Sha256::digest(&bytes)),
            receipt["bundle_sha256"]
        );
        assert_eq!(
            bytes.len() as u64,
            receipt["bundle_bytes"].as_u64().unwrap()
        );
        assert!(Path::new(receipt["receipt_path"].as_str().unwrap()).is_file());
        assert_eq!(r.get::<_, String>(3), "integrated");
        assert_eq!(r.get::<_, String>(4), "destroyed");
        assert!(r.get::<_, bool>(5));
        let owner = Ownership {
            attempt: a.id,
            epoch: a.epoch,
        };
        let id = owner.attempt.to_string();
        assert!(
            !f.native.state.root.join("workers").join(&id).exists(),
            "durable artifacts survive actual fake-worker directory deletion"
        );
        let events = f.native.state.events.lock().unwrap();
        let stopped = events
            .iter()
            .position(|e| e["kind"] == "stop" && e["box"] == id)
            .unwrap();
        let live_stopped = events
            .iter()
            .enumerate()
            .position(|(i, e)| {
                i > stopped
                    && e["kind"] == "live"
                    && e["boxes"]
                        .as_array()
                        .unwrap()
                        .iter()
                        .any(|b| b["id"] == id && b["status"] == "stopped")
            })
            .unwrap();
        let destroyed = events
            .iter()
            .position(|e| e["kind"] == "destroy" && e["box"] == id)
            .unwrap();
        assert!(
            live_stopped < destroyed,
            "provider stop observation precedes deletion"
        );
        assert!(
            events.iter().enumerate().any(|(i, e)| i > destroyed
                && e["kind"] == "live"
                && !e["boxes"].as_array().unwrap().iter().any(|b| b["id"] == id)),
            "provider absence was independently observed"
        );
    }
    let published:i64=c.query_one("SELECT count(*) FROM fleet_integrations g JOIN fleet_attempts a ON a.id=g.attempt_id JOIN fleet_items i ON i.id=a.item_id WHERE i.run_id=$1 AND g.state='published'",&[&f.run]).await.unwrap().get(0);
    assert_eq!(published, 2);
    drop(c);
    f.close().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn failed_combined_verification_retains_receipt_and_never_closes_or_publishes() {
    let f = Journey::new(1, true, false).await;
    f.park(&f.attempts[0]).await;
    let approved = f.approve(&f.attempts[0]).await;
    let (signal, cancel) = watch::channel(false);
    let error = tokio::time::timeout(
        Duration::from_secs(90),
        f.runtime
            .execute_attempt(f.threads.clone(), approved, cancel),
    )
    .await
    .unwrap()
    .unwrap_err();
    assert!(error.to_string().contains("verification"), "{error}");
    drop(signal);
    assert_eq!(f.open_tasks().await, 1);
    assert_eq!(git(&f.canonical, &["rev-parse", "HEAD"]), f.base);
    assert!(!f.canonical.join("first.txt").exists());
    let c = f.w.h.db.connect().await;
    let r=c.query_one("SELECT a.receipt,e.state FROM fleet_attempts a JOIN fleet_environments e ON e.attempt_id=a.id WHERE a.id=$1",&[&f.attempts[0].id]).await.unwrap();
    let receipt: Value = r.get::<_, Option<Value>>(0).unwrap();
    assert!(Path::new(receipt["bundle_path"].as_str().unwrap()).is_file());
    assert_eq!(r.get::<_, String>(1), "destroyed");
    let n: i64 = c
        .query_one(
            "SELECT count(*) FROM fleet_integrations WHERE attempt_id=$1 AND state='published'",
            &[&f.attempts[0].id],
        )
        .await
        .unwrap()
        .get(0);
    assert_eq!(n, 0);
    drop(c);
    f.close().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn cancellation_durably_stops_builtin_work_without_admitting_a_result() {
    let f = Journey::new(1, false, true).await;
    let (signal, cancel) = watch::channel(false);
    let observe = async {
        f.native.state.started(1).await;
        assert_eq!(f.open_tasks().await, 1);
        signal.send(true).unwrap();
    };
    let (result, ()) = tokio::time::timeout(Duration::from_secs(90), async {
        tokio::join!(
            f.runtime
                .execute_attempt(f.threads.clone(), f.attempts[0].clone(), cancel),
            observe
        )
    })
    .await
    .unwrap();
    assert!(result.is_err());
    f.native.state.release_models();
    tokio::time::timeout(Duration::from_secs(10), f.threads.idle_for_tests())
        .await
        .unwrap();
    let c = f.w.h.db.connect().await;
    let n:i64=c.query_one("SELECT count(*) FROM thread_events WHERE thread_id=$1 AND kind='turn.cancel_requested'",&[&f.attempts[0].id]).await.unwrap().get(0);
    assert_eq!(n, 1, "the worker stop request is durable");
    let receipt: Option<Value> = c
        .query_one(
            "SELECT receipt FROM fleet_attempts WHERE id=$1",
            &[&f.attempts[0].id],
        )
        .await
        .unwrap()
        .get(0);
    assert!(receipt.is_none());
    drop(c);
    assert_eq!(f.open_tasks().await, 1);
    assert_eq!(git(&f.canonical, &["rev-parse", "HEAD"]), f.base);
    assert!(!f.canonical.join("first.txt").exists());
    assert!(
        !f.native
            .state
            .events
            .lock()
            .unwrap()
            .iter()
            .any(|e| e["kind"] == "destroy")
    );
    drop(signal);
    f.close().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn cancellation_after_native_create_never_starts_worker_and_reconciles_stopped() {
    let f = Journey::new(1, false, true).await;
    let attempt = &f.attempts[0];
    let resource = attempt.id.to_string();
    let (signal, cancel) = watch::channel(false);
    *f.native.state.cancel_after_create.lock().unwrap() = Some(signal.clone());
    let error = tokio::time::timeout(
        Duration::from_secs(60),
        f.runtime
            .execute_attempt(f.threads.clone(), attempt.clone(), cancel),
    )
    .await
    .expect("production driver joins after cancellation at native create")
    .expect_err("cancellation after create refuses native start");
    assert!(error.to_string().contains("cancellation"), "{error}");
    assert!(*signal.borrow());
    let worker = f.native.state.root.join("workers").join(&resource);
    assert!(worker.is_dir(), "created stopped worker is retained");
    assert!(
        !worker.join("repo/.git").exists(),
        "worker initialization never ran"
    );
    assert_eq!(f.native.state.peak_models.load(Ordering::SeqCst), 0);
    {
        let events = f.native.state.events.lock().unwrap();
        assert_eq!(events.iter().filter(|e| e["kind"] == "created").count(), 1);
        assert!(
            !events
                .iter()
                .any(|e| matches!(e["kind"].as_str(), Some("start" | "stop" | "destroy"))),
            "a create cancellation has no later native mutation"
        );
        assert!(events.iter().any(|e| {
            e["kind"] == "live"
                && e["boxes"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .any(|b| b["id"] == resource && b["status"] == "stopped")
        }));
    }
    let c = f.w.h.db.connect().await;
    let row = c.query_one("SELECT a.worker_thread,a.receipt,e.state,e.resource_id,e.job_id FROM fleet_attempts a JOIN fleet_environments e ON e.attempt_id=a.id WHERE a.id=$1", &[&attempt.id]).await.unwrap();
    assert!(
        row.get::<_, Option<Uuid>>(0).is_none(),
        "no model worker was admitted"
    );
    assert!(row.get::<_, Option<Value>>(1).is_none());
    assert_eq!(row.get::<_, String>(2), "creating");
    assert!(row.get::<_, Option<String>>(3).is_none());
    assert_eq!(
        row.get::<_, Option<String>>(4).as_deref(),
        Some(resource.as_str())
    );
    let start_intents: i64 = c.query_one("SELECT count(*) FROM fleet_events WHERE attempt_id=$1 AND kind='environment.start.intent'", &[&attempt.id]).await.unwrap().get(0);
    assert_eq!(
        start_intents, 0,
        "start intent follows the cancellation fence"
    );
    drop(c);
    f.runtime
        .store
        .mark_uncertain(
            attempt,
            "cancelled after native create; observe exact resource before recovery",
        )
        .await
        .unwrap();
    let env = f
        .runtime
        .store
        .recoverable_environments()
        .await
        .unwrap()
        .into_iter()
        .find(|env| env.attempt.id == attempt.id)
        .expect("created native ownership remains recoverable");
    f.runtime
        .reconcile_environment(&f.threads, &env)
        .await
        .unwrap();
    let c = f.w.h.db.connect().await;
    let row = c.query_one("SELECT a.state,a.receipt,e.state,e.joined,e.resource_id FROM fleet_attempts a JOIN fleet_environments e ON e.attempt_id=a.id WHERE a.id=$1", &[&attempt.id]).await.unwrap();
    assert_eq!(row.get::<_, String>(0), "uncertain");
    assert!(row.get::<_, Option<Value>>(1).is_none());
    assert_eq!(row.get::<_, String>(2), "stopped");
    assert!(
        row.get::<_, bool>(3),
        "live stopped observation establishes joined recovery state"
    );
    assert_eq!(
        row.get::<_, Option<String>>(4).as_deref(),
        Some(resource.as_str())
    );
    assert!(
        worker.is_dir(),
        "reconciliation retains uncollected stopped storage"
    );
    assert!(
        !f.native
            .state
            .events
            .lock()
            .unwrap()
            .iter()
            .any(|e| matches!(e["kind"].as_str(), Some("start" | "stop" | "destroy")))
    );
    assert_eq!(f.open_tasks().await, 1);
    assert_eq!(git(&f.canonical, &["rev-parse", "HEAD"]), f.base);
    drop(c);
    drop(signal);
    f.close().await;
}

struct LostHomeReply {
    inner: HomeIntegrationExecutor,
    canonical: PathBuf,
    lose: AtomicBool,
}
#[async_trait::async_trait]
impl IntegrationExecutor for LostHomeReply {
    async fn execute(&self, script: &str, timeout: Duration) -> Result<CommandResult> {
        let before = git(&self.canonical, &["rev-parse", "HEAD"]);
        let out = self.inner.execute(script, timeout).await?;
        let after = git(&self.canonical, &["rev-parse", "HEAD"]);
        if before != after && self.lose.swap(false, Ordering::SeqCst) {
            return Err(Error::Host(
                "fixture lost the home publication reply".into(),
            ));
        }
        Ok(out)
    }
}
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn lost_home_publication_reply_is_reconciled_without_repeating_the_merge() {
    let f = Journey::new(1, false, false).await;
    let a = &f.attempts[0];
    let c = f.w.h.db.connect().await;
    let machine: Uuid = c
        .query_one("SELECT machine_id FROM fleet_runs WHERE id=$1", &[&f.run])
        .await
        .unwrap()
        .get(0);
    let coordinator: Uuid = c
        .query_one("SELECT coordinator FROM fleet_runs WHERE id=$1", &[&f.run])
        .await
        .unwrap()
        .get(0);
    drop(c);
    f.runtime
        .store
        .reserve_environment(
            a,
            "heartbox",
            &Ownership {
                attempt: a.id,
                epoch: a.epoch,
            }
            .name(),
        )
        .await
        .unwrap();
    let project = f
        .runtime
        .project(machine, f.canonical.to_str().unwrap())
        .unwrap();
    f.runtime
        .store
        .bind_environment(a, &f.runtime.environment_binding(project))
        .await
        .unwrap();
    f.runtime
        .store
        .environment_ready(a, &a.id.to_string(), &a.id.to_string(), &f.base)
        .await
        .unwrap();
    let branch = f.w.sshd.dir.0.join("lost-reply-proposal");
    git(
        &f.canonical,
        &[
            "worktree",
            "add",
            "-b",
            "lost-reply-worker",
            branch.to_str().unwrap(),
            &f.base,
        ],
    );
    std::fs::write(branch.join("first.txt"), "first\n").unwrap();
    git(&branch, &["add", "first.txt"]);
    git(&branch, &["commit", "-m", "worker result"]);
    let head = git(&branch, &["rev-parse", "HEAD"]);
    let bundle = f.w.sshd.dir.0.join("lost-reply.bundle");
    git(
        &branch,
        &["bundle", "create", bundle.to_str().unwrap(), "HEAD"],
    );
    let digest = format!("{:x}", Sha256::digest(std::fs::read(&bundle).unwrap()));
    let proposal = Proposal {
        task: Some(a.task),
        attempt: a.id,
        epoch: a.epoch,
        base: f.base.clone(),
        head,
        allowed_paths: a.paths.clone(),
    };
    let integrator = Integrator::new(
        LostHomeReply {
            inner: HomeIntegrationExecutor::new(f.threads.clone(), coordinator),
            canonical: f.canonical.clone(),
            lose: AtomicBool::new(true),
        },
        IntegrationTarget {
            repository: f.canonical.display().to_string(),
            target_ref: "refs/heads/main".into(),
            artifact_root: project.artifact_root.clone(),
            author_name: "Fixture".into(),
            author_email: "fixture@example.invalid".into(),
        },
    )
    .unwrap();
    let receipt = integrator
        .receive_bundle(&proposal, bundle.to_str().unwrap(), &digest)
        .await
        .unwrap();
    f.runtime
        .store
        .submit(a, &proposal, &receipt)
        .await
        .unwrap();
    let candidate = integrator
        .prepare(&proposal, &receipt, a.epoch)
        .await
        .unwrap();
    f.runtime
        .store
        .prepare_integration(a, candidate.parent())
        .await
        .unwrap();
    let checked = integrator
        .verify(
            candidate,
            &Verification {
                script: "test -f first.txt".into(),
                timeout_secs: 30,
            },
        )
        .await
        .unwrap();
    f.runtime.store.verified(a,checked.candidate().commit(),json!({"status":0,"verification_sha256":checked.verification_sha256(),"log_sha256":checked.log_sha256()})).await.unwrap();
    assert!(
        integrator
            .publish(&checked, a.epoch)
            .await
            .unwrap_err()
            .to_string()
            .contains("lost")
    );
    assert_eq!(
        f.open_tasks().await,
        1,
        "lost RPC acknowledgement alone does not complete work"
    );
    let observed = integrator.reconcile(checked.candidate()).await.unwrap();
    assert_eq!(observed.state, PublicationState::AlreadyPublished);
    assert_eq!(observed.observed_target, checked.candidate().commit());
    f.runtime
        .store
        .published(a, &observed.observed_target)
        .await
        .unwrap();
    assert_eq!(f.open_tasks().await, 0);
    assert_eq!(
        git(
            &f.canonical,
            &["rev-list", "--count", "--first-parent", "main"]
        ),
        "2"
    );
    f.close().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn model_fixture_exposes_no_sandbox_management_http_api() {
    let f = Journey::new(1, false, false).await;
    let http = reqwest::Client::new();
    for path in ["/props", "/api/ps"] {
        let response = http
            .get(format!("{}{path}", f.native.url))
            .send()
            .await
            .unwrap();
        assert_eq!(
            response.status(),
            reqwest::StatusCode::NOT_FOUND,
            "optional model discovery is absent"
        );
    }
    let response = http
        .get(format!("{}/api/v1/boxes", f.native.url))
        .send()
        .await
        .unwrap();
    assert_eq!(
        response.status(),
        reqwest::StatusCode::NOT_FOUND,
        "native lifecycle is an attached host seam, not an HTTP sandbox service"
    );
    f.close().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn due_owner_retention_preserves_home_diagnostics_before_discarding_uncollected_worker() {
    use hearth_control::principal::Principal;
    let f = Journey::new(1, false, true).await;
    let a = &f.attempts[0];
    let (signal, cancel) = watch::channel(false);
    let observe = async {
        let observed = f.native.state.wait_started(1).await;
        // A failed observer must still join the driver so its returned error
        // appears beside the model-wait diagnostic instead of being dropped.
        signal.send_replace(true);
        observed
    };
    let (result, observed) = tokio::time::timeout(Duration::from_secs(90), async {
        tokio::join!(
            f.runtime
                .execute_attempt(f.threads.clone(), a.clone(), cancel),
            observe
        )
    })
    .await
    .expect("cancelled production driver returns");
    assert!(
        observed.is_ok(),
        "worker model wait: {observed:?}; production driver result: {result:?}"
    );
    assert!(result.is_err());
    f.native.state.release_models();
    tokio::time::timeout(Duration::from_secs(10), f.threads.idle_for_tests())
        .await
        .expect("cancelled worker model loop joined");
    f.runtime
        .store
        .mark_uncertain(a, "uncollected worker awaits an owner retention decision")
        .await
        .unwrap();
    let mut env = f
        .runtime
        .store
        .recoverable_environments()
        .await
        .unwrap()
        .into_iter()
        .find(|env| env.attempt.id == a.id)
        .expect("owned interrupted environment is recoverable");
    let resource = env
        .resource_id
        .clone()
        .expect("production driver recorded real fixture resource");
    let worker = f.native.state.root.join("workers").join(&resource);
    assert!(worker.is_dir());
    f.runtime
        .reconcile_environment(&f.threads, &env)
        .await
        .unwrap();
    let c = f.w.h.db.connect().await;
    let row=c.query_one("SELECT e.state,e.joined,a.receipt,r.started_by,r.coordinator,r.machine_id FROM fleet_environments e JOIN fleet_attempts a ON a.id=e.attempt_id JOIN fleet_items i ON i.id=a.item_id JOIN fleet_runs r ON r.id=i.run_id WHERE a.id=$1",&[&a.id]).await.unwrap();
    env.state = row.get(0);
    env.joined = row.get(1);
    assert_eq!(env.state, "stopped");
    assert!(env.joined);
    assert!(row.get::<_, Option<Value>>(2).is_none());
    let owner = Principal::User {
        id: row.get(3),
        instance_admin: false,
        via: hearth_control::principal::Via::Internal,
    };
    let coordinator: Uuid = row.get(4);
    let machine: Uuid = row.get(5);
    drop(c);
    std::fs::write(
        worker.join("uncollected.txt"),
        "private uncollected worker change\n",
    )
    .unwrap();
    assert!(
        f.runtime
            .store
            .authorize_retention(&owner, f.run, a.id, &resource, 1, false)
            .await
            .is_err(),
        "discard requires explicit initiating-owner acknowledgement"
    );
    f.runtime
        .reconcile_environment(&f.threads, &env)
        .await
        .unwrap();
    assert!(
        worker.is_dir(),
        "stopping alone cannot delete uncollected work"
    );
    assert!(
        !f.native
            .state
            .events
            .lock()
            .unwrap()
            .iter()
            .any(|event| event["kind"] == "destroy")
    );
    let retained = f
        .runtime
        .store
        .authorize_retention(&owner, f.run, a.id, &resource, 1, true)
        .await
        .unwrap();
    assert!(f.runtime.store.due_retention(a).await.unwrap().is_none());
    f.runtime
        .reconcile_environment(&f.threads, &env)
        .await
        .unwrap();
    assert!(
        worker.join("uncollected.txt").is_file(),
        "consent does not shorten its retention window"
    );
    assert!(
        !f.native
            .state
            .events
            .lock()
            .unwrap()
            .iter()
            .any(|event| event["kind"] == "destroy")
    );
    let retained = advance_retention_clock(&f, retained).await;
    let due = f
        .runtime
        .store
        .recoverable_environments()
        .await
        .unwrap()
        .into_iter()
        .find(|env| env.attempt.id == a.id)
        .expect("due consent admits fixed diagnostic cleanup");
    let c = f.w.h.db.connect().await;
    let before: i64 = c
        .query_one(
            "SELECT count(*) FROM ssh_certificates WHERE key_id LIKE $1",
            &[&format!("%thread={coordinator}%")],
        )
        .await
        .unwrap()
        .get(0);
    drop(c);
    f.runtime
        .reconcile_environment(&f.threads, &due)
        .await
        .unwrap();
    let c = f.w.h.db.connect().await;
    let row=c.query_one("SELECT e.state,e.joined,a.receipt,a.state,d.receipt,t.status FROM fleet_environments e JOIN fleet_attempts a ON a.id=e.attempt_id JOIN fleet_items i ON i.id=a.item_id JOIN machine_tasks t ON t.id=i.task_id JOIN fleet_diagnostic_retention d ON d.attempt_id=a.id WHERE a.id=$1",&[&a.id]).await.unwrap();
    assert_eq!(row.get::<_, String>(0), "destroyed");
    assert!(row.get::<_, bool>(1));
    assert!(
        row.get::<_, Option<Value>>(2).is_none(),
        "retirement metadata is not a recovered proposal"
    );
    assert_eq!(row.get::<_, String>(3), "uncertain");
    assert_eq!(
        row.get::<_, String>(5),
        "open",
        "discard cannot become task success"
    );
    let receipt: Value = row
        .get::<_, Option<Value>>(4)
        .expect("durable home metadata receipt was committed");
    let after: i64 = c
        .query_one(
            "SELECT count(*) FROM ssh_certificates WHERE key_id LIKE $1",
            &[&format!("%thread={coordinator}%")],
        )
        .await
        .unwrap()
        .get(0);
    assert!(
        after >= before + 2,
        "diagnostic staging/publication use fresh admitted home SSH sessions"
    );
    let kinds: Vec<String> = c
        .query(
            "SELECT kind FROM fleet_events WHERE attempt_id=$1 ORDER BY id",
            &[&a.id],
        )
        .await
        .unwrap()
        .iter()
        .map(|row| row.get(0))
        .collect();
    let receipt_at = kinds
        .iter()
        .position(|kind| kind == "diagnostic.receipt")
        .unwrap();
    let destroy_at = kinds
        .iter()
        .position(|kind| kind == "environment.destroy.intent")
        .unwrap();
    assert!(
        receipt_at < destroy_at,
        "durable diagnostic evidence precedes destruction intent"
    );
    assert!(
        !worker.exists(),
        "authorized provider destruction removes only the owned worker"
    );
    let diagnostic = Path::new(receipt["path"].as_str().unwrap());
    let project = f
        .runtime
        .project(machine, f.canonical.to_str().unwrap())
        .unwrap();
    assert!(diagnostic.starts_with(&project.artifact_root));
    let bytes = std::fs::read(diagnostic).expect("diagnostics survive worker deletion");
    assert_eq!(bytes, serde_json::to_vec(&retained.manifest).unwrap());
    assert_eq!(receipt["sha256"], format!("{:x}", Sha256::digest(&bytes)));
    assert!(
        !String::from_utf8(bytes)
            .unwrap()
            .contains("private uncollected worker change"),
        "consented metadata retention does not claim to archive uncollected files"
    );
    assert_eq!(git(&f.canonical, &["rev-parse", "HEAD"]), f.base);
    assert_eq!(f.open_tasks().await, 1);
    let destroyed: Vec<Value> = f
        .native
        .state
        .events
        .lock()
        .unwrap()
        .iter()
        .filter(|event| event["kind"] == "destroy")
        .cloned()
        .collect();
    assert_eq!(destroyed.len(), 1);
    assert_eq!(destroyed[0]["box"], resource);
    assert_eq!(destroyed[0]["receipt"], false);
    assert_eq!(destroyed[0]["diagnostic_receipt"], true);
    assert_eq!(destroyed[0]["retention_due"], true);
    drop(c);
    drop(signal);
    f.close().await;
}

/// Test-only time travel. The constraint trigger is restored before commit;
/// any assertion failure rolls its temporary disable back with the transaction.
async fn advance_retention_clock(
    f: &Journey,
    mut retained: hearth_control::fleet::retention::RetainedDiagnostic,
) -> hearth_control::fleet::retention::RetainedDiagnostic {
    let mut c = f.w.h.db.connect().await;
    let tx = c.transaction().await.unwrap();
    tx.batch_execute(
        "ALTER TABLE fleet_diagnostic_retention DISABLE TRIGGER fleet_retention_rules",
    )
    .await
    .unwrap();
    retained.delete_after=tx.query_one("SELECT to_jsonb(TIMESTAMPTZ '2000-01-01 00:00:00+00'+make_interval(hours=>$1::integer))#>>'{}'",&[&retained.retain_hours]).await.unwrap().get(0);
    retained.manifest["delete_after"] = json!(retained.delete_after);
    let hash = format!(
        "{:x}",
        Sha256::digest(serde_json::to_vec(&retained.manifest).unwrap())
    );
    tx.execute("UPDATE fleet_diagnostic_retention SET authorized_at=TIMESTAMPTZ '2000-01-01 00:00:00+00',delete_after=TIMESTAMPTZ '2000-01-01 00:00:00+00'+make_interval(hours=>retain_hours),manifest=$2,manifest_sha256=$3 WHERE attempt_id=$1",&[&retained.attempt_id,&retained.manifest,&hash]).await.unwrap();
    tx.batch_execute("ALTER TABLE fleet_diagnostic_retention ENABLE TRIGGER fleet_retention_rules")
        .await
        .unwrap();
    tx.commit().await.unwrap();
    let enabled:String=c.query_one("SELECT tgenabled::text FROM pg_trigger WHERE tgrelid='fleet_diagnostic_retention'::regclass AND tgname='fleet_retention_rules'",&[]).await.unwrap().get(0);
    assert_eq!(
        enabled, "O",
        "production retention trigger was restored before lifecycle actions"
    );
    retained
}
