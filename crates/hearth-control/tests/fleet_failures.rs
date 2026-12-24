//! Known failures release ownership; unknown external effects retain it.
use crate::common;
use common::TestDb;
use hearth_control::fleet::integration::{
    ArtifactReceipt, CommandResult, IntegrationExecutor, IntegrationTarget, Integrator, Proposal,
    RejectedCandidate, Verification, VerificationOutcome, manifest_digest,
};
use hearth_control::fleet::store::{Attempt, FleetStore, NewFleet};
use hearth_control::principal::Principal;
use hearth_control::tasks::{self, Actor, NewTask, Scope};
use hearth_control::{Error, Result};
use serde_json::json;
use sha2::{Digest, Sha256};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;
use uuid::Uuid;
struct DbFixture {
    db: TestDb,
    store: FleetStore,
    who: Principal,
    scope: Scope,
    run: Uuid,
}
impl DbFixture {
    async fn new() -> Self {
        let db = TestDb::new().await;
        let c = db.connect().await;
        let (user, team, machine, host, thread) = (
            Uuid::new_v4(),
            Uuid::new_v4(),
            Uuid::new_v4(),
            Uuid::new_v4(),
            Uuid::new_v4(),
        );
        c.execute(
            "INSERT INTO users(id,oidc_issuer,oidc_subject) VALUES($1,'fixture','owner')",
            &[&user],
        )
        .await
        .unwrap();
        c.execute(
            "INSERT INTO teams(id,slug,name) VALUES($1,'fleet','Fleet')",
            &[&team],
        )
        .await
        .unwrap();
        c.execute(
            "INSERT INTO team_members(team_id,user_id,role) VALUES($1,$2,'owner')",
            &[&team, &user],
        )
        .await
        .unwrap();
        c.execute("INSERT INTO hosts(id,name,ssh_user,ssh_address,ssh_port,ssh_host_key,region,arch) VALUES($1,'fixture','root','127.0.0.1',22,'fixture','local','aarch64')", &[&host]).await.unwrap();
        c.execute("INSERT INTO machines(id,team_id,name,host_id,host_machine_name,image,vcpus,mem_mib,state) VALUES($1,$2,'dev',$3,'m-000000000001','fixture',1,128,'stopped')", &[&machine,&team,&host]).await.unwrap();
        c.execute(
            "INSERT INTO machine_grants(machine_id,user_id,role) VALUES($1,$2,'owner')",
            &[&machine, &user],
        )
        .await
        .unwrap();
        c.execute("INSERT INTO threads(id,team_id,machine_id,started_by,title,model,profile_digest,workdir) VALUES($1,$2,$3,$4,'Coordinate','fixture','fixture','/home/owner/repo')", &[&thread,&team,&machine,&user]).await.unwrap();
        let who = Principal::User {
            id: user,
            instance_admin: false,
            via: hearth_control::principal::Via::Internal,
        };
        let store = FleetStore::new(db.pool.clone());
        let run = store
            .create(
                &who,
                NewFleet {
                    coordinator: thread,
                    repo: "/home/owner/repo".into(),
                    target_ref: "refs/heads/main".into(),
                    verify: vec!["test -f base.txt".into()],
                    max_parallel: 2,
                    max_attempts: 2,
                    timeout_secs: 60,
                },
            )
            .await
            .unwrap();
        drop(c);
        Self {
            db,
            store,
            who,
            scope: Scope { machine, team },
            run,
        }
    }
    async fn task(&self, title: &str, paths: &[&str], blocked: &[i64]) -> i64 {
        let mut c = self.db.pool.get().await.unwrap();
        let tx = c.transaction().await.unwrap();
        let id = tasks::add(
            &tx,
            self.scope,
            Actor::Person(self.who.user_id().unwrap()),
            NewTask {
                title,
                detail: "",
                blocked_by: blocked,
                parent: None,
            },
        )
        .await
        .unwrap();
        tx.commit().await.unwrap();
        self.store
            .enqueue(
                &self.who,
                self.run,
                id,
                paths.iter().map(|s| s.to_string()).collect(),
            )
            .await
            .unwrap();
        id
    }
    async fn claim(&self) -> Attempt {
        self.store
            .claim_next(self.run, Uuid::new_v4(), 30)
            .await
            .unwrap()
            .expect("ready attempt")
    }
    async fn submit(&self, a: &Attempt) {
        self.store
            .reserve_environment(a, "heartbox", &format!("worker-{}", a.id))
            .await
            .unwrap();
        self.store
            .environment_ready(a, "job", "box", &"a".repeat(40))
            .await
            .unwrap();
        let (proposal, receipt) = receipt_for(a);
        self.store.submit(a, &proposal, &receipt).await.unwrap();
    }
}
struct Shell;
#[async_trait::async_trait]
impl IntegrationExecutor for Shell {
    async fn execute(&self, script: &str, timeout: Duration) -> Result<CommandResult> {
        let mut command = tokio::process::Command::new("bash");
        command.arg("-c").arg(script).kill_on_drop(true);
        let output = tokio::time::timeout(timeout, command.output())
            .await
            .map_err(|_| Error::Host("test command timed out".into()))??;
        if !output.status.success() {
            eprintln!(
                "fixture integration command failed: status={:?} stderr={}",
                output.status.code(),
                String::from_utf8_lossy(&output.stderr)
            );
        }
        Ok(CommandResult {
            status: output.status.code(),
            stdout: output.stdout,
            stderr: output.stderr,
        })
    }
}

