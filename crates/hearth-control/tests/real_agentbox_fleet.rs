//! Opt-in REAL AgentBox Docker qualification. No lifecycle/CLI substitutes.
//!
//! Run only with HEARTH_REAL_AGENTBOX_CONFIG=/absolute/private/config.json and
//! `cargo test -p hearth-control --test real_agentbox_fleet -- --ignored`.
//! JSON: {agentbox:AgentBoxConfig,io:AgentBoxIoConfig,project:FleetProject,
//! timeout_secs?:900,docker_probe?:"/trusted/probe",docker_host?:"unix:///dedicated.sock",
//! docker_executable?:"/usr/bin/docker",container_name_template?:"{resource}"}.
//! The project machine/repository are template fields replaced by the admitted
//! World machine and an independent canonical clone. artifact_root must exist,
//! outside staging; a unique evidence/canonical/artifacts directory is kept.
//! A probe wrapper runs `inspect RESOURCE_ID OWNERSHIP_NAME` and returns real
//! Docker evidence {daemon_id,present,running,container_id?}; it must not mutate.
//! It also supports `inspect-id FULL_CONTAINER_ID`, so deletion is checked using
//! the identity observed during overlap rather than a possibly changed name.
//! Git safe.directory exceptions below are test-only exact trusted paths; they
//! do not weaken production repository ownership or enable wildcard trust.
//! Registry identity is checked against the prepared image, never rewritten.
//! PostgreSQL and run evidence survive both success and failure. This qualifies
//! the stated Docker integration only, not Firecracker or any cloud provider.
mod common;
#[path = "fixtures/real_agentbox_model.rs"]
mod deterministic_model;
#[path = "fixtures/real_agentbox_probe.rs"]
mod docker_probe;
#[path = "fixtures/real_agentbox_evidence.rs"]
mod evidence;
use common::agent::{World, model, service, world};
use deterministic_model::{FIRST, ModelServer, SECOND};
use docker_probe::{DockerProbe, Observation};
use evidence::Evidence;
use futures_util::FutureExt;
use hearth_control::{
    fleet::{
        agentbox::{AgentBoxConfig, Ownership},
        agentbox_io::{AgentBoxIo, AgentBoxIoConfig},
        integration::{Proposal, manifest_digest},
        runtime::{FleetConfig, FleetProject, FleetRuntime},
        store::NewFleet,
        supervisor::FleetSupervisor,
    },
    principal::Principal,
    sshexec::quote,
    tasks::NewTask,
    threads::MachineAccess,
};
use hearth_testmodel::Reply;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    collections::BTreeSet,
    path::{Path, PathBuf},
    process::Command,
    sync::Arc,
    time::Duration,
};
use tokio::sync::watch;
use uuid::Uuid;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Configuration {
    agentbox: AgentBoxConfig,
    io: AgentBoxIoConfig,
    project: FleetProject,
    #[serde(default = "timeout_default")]
    timeout_secs: u64,
    docker_probe: Option<PathBuf>,
    docker_host: Option<String>,
    #[serde(default = "docker_default")]
    docker_executable: PathBuf,
    #[serde(default = "template_default")]
    container_name_template: String,
}
fn timeout_default() -> u64 {
    900
}
fn docker_default() -> PathBuf {
    "/usr/bin/docker".into()
}
fn template_default() -> String {
    "{resource}".into()
}
impl Configuration {
    fn probe(&self) -> DockerProbe {
        DockerProbe {
            docker_probe: self.docker_probe.clone(),
            docker_host: self.docker_host.clone(),
            docker_executable: self.docker_executable.clone(),
            container_name_template: self.container_name_template.clone(),
        }
    }
    fn validate(&self) {
        assert_eq!(
            self.agentbox.provider, "docker",
            "this qualification never falls back to cloud resources"
        );
        let url = reqwest::Url::parse(&self.agentbox.base_url).unwrap();
        assert!(
            url.host_str().is_some_and(|host| host
                .parse::<std::net::IpAddr>()
                .is_ok_and(|ip| ip.is_loopback())),
            "select the dedicated local lab's loopback AgentBox hub"
        );
        assert!((60..=1800).contains(&self.timeout_secs));
        assert_eq!(self.agentbox.pinned_version, self.io.pinned_version);
        assert_eq!(self.io.project_dir, self.project.staging_dir);
        assert!(self.project.staging_dir.is_dir());
        assert_eq!(
            git(&self.project.staging_dir, &["rev-parse", "HEAD"]),
            self.project.seed_head,
            "qualify the exact registered staging seed"
        );
        let artifacts = Path::new(&self.project.artifact_root);
        assert!(artifacts.is_absolute() && artifacts.is_dir());
        assert!(
            !artifacts
                .canonicalize()
                .unwrap()
                .starts_with(self.project.staging_dir.canonicalize().unwrap()),
            "durable evidence must not be inside the worker staging checkout"
        );
        self.probe().validate();
    }
}
#[derive(Clone, Serialize)]
struct Resource {
    attempt: Uuid,
    epoch: i64,
    id: String,
    owner: String,
}
impl Resource {
    fn ownership(&self) -> Ownership {
        Ownership {
            attempt: self.attempt,
            epoch: self.epoch,
        }
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "requires explicit real AgentBox Docker lab config; creates two real disposable workers"]
async fn two_real_agentbox_workers_publish_sequentially_and_leave_durable_evidence() {
    let config_path = std::env::var("HEARTH_REAL_AGENTBOX_CONFIG")
        .expect("set HEARTH_REAL_AGENTBOX_CONFIG to the dedicated real lab JSON");
    let config: Configuration = serde_json::from_slice(&std::fs::read(&config_path).unwrap())
        .expect("valid real-lab configuration; never include a token value in JSON");
    config.validate();
    let probe = config.probe();
    let mut evidence = Evidence::new(
        Path::new(&config.project.artifact_root),
        json!({
            "path":config_path,"provider":"docker","hub":config.agentbox.base_url,"pinned_version":config.agentbox.pinned_version,
            "cli":config.io.executable,"operator_home":config.io.operator_home,"project_id":config.project.project_id,
            "staging_dir":config.project.staging_dir,"seed_head":config.project.seed_head,"worker_workdir":config.project.worker_workdir,
            "login":config.io.login,"uid":config.io.expected_uid,"docker_probe":probe.description(),
            "scope":"real AgentBox Docker lifecycle and IO; World canonical SSH harness; no Firecracker/cloud isolation claim",
        }),
    );
    eprintln!(
        "real AgentBox qualification evidence: {}",
        evidence.root.display()
    );
    let canonical = evidence.root.join("canonical");
    let staging = config.project.staging_dir.canonicalize().unwrap();
    // The dedicated lab's staging checkout may belong to the admitted worker
    // UID. Trust only that operator-configured source and its Git directory.
    // Command-line configuration propagates into clone's local upload-pack.
    let staging_trust = format!("safe.directory={}", staging.display());
    let staging_git_trust = format!("safe.directory={}", staging.join(".git").display());
    git(
        &evidence.root,
        &[
            "-c",
            &staging_trust,
            "-c",
            &staging_git_trust,
            "clone",
            "--template=",
            "--no-local",
            "--",
            config.project.staging_dir.to_str().unwrap(),
            canonical.to_str().unwrap(),
        ],
    );
    git(
        &canonical,
        &["checkout", "-B", "main", &config.project.seed_head],
    );
    for file in ["first.txt", "second.txt"] {
        assert!(
            !canonical.join(file).exists(),
            "qualification seed must not contain deliverable {file}"
        );
    }
    let base = git(&canonical, &["rev-parse", "HEAD"]);
    let mut w = world(
        vec![Reply::text(
            "ready to coordinate the real worker qualification",
        )],
        Duration::from_secs(60),
    )
    .await;
    let database = w.h.db.preserve_for_recovery();
    evidence.checkpoint(
        "postgres_preserved",
        json!({"database":database,"canonical":canonical,"base":base}),
    );
    let coordinator = w
        .start(
            "Coordinate the real disposable-worker qualification",
            json!({"mode":"auto","workdir":canonical.display().to_string()}),
        )
        .await;
    assert_eq!(w.settled(&coordinator).await["state"], "idle");
    let coordinator: Uuid = coordinator.parse().unwrap();
    let c = w.h.db.connect().await;
    let person=c.query_one("SELECT t.started_by,t.machine_id,u.unix_name,u.unix_uid FROM threads t JOIN users u ON u.id=t.started_by WHERE t.id=$1",&[&coordinator]).await.unwrap();
    let user: Uuid = person.get(0);
    let machine: Uuid = person.get(1);
    let login: Option<String> = person.get(2);
    let uid: Option<i32> = person.get(3);
    drop(c);
    assert_eq!(
        login.as_deref(),
        Some(config.io.login.as_str()),
        "prepared real image login must match the immutable admitted person"
    );
    assert_eq!(
        uid,
        Some(config.io.expected_uid as i32),
        "prepared real image UID must match the immutable admitted person"
    );
    assert_eq!(
        config.io.worker_home,
        PathBuf::from(hearth_control::people::home(&config.io.login))
    );
    let mut project = config.project.clone();
    project.machine = machine;
    project.repository = canonical.display().to_string();
    project.artifact_root = evidence.root.join("artifacts").display().to_string();
    let runtime = Arc::new(
        FleetRuntime::new(
            w.h.db.pool.clone(),
            FleetConfig {
                agentbox: config.agentbox.clone(),
                io: config.io.clone(),
                projects: vec![project.clone()],
                lease_secs: 30,
                tick_secs: 1,
                max_workers: 2,
            },
        )
        .unwrap(),
    );
    runtime
        .client
        .qualify()
        .await
        .expect("real hub must match the pinned release");
    let (held, mut cancelled) = watch::channel(false);
    AgentBoxIo::new(config.io.clone())
        .unwrap()
        .qualify(&mut cancelled)
        .await
        .expect("real CLI must match the pinned release");
    drop((held, cancelled));
    let model_server = ModelServer::start(config.io.login.clone(), config.io.expected_uid).await;
    for path in ["/props", "/api/ps"] {
        let root = model_server.base_url().trim_end_matches("/v1").to_owned();
        assert_eq!(
            reqwest::Client::builder()
                .no_proxy()
                .build()
                .unwrap()
                .get(format!("{root}{path}"))
                .send()
                .await
                .unwrap()
                .status(),
            reqwest::StatusCode::NOT_FOUND,
            "optional model probes are unauthenticated unsupported endpoints"
        );
    }
    let mut chat = model("chat", &w.chat);
    chat.base_url = model_server.base_url();
    chat.timeout_secs = config.timeout_secs;
    let threads = service(
        w.h.db.pool.clone(),
        &[chat, model("small", &w.compressor)],
        Duration::from_secs(60),
        &w.key,
        &w.sshd,
        &w.deploys,
    )
    .with_fleet_tools(runtime.clone());
    let access: Arc<dyn MachineAccess> = w.h.app.clone();
    threads.attach(Arc::downgrade(&access));
    let checks = evidence.root.join("candidate-checks.log");
    let lock = evidence.root.join("verification.lock");
    let verify = format!(
        "mkdir -- {lock}\ntrap 'rmdir -- {lock}' EXIT\nprintf '%s:%s:%s\\n' \"$(git rev-parse HEAD)\" \"$(if test -f first.txt; then echo 1; else echo 0; fi)\" \"$(if test -f second.txt; then echo 1; else echo 0; fi)\" >> {checks}\nsleep 0.1\ntrue",
        lock = quote(lock.to_str().unwrap()),
        checks = quote(checks.to_str().unwrap())
    );
    let who = Principal::User {
        id: user,
        instance_admin: false,
    };
    let run = runtime
        .store
        .create(
            &who,
            NewFleet {
                coordinator,
                repo: canonical.display().to_string(),
                target_ref: "refs/heads/main".into(),
                verify: vec![verify],
                max_parallel: 2,
                max_attempts: 1,
                timeout_secs: config.timeout_secs as i32,
            },
        )
        .await
        .unwrap();
    let mut tasks = Vec::new();
    for (title, path) in [(FIRST, "first.txt"), (SECOND, "second.txt")] {
        let task = w
            .h
            .app
            .control
            .add_task(
                &who,
                "acme",
                "dev",
                NewTask {
                    title,
                    detail: "create and commit the named file in the admitted disposable worker",
                    blocked_by: &[],
                    parent: None,
                },
            )
            .await
            .unwrap()["id"]
            .as_i64()
            .unwrap();
        runtime
            .store
            .enqueue(&who, run, task, vec![path.into()])
            .await
            .unwrap();
        tasks.push(task);
    }
    evidence.checkpoint("fleet_recorded",json!({"run":run,"coordinator":coordinator,"person":user,"machine":machine,"tasks":tasks,"repository":project.repository,"artifacts":project.artifact_root,"seed":project.seed_head}));
    let supervisor = FleetSupervisor::start(runtime.clone(), threads.clone()).unwrap();
    let outcome = std::panic::AssertUnwindSafe(async {
        tokio::time::timeout(
            Duration::from_secs(config.timeout_secs + 60),
            qualify(
                &w,
                &runtime,
                &model_server,
                &probe,
                &config,
                run,
                &canonical,
                &base,
                &checks,
                &mut evidence,
            ),
        )
        .await
        .expect("real qualification has a finite deadline");
    })
    .catch_unwind()
    .await;
    supervisor.request_stop();
    model_server.release();
    let shutdown = tokio::time::timeout(Duration::from_secs(45), supervisor.shutdown()).await;
    threads.crash_for_tests().await;
    w.h.app.threads.crash_for_tests().await;
    model_server.close().await;
    let shutdown_ok = matches!(shutdown, Ok(Ok(())));
    evidence.finish(outcome.is_ok() && shutdown_ok);
    if let Err(panic) = outcome {
        std::panic::resume_unwind(panic);
    }
    assert!(
        shutdown_ok,
        "real qualification supervisor must join; inspect preserved PostgreSQL/evidence"
    );
}

#[allow(clippy::too_many_arguments)]
async fn qualify(
    w: &World,
    runtime: &FleetRuntime,
    model: &ModelServer,
    probe: &DockerProbe,
    config: &Configuration,
    run: Uuid,
    canonical: &Path,
    base: &str,
    checks: &Path,
    evidence: &mut Evidence,
) {
    let resources = loop {
        let snapshot = progress(w, run).await;
        assert!(
            !snapshot.1,
            "attempt failed or became uncertain; inspect preserved PostgreSQL and run manifest"
        );
        if model.started() == 2 && snapshot.0.len() == 2 {
            break snapshot.0;
        }
        tokio::time::sleep(Duration::from_millis(200)).await;
    };
    evidence.checkpoint("workers_admitted", json!({"resources":resources}));
    assert_eq!(
        git(canonical, &["rev-parse", "HEAD"]),
        base,
        "workers are held before delivering changes"
    );
    let open:i64=w.h.db.connect().await.query_one("SELECT count(*) FROM machine_tasks t JOIN fleet_items i ON i.task_id=t.id WHERE i.run_id=$1 AND t.status='open'",&[&run]).await.unwrap().get(0);
    assert_eq!(open, 2, "model progress must not complete tasks");
    let mut observations = Vec::<Observation>::new();
    let mut container_ids = BTreeSet::new();
    for resource in &resources {
        let live = runtime
            .client
            .inspect_owned_live(
                &config.project.project_id,
                resource.ownership(),
                &resource.id,
            )
            .await
            .unwrap()
            .expect("actual owned AgentBox worker exists");
        assert_eq!(live.status, "running");
        let observed = probe
            .inspect(&config.io.operator_home, &resource.id, &resource.owner)
            .await;
        assert!(
            observed.present && observed.running,
            "two actual containers must overlap while model work is held"
        );
        assert!(
            container_ids.insert(observed.container_id.clone().unwrap()),
            "workers must use different actual containers"
        );
        observations.push(observed);
    }
    assert_eq!(observations[0].daemon_id, observations[1].daemon_id);
    evidence.checkpoint(
        "real_overlap_proved",
        json!({"docker":observations,"agentbox_resources":resources}),
    );
    model.release();
    loop {
        let c = w.h.db.connect().await;
        let states = c
            .query(
                "SELECT state FROM fleet_items WHERE run_id=$1 ORDER BY task_id",
                &[&run],
            )
            .await
            .unwrap();
        let states: Vec<String> = states.iter().map(|row| row.get(0)).collect();
        drop(c);
        assert!(
            !states
                .iter()
                .any(|s| matches!(s.as_str(), "failed" | "cancelled" | "uncertain")),
            "real worker pipeline failed; inspect preserved PostgreSQL"
        );
        if states.len() == 2 && states.iter().all(|s| s == "integrated") {
            break;
        }
        tokio::time::sleep(Duration::from_millis(200)).await;
    }
    assert_eq!(
        std::fs::read_to_string(canonical.join("first.txt")).unwrap(),
        "first\n"
    );
    assert_eq!(
        std::fs::read_to_string(canonical.join("second.txt")).unwrap(),
        "second\n"
    );
    let c = w.h.db.connect().await;
    let rows=c.query("SELECT g.expected_head,g.candidate_head,g.verification FROM fleet_integrations g JOIN fleet_attempts a ON a.id=g.attempt_id JOIN fleet_items i ON i.id=a.item_id WHERE i.run_id=$1 AND g.state='published' ORDER BY g.published_at,g.id",&[&run]).await.unwrap();
    assert_eq!(rows.len(), 2, "each independent result must publish once");
    let first_parent: String = rows[0].get(0);
    let first_head: String = rows[0].get(1);
    let second_parent: String = rows[1].get(0);
    let second_head: String = rows[1].get(1);
    assert_eq!(first_parent, base);
    assert_eq!(
        second_parent, first_head,
        "second verification candidate incorporates the first publication"
    );
    assert_eq!(git(canonical, &["rev-parse", "HEAD"]), second_head);
    let checked = std::fs::read_to_string(checks).unwrap();
    for row in &rows {
        let head: String = row.get(1);
        let verification: Value = row.get(2);
        assert_eq!(verification["status"], 0);
        assert!(
            checked
                .lines()
                .any(|line| line.starts_with(&format!("{head}:"))),
            "published combined candidate was actually checked"
        );
    }
    assert!(
        checked.lines().last().unwrap().ends_with(":1:1"),
        "last verification saw both accepted files"
    );
    let done:i64=c.query_one("SELECT count(*) FROM machine_tasks t JOIN fleet_items i ON i.task_id=t.id WHERE i.run_id=$1 AND t.status='done'",&[&run]).await.unwrap().get(0);
    assert_eq!(done, 2);
    let mut receipts = Vec::new();
    for (resource, created) in resources.iter().zip(&observations) {
        let row=c.query_one("SELECT a.base_head,a.proposal_head,a.receipt,a.state,e.state,e.joined,i.task_id,i.paths FROM fleet_attempts a JOIN fleet_environments e ON e.attempt_id=a.id JOIN fleet_items i ON i.id=a.item_id WHERE a.id=$1",&[&resource.attempt]).await.unwrap();
        assert_eq!(row.get::<_, String>(3), "integrated");
        assert_eq!(row.get::<_, String>(4), "destroyed");
        assert!(row.get::<_, bool>(5));
        let receipt: Value = row.get::<_, Option<Value>>(2).unwrap();
        let proposal = Proposal {
            task: row.get(6),
            attempt: resource.attempt,
            epoch: resource.epoch,
            base: row.get::<_, Option<String>>(0).unwrap(),
            head: row.get::<_, Option<String>>(1).unwrap(),
            allowed_paths: row.get(7),
        };
        assert_eq!(
            receipt["manifest_sha256"],
            manifest_digest(&proposal).unwrap()
        );
        let bundle = Path::new(receipt["bundle_path"].as_str().unwrap());
        assert!(bundle.starts_with(&evidence.root));
        let bytes = std::fs::read(bundle).unwrap();
        assert_eq!(
            receipt["bundle_bytes"].as_u64().unwrap(),
            bytes.len() as u64
        );
        assert_eq!(
            receipt["bundle_sha256"],
            format!("{:x}", Sha256::digest(&bytes))
        );
        let disk_receipt: Value = serde_json::from_slice(
            &std::fs::read(receipt["receipt_path"].as_str().unwrap()).unwrap(),
        )
        .unwrap();
        assert_eq!(disk_receipt, receipt);
        let tools = c
            .query(
                "SELECT payload FROM thread_events WHERE thread_id=$1 AND kind='tool.result'",
                &[&resource.attempt],
            )
            .await
            .unwrap();
        let marker = format!("hearth-real-worker-uid={}", config.io.expected_uid);
        let login = format!("hearth-real-worker-login={}", config.io.login);
        assert!(
            tools.iter().any(|row| {
                let value: Value = row.get(0);
                !value["is_error"].as_bool().unwrap_or(true)
                    && value["output"]
                        .as_str()
                        .is_some_and(|output| output.contains(&marker) && output.contains(&login))
            }),
            "real worker command proved the admitted Unix identity in its durable tool result"
        );
        assert!(
            runtime
                .client
                .inspect_owned_live(
                    &config.project.project_id,
                    resource.ownership(),
                    &resource.id
                )
                .await
                .unwrap()
                .is_none(),
            "real hub observed deletion"
        );
        assert!(
            runtime
                .client
                .reconcile(&config.project.project_id, resource.ownership())
                .await
                .unwrap()
                .is_none()
        );
        // A missing name mapping is not deletion. Probe the exact full Docker
        // identity recorded while both real workers were running.
        let absent = probe
            .inspect_known(
                &config.io.operator_home,
                created.container_id.as_deref().unwrap(),
            )
            .await;
        assert!(
            !absent.present && !absent.running,
            "dedicated Docker daemon independently observed actual resource deletion"
        );
        assert_eq!(absent.daemon_id, observations[0].daemon_id);
        receipts.push(json!({"resource":resource,"receipt":receipt,"docker_absence":absent}));
    }
    drop(c);
    evidence.checkpoint(
        "verified_publications_and_actual_deletion",
        json!({"first":first_head,"second":second_head,"checks":checks,"receipts":receipts}),
    );
}
async fn progress(w: &World, run: Uuid) -> (Vec<Resource>, bool) {
    let c = w.h.db.connect().await;
    let rows=c.query("SELECT i.state,a.id,a.epoch,e.resource_id FROM fleet_items i LEFT JOIN fleet_attempts a ON a.id=i.active_attempt LEFT JOIN fleet_environments e ON e.attempt_id=a.id WHERE i.run_id=$1 ORDER BY i.task_id",&[&run]).await.unwrap();
    let mut failed = false;
    let mut resources = Vec::new();
    for row in rows {
        let state: String = row.get(0);
        failed |= matches!(state.as_str(), "failed" | "cancelled" | "uncertain");
        if let (Some(attempt), Some(epoch), Some(id)) = (
            row.get::<_, Option<Uuid>>(1),
            row.get::<_, Option<i64>>(2),
            row.get::<_, Option<String>>(3),
        ) {
            resources.push(Resource {
                attempt,
                epoch,
                id,
                owner: Ownership { attempt, epoch }.name(),
            });
        }
    }
    (resources, failed)
}
fn git(directory: &Path, args: &[&str]) -> String {
    // This qualification helper reads the exact trusted operator-supplied cwd,
    // including person-owned staging. Never persist this exception globally.
    let trusted_directory = directory.canonicalize().unwrap();
    let mut command = Command::new("git");
    command
        .args([
            "--no-replace-objects",
            "-c",
            "core.hooksPath=/dev/null",
            "-c",
            "core.fsmonitor=false",
            "-c",
            "core.attributesFile=/dev/null",
            "-c",
        ])
        .arg(format!("safe.directory={}", trusted_directory.display()))
        .arg("-C")
        .arg(directory)
        .args(args);
    for key in [
        "GIT_CONFIG_COUNT",
        "GIT_CONFIG_PARAMETERS",
        "GIT_DIR",
        "GIT_WORK_TREE",
        "GIT_INDEX_FILE",
        "GIT_COMMON_DIR",
        "GIT_OBJECT_DIRECTORY",
        "GIT_ALTERNATE_OBJECT_DIRECTORIES",
    ] {
        command.env_remove(key);
    }
    let output = command
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_CONFIG_SYSTEM", "/dev/null")
        .env("GIT_TERMINAL_PROMPT", "0")
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "local qualification Git command failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8(output.stdout).unwrap().trim().to_owned()
}