struct GitFixture {
    root: PathBuf,
    repo: PathBuf,
    base: String,
}
impl GitFixture {
    fn new() -> Self {
        let root = std::env::temp_dir().join(format!("hearth-fleet-git-{}", Uuid::new_v4()));
        let repo = root.join("home");
        std::fs::create_dir_all(&repo).unwrap();
        git(&repo, &["init", "--template=", "-b", "main"]);
        git(&repo, &["config", "user.name", "Hearth Test"]);
        git(
            &repo,
            &["config", "user.email", "hearth-test@example.invalid"],
        );
        std::fs::write(repo.join("shared"), "base\n").unwrap();
        git(&repo, &["add", "shared"]);
        git(&repo, &["commit", "-m", "base"]);
        let base = git(&repo, &["rev-parse", "HEAD"]);
        Self { root, repo, base }
    }
    fn integration(&self) -> Integrator<Shell> {
        Integrator::new(
            Shell,
            IntegrationTarget {
                repository: self.repo.to_string_lossy().into_owned(),
                target_ref: "refs/heads/main".into(),
                artifact_root: self.root.join("artifacts").to_string_lossy().into_owned(),
                author_name: "Hearth Test".into(),
                author_email: "hearth-test@example.invalid".into(),
            },
        )
        .unwrap()
    }
    fn proposal(&self, path: &str, content: &str) -> (Proposal, PathBuf, String) {
        let id = Uuid::new_v4();
        let branch = format!("worker-{id}");
        let checkout = self.root.join(&branch);
        git(
            &self.repo,
            &[
                "worktree",
                "add",
                "-b",
                &branch,
                checkout.to_str().unwrap(),
                &self.base,
            ],
        );
        if let Some(parent) = checkout.join(path).parent() {
            std::fs::create_dir_all(parent).unwrap();
        }
        std::fs::write(checkout.join(path), content).unwrap();
        git(&checkout, &["add", "--", path]);
        git(&checkout, &["commit", "-m", "worker result"]);
        let head = git(&checkout, &["rev-parse", "HEAD"]);
        let bundle = self.root.join(format!("{id}.bundle"));
        git(
            &checkout,
            &["bundle", "create", bundle.to_str().unwrap(), &branch],
        );
        let digest = format!("{:x}", Sha256::digest(std::fs::read(&bundle).unwrap()));
        (
            Proposal {
                task: Some(1),
                attempt: id,
                epoch: 1,
                base: self.base.clone(),
                head,
                allowed_paths: vec![path.into()],
            },
            bundle,
            digest,
        )
    }
}
impl Drop for GitFixture {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.root);
    }
}
fn git(repo: &Path, args: &[&str]) -> String {
    let output = Command::new("git")
        .arg("-C")
        .arg(repo)
        .args(args)
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8(output.stdout).unwrap().trim().into()
}
fn receipt_for(a: &Attempt) -> (Proposal, ArtifactReceipt) {
    let proposal = Proposal {
        task: Some(a.task),
        attempt: a.id,
        epoch: a.epoch,
        base: "a".repeat(40),
        head: "b".repeat(40),
        allowed_paths: a.paths.clone(),
    };
    let receipt = ArtifactReceipt {
        attempt: a.id,
        epoch: a.epoch,
        manifest_sha256: manifest_digest(&proposal).unwrap(),
        bundle_sha256: "a".repeat(64),
        bundle_bytes: 42,
        bundle_path: "/durable/proposal.bundle".into(),
        receipt_path: "/durable/receipt.json".into(),
    };
    (proposal, receipt)
}

async fn states(f: &DbFixture, a: &Attempt) -> (String, String, String) {
    let c = f.db.connect().await;
    let r=c.query_one("SELECT a.state,i.state,t.status FROM fleet_attempts a JOIN fleet_items i ON i.id=a.item_id JOIN machine_tasks t ON t.id=i.task_id WHERE a.id=$1", &[&a.id]).await.unwrap();
    (r.get(0), r.get(1), r.get(2))
}
#[tokio::test]
async fn preflight_rejection_releases_scope_and_keeps_task_open() {
    let f = DbFixture::new().await;
    f.task("bad configuration", &["src"], &[]).await;
    let a = f.claim().await;
    let next = f.task("independent retry is explicit", &["src"], &[]).await;
    assert!(
        f.store
            .claim_next(f.run, Uuid::new_v4(), 30)
            .await
            .unwrap()
            .is_none()
    );
    f.store
        .fail_preflight(&a, &"x".repeat(4000))
        .await
        .expect("known preflight failure settles");
    assert_eq!(
        states(&f, &a).await,
        ("failed".into(), "failed".into(), "open".into())
    );
    assert_eq!(f.claim().await.task, next);
    let c = f.db.connect().await;
    let r=c.query_one("SELECT length(error),(SELECT count(*) FROM fleet_events WHERE attempt_id=$1 AND kind='attempt.preflight_failed') FROM fleet_attempts WHERE id=$1", &[&a.id]).await.unwrap();
    assert!(r.get::<_, i32>(0) <= 2000);
    assert_eq!(r.get::<_, i64>(1), 1, "durable audit is part of settlement");
}
#[tokio::test]
async fn preflight_rejection_refuses_reserved_or_worker_bound_attempts() {
    let f = DbFixture::new().await;
    f.task("creation may be lost", &["one"], &[]).await;
    let a = f.claim().await;
    f.store
        .reserve_environment(&a, "heartbox", "owned-name")
        .await
        .unwrap();
    assert!(
        f.store
            .fail_preflight(&a, "lost create reply")
            .await
            .is_err()
    );
    assert_eq!(states(&f, &a).await.0, "provisioning");
    f.task("worker already bound", &["two"], &[]).await;
    let b = f.claim().await;
    let c = f.db.connect().await;
    c.execute("UPDATE fleet_attempts SET worker_thread=(SELECT coordinator FROM fleet_runs WHERE id=$2) WHERE id=$1", &[&b.id,&b.run]).await.unwrap();
    assert!(f.store.fail_preflight(&b, "too late").await.is_err());
    assert_eq!(states(&f, &b).await.0, "provisioning");
}
#[tokio::test]
async fn preflight_rejection_refuses_stale_epoch() {
    let f = DbFixture::new().await;
    f.task("current", &["one"], &[]).await;
    let a = f.claim().await;
    let mut stale = a.clone();
    stale.epoch += 1;
    assert!(f.store.fail_preflight(&stale, "old holder").await.is_err());
    assert_eq!(states(&f, &a).await.0, "provisioning");
}
async fn rejected(g: &GitFixture, a: &Attempt) -> (ArtifactReceipt, RejectedCandidate) {
    let (mut p, bundle, digest) = g.proposal(&a.paths[0], "proposal\n");
    p.task = Some(a.task);
    p.attempt = a.id;
    p.epoch = a.epoch;
    p.allowed_paths = a.paths.clone();
    let integrator = g.integration();
    let receipt = integrator
        .receive_bundle(&p, bundle.to_str().unwrap(), &digest)
        .await
        .unwrap();
    let candidate = integrator.prepare(&p, &receipt, a.epoch).await.unwrap();
    let outcome = integrator
        .verify_outcome(
            candidate,
            &Verification {
                script: "printf 'check failed\n'; exit 7".into(),
                timeout_secs: 30,
            },
        )
        .await
        .expect("completed check failure has a typed outcome");
    let VerificationOutcome::Rejected(rejected) = outcome else {
        panic!("failing check cannot verify")
    };
    (receipt, rejected)
}
#[tokio::test]
async fn verification_rejection_releases_integration_barrier_after_durable_join() {
    let f = DbFixture::new().await;
    let g = GitFixture::new();
    f.task("rejected", &["one"], &[]).await;
    let a = f.claim().await;
    let (receipt, rejected) = rejected(&g, &a).await;
    f.store
        .reserve_environment(&a, "heartbox", "owned")
        .await
        .unwrap();
    f.store
        .environment_ready(&a, "job", "box", &g.base)
        .await
        .unwrap();
    f.store
        .submit(&a, rejected.candidate().proposal(), &receipt)
        .await
        .unwrap();
    let op = f
        .store
        .prepare_integration(&a, rejected.candidate().parent())
        .await
        .unwrap();
    assert!(
        f.store.fail_verification(&a, op, &rejected).await.is_err(),
        "unjoined worker retains ownership"
    );
    f.store.observe_stopped(&a, "box").await.unwrap();
    assert!(
        f.store
            .fail_verification(&a, Uuid::new_v4(), &rejected)
            .await
            .is_err(),
        "operation identity must match"
    );
    f.store
        .fail_verification(&a, op, &rejected)
        .await
        .expect("proven rejection settles atomically");
    assert_eq!(
        states(&f, &a).await,
        ("failed".into(), "failed".into(), "open".into())
    );
    let c = f.db.connect().await;
    let r = c
        .query_one(
            "SELECT state,verification->>'status' FROM fleet_integrations WHERE id=$1",
            &[&op],
        )
        .await
        .unwrap();
    assert_eq!(r.get::<_, String>(0), "failed");
    assert_eq!(r.get::<_, String>(1), "52");
    f.task("next proposal", &["two"], &[]).await;
    let b = f.claim().await;
    f.submit(&b).await;
    f.store
        .prepare_integration(&b, &"a".repeat(40))
        .await
        .expect("a failed check must not block unrelated proposals");
}
#[tokio::test]
async fn typed_verification_retains_success_and_failure_evidence() {
    let g = GitFixture::new();
    let (p, bundle, digest) = g.proposal("one", "result\n");
    let i = g.integration();
    let receipt = i
        .receive_bundle(&p, bundle.to_str().unwrap(), &digest)
        .await
        .unwrap();
    let candidate = i.prepare(&p, &receipt, 1).await.unwrap();
    let outcome = i
        .verify_outcome(
            candidate.clone(),
            &Verification {
                script: "test -f one".into(),
                timeout_secs: 30,
            },
        )
        .await
        .unwrap();
    let VerificationOutcome::Verified(ok) = outcome else {
        panic!("successful check must verify")
    };
    assert!(Path::new(ok.log_path()).is_file());
    let outcome = i
        .verify_outcome(
            candidate,
            &Verification {
                script: "exit 7".into(),
                timeout_secs: 30,
            },
        )
        .await
        .unwrap();
    let VerificationOutcome::Rejected(no) = outcome else {
        panic!("failing check must reject")
    };
    assert!(Path::new(no.log_path()).is_file());
    assert_eq!(no.candidate().commit(), ok.candidate().commit());
    assert_ne!(no.verification_sha256(), ok.verification_sha256());
    assert_eq!(
        git(&g.repo, &["rev-parse", "refs/heads/main"]),
        g.base,
        "verification publishes nothing"
    );
}

#[tokio::test]
async fn preflight_rejection_refuses_retained_installation_binding() {
    let f = DbFixture::new().await;
    f.task("bound installation", &["one"], &[]).await;
    let a = f.claim().await;
    let c = f.db.connect().await;
    c.execute("INSERT INTO fleet_events(run_id,attempt_id,kind,detail) VALUES($1,$2,'environment.binding',$3)", &[&a.run,&a.id,&json!({"sha256":"a".repeat(64)})]).await.unwrap();
    assert!(
        f.store
            .fail_preflight(&a, "binding already recorded")
            .await
            .is_err()
    );
    assert_eq!(states(&f, &a).await.0, "provisioning");
}
struct Reply {
    status: Option<i32>,
    oversized: bool,
    transport_error: bool,
}
#[async_trait::async_trait]
impl IntegrationExecutor for Reply {
    async fn execute(&self, _: &str, _: Duration) -> Result<CommandResult> {
        if self.transport_error {
            return Err(Error::Host("external reply lost".into()));
        }
        Ok(CommandResult {
            status: self.status,
            stdout: vec![],
            stderr: if self.oversized {
                vec![b'x'; 1_048_577]
            } else {
                vec![]
            },
        })
    }
}
#[tokio::test]
async fn verification_unknown_transport_and_other_wrapper_exits_remain_errors() {
    let g = GitFixture::new();
    let (p, bundle, digest) = g.proposal("one", "result\n");
    let i = g.integration();
    let receipt = i
        .receive_bundle(&p, bundle.to_str().unwrap(), &digest)
        .await
        .unwrap();
    let candidate = i.prepare(&p, &receipt, 1).await.unwrap();
    for reply in [
        Reply {
            status: None,
            oversized: false,
            transport_error: false,
        },
        Reply {
            status: Some(53),
            oversized: false,
            transport_error: false,
        },
        Reply {
            status: Some(52),
            oversized: true,
            transport_error: false,
        },
        Reply {
            status: Some(52),
            oversized: false,
            transport_error: true,
        },
    ] {
        let external = Integrator::new(
            reply,
            IntegrationTarget {
                repository: g.repo.to_string_lossy().into_owned(),
                target_ref: "refs/heads/main".into(),
                artifact_root: g.root.join("artifacts").to_string_lossy().into_owned(),
                author_name: "Test".into(),
                author_email: "test@example.invalid".into(),
            },
        )
        .unwrap();
        assert!(
            external
                .verify_outcome(
                    candidate.clone(),
                    &Verification {
                        script: "true".into(),
                        timeout_secs: 30
                    }
                )
                .await
                .is_err(),
            "only bounded exit 52 attests check rejection"
        );
    }
}
