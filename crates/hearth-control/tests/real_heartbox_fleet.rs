//! Opt-in native qualification: real Control/App, PostgreSQL and Firecracker/ZFS.
//!
//! Run with HEARTH_REAL_HEARTBOX_CONFIG=/absolute/private/config.json and
//! `cargo test -p hearth-control --test real_heartbox_fleet -- --ignored`.
//! Configuration names an already prepared public image and a genuine enrolled
//! host RPC key (forced `rpc` plus `connect`), not a lifecycle substitute. It
//! creates one canonical machine and two disposable workers. PostgreSQL, run
//! keys and artifacts survive failure. The canonical machine is stopped and
//! retained after success so its artifact paths remain valid. Only model replies
//! and the unused OIDC provider are fixtures; native lifecycle/transport is real.
mod common;
#[path = "fixtures/real_heartbox_model.rs"]
mod deterministic_model;
#[path = "fixtures/real_heartbox_evidence.rs"]
mod evidence;

use common::TestDb;
use common::idp::FakeIdp;
use deterministic_model::{FIRST, ModelServer, SECOND};
use evidence::Evidence;
use futures_util::FutureExt;
use hearth_control::auth::Auth;
use hearth_control::authz::TeamRole;
use hearth_control::config::GuestRoute;
use hearth_control::console::Console;
use hearth_control::fleet::heartbox::{HeartboxConfig, HeartboxExecution, HeartboxHost, Ownership};
use hearth_control::fleet::integration::{Proposal, manifest_digest};
use hearth_control::fleet::runtime::{FleetConfig, FleetProject, FleetRuntime};
use hearth_control::fleet::store::NewFleet;
use hearth_control::fleet::supervisor::FleetSupervisor;
use hearth_control::hostrpc::{HostRpc, SshHostRpc};
use hearth_control::http::{App, Web};
use hearth_control::models::{ModelConfig, ModelKind, Models};
use hearth_control::placement::Policy;
use hearth_control::principal::Principal;
use hearth_control::registry::{Host, Machine};
use hearth_control::service::{Control, HostEnrollment, NewMachine};
use hearth_control::sshca::SshCa;
use hearth_control::sshexec::{AgentKey, Output, SshTarget, group_script, quote};
use hearth_control::tasks::NewTask;
use hearth_control::threads::{MachineAccess, NewThread, Threads};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::collections::BTreeSet;
use std::fs::{DirBuilder, File};
use std::io::Read;
use std::os::unix::fs::DirBuilderExt;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::watch;
use uuid::Uuid;

type RealApp = App<SshHostRpc, FakeIdp>;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Configuration {
    rpc_key: PathBuf,
    host: HostConfiguration,
    heartbox: HeartboxConfig,
    person: Person,
    state_root: PathBuf,
    evidence_root: PathBuf,
    #[serde(default = "timeout_default")]
    timeout_secs: u64,
    #[serde(default = "rpc_timeout_default")]
    rpc_timeout_secs: u64,
    #[serde(default)]
    placement: Policy,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct HostConfiguration {
    name: String,
    ssh_user: String,
    ssh_address: String,
    ssh_port: u16,
    ssh_host_key: String,
    region: String,
    arch: String,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Person {
    login: String,
    uid: u32,
}
fn timeout_default() -> u64 {
    900
}
fn rpc_timeout_default() -> u64 {
    180
}
impl Configuration {
    fn validate(&self) {
        assert!(
            self.rpc_key.is_absolute() && self.rpc_key.is_file(),
            "select an existing real host RPC key by path"
        );
        for path in [&self.state_root, &self.evidence_root] {
            assert!(
                path.is_absolute() && path.is_dir(),
                "private state/evidence parents must already exist"
            );
        }
        assert!((180..=1800).contains(&self.timeout_secs));
        assert!((30..=300).contains(&self.rpc_timeout_secs));
        assert!((2000..=59999).contains(&self.person.uid));
        assert!(!hearth_control::people::RESERVED.contains(&self.person.login.as_str()));
        assert!(!self.person.login.is_empty() && self.person.login.len() <= 32);
        assert!(
            self.person
                .login
                .bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || matches!(b, b'_' | b'-'))
        );
        assert!(
            self.person.login.as_bytes()[0].is_ascii_lowercase()
                || self.person.login.starts_with('_')
        );
        self.heartbox.validate().unwrap();
        self.placement.validate().unwrap();
    }
    fn rpc(&self, state: &Path) -> SshHostRpc {
        SshHostRpc {
            key: self.rpc_key.clone(),
            known_hosts_dir: state.join("known_hosts"),
            timeout: Duration::from_secs(self.rpc_timeout_secs),
        }
    }
    fn enrollment(&self) -> HostEnrollment {
        HostEnrollment {
            name: self.host.name.clone(),
            ssh_user: self.host.ssh_user.clone(),
            ssh_address: self.host.ssh_address.clone(),
            ssh_port: self.host.ssh_port,
            ssh_host_key: self.host.ssh_host_key.clone(),
            region: self.host.region.clone(),
            arch: self.host.arch.clone(),
        }
    }
}
#[derive(Clone, Serialize)]
struct Resource {
    attempt: Uuid,
    epoch: i64,
    host_name: String,
    resource: String,
}
impl Resource {
    fn ownership(&self) -> Ownership {
        Ownership {
            attempt: self.attempt,
            epoch: self.epoch,
        }
    }
}
struct Journey {
    app: Arc<RealApp>,
    runtime: Arc<FleetRuntime>,
    who: Principal,
    host: Host,
    canonical: Machine,
    team: String,
    coordinator: Uuid,
    run: Uuid,
    project: FleetProject,
    base: String,
    checks: String,
    key: AgentKey,
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "requires explicit genuine Firecracker/ZFS host configuration; creates three real machines"]
async fn two_real_native_workers_publish_and_leave_durable_artifacts() {
    let path = std::env::var("HEARTH_REAL_HEARTBOX_CONFIG")
        .expect("set HEARTH_REAL_HEARTBOX_CONFIG to the private native lab JSON");
    let config: Configuration = serde_json::from_slice(&std::fs::read(&path).unwrap())
        .expect("valid real native lab config; key paths, never key values");
    config.validate();
    let tag = Uuid::new_v4();
    let state = config.state_root.join(format!("heartbox-{tag}"));
    DirBuilder::new().mode(0o700).create(&state).unwrap();
    let mut evidence = Evidence::new(
        &config.evidence_root,
        json!({"config_path":path,"rpc_key_path":config.rpc_key,"host":config.host.name,
        "address":config.host.ssh_address,"port":config.host.ssh_port,"region":config.host.region,"arch":config.host.arch,
        "heartbox":config.heartbox,"login":config.person.login,"uid":config.person.uid,"guest_route":"host-vsock",
        "state":state,"binary_sha256":file_sha(&std::env::current_exe().unwrap()),
        "scope":"real native Control/App, PostgreSQL, Firecracker/ZFS, person-bound SSH/vsock; deterministic model; no live-model/OIDC qualification"}),
    );
    eprintln!("real Heartbox evidence: {}", evidence.root.display());
    let mut db = TestDb::new().await;
    let database = db.preserve_for_recovery();
    evidence.checkpoint("postgres_preserved", json!({"database":database}));
    let model = ModelServer::start(config.person.login.clone(), config.person.uid).await;
    let mut application: Option<Arc<RealApp>> = None;
    let mut supervisor: Option<FleetSupervisor> = None;
    let mut canonical: Option<(Principal, String, String)> = None;
    let qualification = async {
        let ca = SshCa::ensure(&state.join("user_ca")).unwrap();
        let key = AgentKey::ensure(&state.join("agent_ed25519")).unwrap();
        let control = Control::new(db.pool.clone(), config.rpc(&state))
            .with_ssh_ca(ca)
            .with_guest_route(GuestRoute::Host)
            .with_placement(config.placement.clone());
        let host = control
            .enroll_host(&Principal::LocalAdmin, &config.enrollment())
            .await
            .expect("enroll genuine pinned host");
        let checked = control
            .check_host(&Principal::LocalAdmin, &host.name)
            .await
            .expect("real host image/capacity probe");
        assert!(
            checked["images"]
                .as_array()
                .unwrap()
                .iter()
                .any(|image| image["name"] == config.heartbox.image && image["artifact"].is_null()),
            "select a prepared public guest image"
        );
        evidence.checkpoint("host_qualified", checked);
        let user = Uuid::new_v4();
        let c = db.connect().await;
        c.execute("INSERT INTO users(id,oidc_issuer,oidc_subject,email,email_verified,display_name,unix_name,unix_uid) VALUES($1,'heartbox-qualification',$2,'heartbox@example.invalid',true,'Heartbox Qualification',$3,$4)",
                &[&user,&tag.to_string(),&config.person.login,&(config.person.uid as i32)]).await.unwrap();
        drop(c);
        let who = Principal::User {
            id: user,
            instance_admin: false,
            via: hearth_control::principal::Via::Internal,
        };
        let team = format!("hb-{}", tag.simple());
        control
            .create_team(
                &Principal::LocalAdmin,
                &team,
                "Native Heartbox Qualification",
            )
            .await
            .unwrap();
        control
            .add_member(&Principal::LocalAdmin, &team, user, TeamRole::Owner)
            .await
            .unwrap();
        let created = control
            .create_machine(
                &who,
                &team,
                &NewMachine {
                    name: "canonical".into(),
                    image: config.heartbox.image.clone(),
                    vcpus: config.heartbox.vcpus,
                    mem_mib: config.heartbox.mem_mib,
                    disk_gib: config.heartbox.disk_gib,
                    region: config.heartbox.region.clone(),
                },
            )
            .await
            .expect("create real canonical Firecracker/ZFS machine");
        canonical = Some((who.clone(), team.clone(), created.name.clone()));
        evidence.checkpoint(
            "canonical_created",
            json!({"machine":created,"team":team,"person":user}),
        );
        control
            .start_machine(&who, &team, &created.name)
            .await
            .expect("boot actual canonical guest and reconcile person account");
        let home = hearth_control::people::home(&config.person.login);
        let root = format!("{home}/.heartbox-qualification/{tag}");
        let repository = format!("{root}/repo");
        let artifacts = format!("{root}/artifacts");
        let checks = format!("{root}/candidate-checks.log");
        let setup = format!(
            r#"set -euo pipefail
PATH=/run/current-system/sw/bin:/usr/local/bin:/usr/bin:/bin; export PATH
[ "$(id -u)" = {uid} ]
[ "$(id -un)" = {login} ]
ROOT={root}; [ ! -e "$ROOT" ]; mkdir -m 700 -p -- "$ROOT/repo" "$ROOT/artifacts"
git -C "$ROOT/repo" init --template= -b main >/dev/null
git -C "$ROOT/repo" config user.name 'Heartbox Qualification'
git -C "$ROOT/repo" config user.email 'heartbox@example.invalid'
printf 'base\n' >"$ROOT/repo/base.txt"
git -C "$ROOT/repo" add base.txt
git -C "$ROOT/repo" commit -m 'clean native qualification seed' >/dev/null
python3 -c 'import os; assert os.getuid() == {uid}'
git -C "$ROOT/repo" rev-parse HEAD
"#,
            uid = config.person.uid,
            login = quote(&config.person.login),
            root = quote(&root)
        );
        let output = home_command(&control, &key, &who, &team, &created.name, &setup, 60).await;
        let base = String::from_utf8(output.stdout).unwrap().trim().to_string();
        assert!(matches!(base.len(), 40 | 64) && base.bytes().all(|b| b.is_ascii_hexdigit()));
        evidence.checkpoint("canonical_initialized",json!({"machine":created.id,"repository":repository,"artifacts":artifacts,"base":base,"login":config.person.login,"uid":config.person.uid}));
        let project = FleetProject {
            machine: created.id,
            repository,
            seed_head: base.clone(),
            artifact_root: artifacts,
        };
        let runtime = Arc::new(
            FleetRuntime::new(
                db.pool.clone(),
                FleetConfig {
                    heartbox: config.heartbox.clone(),
                    projects: vec![project.clone()],
                    lease_secs: 300,
                    tick_secs: 1,
                    max_workers: 2,
                },
            )
            .unwrap(),
        );
        let chat = model_config(&model, config.timeout_secs);
        let threads = Threads::new(
            db.pool.clone(),
            Models::from_config(&[chat], Some("chat"), None).unwrap(),
            Duration::from_secs(60),
        )
        .with_agent_key(key.clone())
        .with_background_compaction(false)
        .with_worktree_root(format!("{root}/worktrees"))
        .with_fleet_tools(runtime.clone());
        let app = Arc::new(App {
            control,
            auth: Auth::new(
                db.pool.clone(),
                FakeIdp::new(),
                common::idp::ISSUER,
                vec![],
                12,
            ),
            web: Web::from_public_url("http://127.0.0.1", Console::Embedded).unwrap(),
            threads,
        });
        let access: Arc<dyn MachineAccess> = app.clone();
        app.threads.attach(Arc::downgrade(&access));
        let native: Arc<dyn HeartboxHost> = app.clone();
        runtime.client.attach(Arc::downgrade(&native)).unwrap();
        application = Some(app.clone());
        let coordinator = app
            .threads
            .create(
                &app.control,
                &who,
                &team,
                &created.name,
                NewThread {
                    message: "Coordinate the native qualification.".into(),
                    title: Some("Native qualification".into()),
                    model: Some("chat".into()),
                    token_budget: None,
                    mode: Some("auto".into()),
                    workdir: Some(project.repository.clone()),
                    verify: None,
                    id: None,
                    turn_id: None,
                },
            )
            .await
            .unwrap()
            .id;
        tokio::time::timeout(Duration::from_secs(60), app.threads.idle_for_tests())
            .await
            .expect("coordinator settles through deterministic model");
        assert_eq!(
            app.threads
                .show(&app.control, &who, coordinator)
                .await
                .unwrap()
                .state,
            "idle"
        );
        let lock = format!("{root}/verification.lock");
        let verify = format!(
            "mkdir -- {lock}\ntrap 'rmdir -- {lock}' EXIT\ntest -f base.txt\nprintf '%s:%s:%s\\n' \"$(git rev-parse HEAD)\" \"$(if test -f first.txt; then echo 1; else echo 0; fi)\" \"$(if test -f second.txt; then echo 1; else echo 0; fi)\" >> {checks}\ntrue",
            lock = quote(&lock),
            checks = quote(&checks)
        );
        let run = runtime
            .store
            .create(
                &who,
                NewFleet {
                    coordinator,
                    repo: project.repository.clone(),
                    target_ref: "refs/heads/main".into(),
                    verify: vec![verify],
                    max_parallel: 2,
                    max_attempts: 1,
                    timeout_secs: config.timeout_secs as i32,
                },
            )
            .await
            .unwrap();
        for (title, file) in [(FIRST, "first.txt"), (SECOND, "second.txt")] {
            let task = app
                .control
                .add_task(
                    &who,
                    &team,
                    &created.name,
                    NewTask {
                        title,
                        detail: "create and commit the named file in the admitted native worker",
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
                .enqueue(&who, run, task, vec![file.into()])
                .await
                .unwrap();
        }
        evidence.checkpoint("fleet_recorded",json!({"run":run,"coordinator":coordinator,"canonical":created,"person":user,"team":team,"project":project.repository,"artifacts":project.artifact_root}));
        supervisor = Some(FleetSupervisor::start(runtime.clone(), app.threads.clone()).unwrap());
        let journey = Journey {
            app,
            runtime,
            who,
            host,
            canonical: created,
            team,
            coordinator,
            run,
            project,
            base,
            checks,
            key,
        };
        qualify(&db, &config, &state, &journey, &model, &mut evidence).await;
    };
    let bounded = async {
        tokio::time::timeout(Duration::from_secs(config.timeout_secs + 60), qualification)
            .await
            .expect("native qualification has a finite deadline");
    };
    let outcome = std::panic::AssertUnwindSafe(bounded).catch_unwind().await;
    if let Some(supervisor) = &supervisor {
        supervisor.request_stop();
    }
    model.release();
    let supervisor_ok = match supervisor {
        Some(supervisor) => matches!(
            tokio::time::timeout(Duration::from_secs(45), supervisor.shutdown()).await,
            Ok(Ok(()))
        ),
        None => true,
    };
    if let Some(app) = application {
        app.threads.crash_for_tests().await;
    }
    // Stop the exact recorded canonical resource even when preparation failed
    // before the App was assembled. Its disk remains available for recovery.
    let canonical_ok = if let Some((who, team, name)) = canonical {
        let cleanup = Control::new(db.pool.clone(), config.rpc(&state));
        match cleanup.stop_machine(&who, &team, &name).await {
            Ok(machine) => {
                let stopped = machine.state == "stopped";
                evidence.checkpoint("canonical_retained", json!({"machine":machine,"stopped":stopped,"reason":"canonical artifacts and recovery history retained"}));
                stopped
            }
            Err(error) => {
                evidence.checkpoint(
                    "canonical_retained",
                    json!({"stop_error":error.message(),"team":team,"name":name}),
                );
                false
            }
        }
    } else {
        true
    };
    model.close().await;
    evidence.finish(outcome.is_ok() && supervisor_ok && canonical_ok);
    if let Err(panic) = outcome {
        std::panic::resume_unwind(panic);
    }
    assert!(
        supervisor_ok,
        "supervisor must join; inspect preserved database and evidence"
    );
    assert!(
        canonical_ok,
        "canonical stop must be confirmed; inspect preserved database and evidence"
    );
}

fn model_config(model: &ModelServer, timeout: u64) -> ModelConfig {
    ModelConfig {
        name: "chat".into(),
        kind: ModelKind::OpenaiCompatible,
        base_url: model.base_url(),
        model: "heartbox-qualification".into(),
        key_file: None,
        input_usd_per_mtok: 0.0,
        output_usd_per_mtok: 0.0,
        cache_read_usd_per_mtok: 0.0,
        cache_write_usd_per_mtok: 0.0,
        context_window_tokens: Some(32000),
        max_output_tokens: 1024,
        timeout_secs: timeout,
        prompt_cache: None,
    }
}

async fn home_command(
    control: &Control<SshHostRpc>,
    key: &AgentKey,
    who: &Principal,
    team: &str,
    machine: &str,
    script: &str,
    timeout: u64,
) -> Output {
    let ticket = control
        .open_tunnel(who, team, machine)
        .await
        .expect("real host/vsock tunnel");
    let certificate = control
        .issue_agent_certificate(
            who,
            team,
            machine,
            &key.public_key().unwrap(),
            Uuid::nil(),
            "heartbox-qualification-observation",
        )
        .await;
    let certificate = match certificate {
        Ok(value) => value,
        Err(error) => {
            ticket.close().await;
            panic!("real person-bound certificate: {error}");
        }
    };
    let target = SshTarget {
        addr: ticket.guest_addr,
        user: certificate.login,
        host_key: certificate.host_key.expect("pin actual guest host key"),
        certificate: certificate.certificate,
    };
    let (signal, mut cancel) = watch::channel(false);
    let result = key
        .run(
            &target,
            script,
            None,
            Duration::from_secs(timeout),
            &mut cancel,
        )
        .await;
    ticket.close().await;
    drop(signal);
    let output = result.expect("real authenticated guest command completes");
    assert_eq!(
        output.status,
        Some(0),
        "guest command: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(
        !output.cancelled && !output.timed_out && output.dropped == 0,
        "guest evidence must be complete"
    );
    output
}
async fn canonical(j: &Journey, script: &str) -> Vec<u8> {
    home_command(
        &j.app.control,
        &j.key,
        &j.who,
        &j.team,
        &j.canonical.name,
        script,
        60,
    )
    .await
    .stdout
}
async fn progress(db: &TestDb, run: Uuid) -> (Vec<Resource>, bool) {
    let c = db.connect().await;
    let rows=c.query("SELECT i.state,a.id,a.epoch,e.resource_id,m.host_machine_name FROM fleet_items i LEFT JOIN fleet_attempts a ON a.id=i.active_attempt LEFT JOIN fleet_environments e ON e.attempt_id=a.id LEFT JOIN machines m ON m.id=a.id WHERE i.run_id=$1 ORDER BY i.task_id",&[&run]).await.unwrap();
    let mut failed = false;
    let mut resources = Vec::new();
    for row in rows {
        let state: String = row.get(0);
        failed |= matches!(state.as_str(), "failed" | "cancelled" | "uncertain");
        if let (Some(attempt), Some(epoch), Some(resource), Some(host_name)) = (
            row.get::<_, Option<Uuid>>(1),
            row.get::<_, Option<i64>>(2),
            row.get::<_, Option<String>>(3),
            row.get::<_, Option<String>>(4),
        ) {
            resources.push(Resource {
                attempt,
                epoch,
                host_name,
                resource,
            });
        }
    }
    (resources, failed)
}
async fn qualify(
    db: &TestDb,
    config: &Configuration,
    state: &Path,
    j: &Journey,
    model: &ModelServer,
    evidence: &mut Evidence,
) {
    let resources = loop {
        let (resources, failed) = progress(db, j.run).await;
        assert!(
            !failed,
            "native fleet attempt failed; inspect preserved PostgreSQL and guest disks"
        );
        if model.started() == 2 && resources.len() == 2 {
            break resources;
        }
        tokio::time::sleep(Duration::from_millis(200)).await;
    };
    let probe = config.rpc(state);
    let mut pids = BTreeSet::new();
    let mut datasets = BTreeSet::new();
    let mut live = Vec::new();
    for resource in &resources {
        assert_eq!(resource.resource, resource.attempt.to_string());
        let view = probe
            .call(&j.host, &json!({"op":"show","name":resource.host_name}))
            .await
            .expect("independent real host inventory");
        assert_eq!(view["power"]["state"], "running");
        assert!(
            pids.insert(view["power"]["pid"].as_u64().expect("native VMM PID")),
            "workers use separate Firecracker processes"
        );
        assert!(
            datasets.insert(view["dataset"].as_str().unwrap().to_string()),
            "workers have separate ZFS volumes"
        );
        let owned = j
            .runtime
            .client
            .inspect_owned_live(j.canonical.id, resource.ownership(), &resource.resource)
            .await
            .unwrap()
            .expect("owned native machine is live");
        assert_eq!(owned.status, "running");
        live.push(view);
    }
    let current = canonical(
        j,
        &format!("git -C {} rev-parse HEAD", quote(&j.project.repository)),
    )
    .await;
    assert_eq!(String::from_utf8(current).unwrap().trim(), j.base);
    let open:i64=db.connect().await.query_one("SELECT count(*) FROM machine_tasks t JOIN fleet_items i ON i.task_id=t.id WHERE i.run_id=$1 AND t.status='open'",&[&j.run]).await.unwrap().get(0);
    assert_eq!(open, 2, "model progress does not complete managed tasks");
    evidence.checkpoint(
        "real_overlap_proved",
        json!({"resources":resources,"native_host_views":live}),
    );
    // A worker command may print the guard's diagnostic after its own group
    // started. Its ordinary exit must not become a failed UID admission.
    let resource = &resources[0];
    let workdir = format!(
        "{}/.heartbox/workspace",
        hearth_control::people::home(&config.person.login)
    );
    let script = group_script(
        &workdir,
        "printf 'heartbox: admitted UID mismatch\n' >&2; exit 86",
    );
    let (signal, mut cancel) = watch::channel(false);
    let ordinary_exit = j
        .runtime
        .client
        .execute(
            j.canonical.id,
            resource.ownership(),
            &resource.resource,
            HeartboxExecution {
                user: j.who.user_id().unwrap(),
                team: j.team.clone(),
                resource: resource.attempt,
                attempt: resource.attempt,
                login: config.person.login.clone(),
                expected_uid: config.person.uid,
                workdir,
                argv: vec![
                    "bash".into(),
                    "--noprofile".into(),
                    "--norc".into(),
                    "-c".into(),
                    script,
                ],
                input: Vec::new(),
                timeout: Duration::from_secs(60),
            },
            &mut cancel,
        )
        .await
        .expect("a framed worker exit cannot be misclassified as failed UID admission");
    drop(signal);
    assert_eq!(ordinary_exit.status, Some(86));
    assert!(
        ordinary_exit.group_started,
        "actual native process-group framing was observed"
    );
    assert_eq!(ordinary_exit.stderr, b"heartbox: admitted UID mismatch\n");
    assert!(!ordinary_exit.completion_uncertain() && ordinary_exit.dropped == 0);
    assert!(ordinary_exit.stdout.is_empty());
    evidence.checkpoint("framed_nonzero_worker_exit", json!({
        "attempt":resource.attempt,"status":ordinary_exit.status,
        "group_started":ordinary_exit.group_started,"cleanup_confirmed":ordinary_exit.cleanup_confirmed,
        "timed_out":ordinary_exit.timed_out,"cancelled":ordinary_exit.cancelled,"dropped":ordinary_exit.dropped,
    }));
    model.release();
    loop {
        let c = db.connect().await;
        let rows=c.query("SELECT i.state,e.state FROM fleet_items i LEFT JOIN fleet_environments e ON e.attempt_id=i.active_attempt WHERE i.run_id=$1 ORDER BY i.task_id",&[&j.run]).await.unwrap();
        assert!(
            rows.iter().all(|r| !matches!(
                r.get::<_, String>(0).as_str(),
                "failed" | "cancelled" | "uncertain"
            )),
            "native execution/publication failed; preserve evidence"
        );
        if rows.len() == 2
            && rows.iter().all(|r| {
                r.get::<_, String>(0) == "integrated"
                    && r.get::<_, Option<String>>(1).as_deref() == Some("destroyed")
            })
        {
            break;
        }
        drop(c);
        tokio::time::sleep(Duration::from_millis(200)).await;
    }
    let c = db.connect().await;
    let rows=c.query("SELECT g.expected_head,g.candidate_head,g.verification FROM fleet_integrations g JOIN fleet_attempts a ON a.id=g.attempt_id JOIN fleet_items i ON i.id=a.item_id WHERE i.run_id=$1 AND g.state='published' ORDER BY g.published_at,g.id",&[&j.run]).await.unwrap();
    assert_eq!(rows.len(), 2);
    let first: String = rows[0].get(1);
    let second: String = rows[1].get(1);
    assert_eq!(rows[0].get::<_, String>(0), j.base);
    assert_eq!(
        rows[1].get::<_, String>(0),
        first,
        "second publication includes the first verified result"
    );
    let final_check = format!(
        "set -e\ncd -- {}\ntest \"$(cat first.txt)\" = first\ntest \"$(cat second.txt)\" = second\ntest \"$(git rev-list --count --first-parent main)\" = 3\ngit rev-parse HEAD",
        quote(&j.project.repository)
    );
    assert_eq!(
        String::from_utf8(canonical(j, &final_check).await)
            .unwrap()
            .trim(),
        second
    );
    let checks = canonical(j, &format!("cat -- {}", quote(&j.checks))).await;
    let checked = String::from_utf8(checks.clone()).unwrap();
    for row in &rows {
        let head: String = row.get(1);
        let verification: Value = row.get(2);
        assert_eq!(verification["status"], 0);
        assert!(
            checked
                .lines()
                .any(|line| line.starts_with(&format!("{head}:"))),
            "actual combined candidate was checked"
        );
    }
    assert!(checked.lines().last().unwrap().ends_with(":1:1"));
    std::fs::write(evidence.root.join("candidate-checks.log"), checks).unwrap();
    let mut receipts = Vec::new();
    let mut boots = BTreeSet::new();
    for resource in &resources {
        let row=c.query_one("SELECT a.base_head,a.proposal_head,a.receipt,a.state,e.state,e.joined,i.task_id,i.paths FROM fleet_attempts a JOIN fleet_environments e ON e.attempt_id=a.id JOIN fleet_items i ON i.id=a.item_id WHERE a.id=$1",&[&resource.attempt]).await.unwrap();
        assert_eq!(row.get::<_, String>(3), "integrated");
        assert_eq!(row.get::<_, String>(4), "destroyed");
        assert!(row.get::<_, bool>(5));
        let receipt: Value = row.get::<_, Option<Value>>(2).unwrap();
        let proposal = Proposal {
            task: Some(row.get(6)),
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
        let bundle_path = receipt["bundle_path"].as_str().unwrap();
        let receipt_path = receipt["receipt_path"].as_str().unwrap();
        assert!(Path::new(bundle_path).starts_with(&j.project.artifact_root));
        assert!(Path::new(receipt_path).starts_with(&j.project.artifact_root));
        let bundle = canonical(j, &format!("cat -- {}", quote(bundle_path))).await;
        assert_eq!(
            receipt["bundle_bytes"].as_u64().unwrap(),
            bundle.len() as u64
        );
        assert_eq!(
            receipt["bundle_sha256"],
            format!("{:x}", Sha256::digest(&bundle))
        );
        let disk_receipt = canonical(j, &format!("cat -- {}", quote(receipt_path))).await;
        assert_eq!(
            serde_json::from_slice::<Value>(&disk_receipt).unwrap(),
            receipt
        );
        std::fs::write(
            evidence
                .root
                .join(format!("{}-proposal.bundle", resource.attempt)),
            bundle,
        )
        .unwrap();
        std::fs::write(
            evidence
                .root
                .join(format!("{}-receipt.json", resource.attempt)),
            disk_receipt,
        )
        .unwrap();
        let tools=c.query("SELECT payload FROM thread_events WHERE thread_id=$1 AND kind='tool.result' ORDER BY seq",&[&resource.attempt]).await.unwrap();
        let uid = format!("hearth-real-worker-uid={}", config.person.uid);
        let login = format!("hearth-real-worker-login={}", config.person.login);
        let output = tools
            .iter()
            .find_map(|r| {
                let v: Value = r.get(0);
                if !v["is_error"].as_bool().unwrap_or(true) {
                    v["output"]
                        .as_str()
                        .filter(|s| s.contains(&uid) && s.contains(&login))
                        .map(str::to_owned)
                } else {
                    None
                }
            })
            .expect("durable real tool result proves admitted UID/login");
        assert!(output.contains("hearth-real-worker-no-new-privs=1"));
        assert!(output.contains("hearth-real-worker-no-secrets=1"));
        assert!(output.contains("hearth-real-worker-egress-denied=1"));
        let boot = output
            .lines()
            .find_map(|line| line.strip_prefix("hearth-real-worker-boot="))
            .expect("real guest boot identity");
        assert!(
            boots.insert(boot.to_owned()),
            "workers have different guest kernels/boot identities"
        );
        let kinds: Vec<String> = c
            .query(
                "SELECT kind FROM fleet_events WHERE attempt_id=$1 ORDER BY id",
                &[&resource.attempt],
            )
            .await
            .unwrap()
            .iter()
            .map(|r| r.get(0))
            .collect();
        let at = |kind: &str| {
            kinds
                .iter()
                .position(|value| value == kind)
                .unwrap_or_else(|| panic!("missing {kind}"))
        };
        assert!(at("submitted") < at("environment.stop.intent"));
        assert!(at("environment.stopped") < at("environment.destroy.intent"));
        assert!(at("environment.destroy.intent") < at("environment.destroyed"));
        let ledger=c.query_one("SELECT count(*),coalesce(sum(input_tokens),0)::bigint,coalesce(sum(output_tokens),0)::bigint FROM model_calls_accounted WHERE thread_id=$1",&[&resource.attempt]).await.unwrap();
        assert!(
            ledger.get::<_, i64>(0) >= 2
                && ledger.get::<_, i64>(1) > 0
                && ledger.get::<_, i64>(2) > 0,
            "real built-in model calls retain usage evidence"
        );
        receipts.push(json!({"resource":resource,"receipt":receipt,"tool_identity":output,"model_calls":ledger.get::<_,i64>(0)}));
    }
    drop(c);
    let inventory = probe
        .call(&j.host, &json!({"op":"list"}))
        .await
        .expect("independent live host inventory after worker deletion");
    let machines = inventory.as_array().expect("actual host list response");
    for resource in &resources {
        assert!(
            !machines.iter().any(|m| m["name"] == resource.host_name),
            "exact native resource absent from actual host inventory"
        );
    }
    j.runtime.store.complete(&j.who, j.run).await.unwrap();
    let view = j.runtime.store.view(&j.who, j.run).await.unwrap();
    assert_eq!(view["state"], "completed");
    std::fs::write(
        evidence.root.join("fleet.json"),
        serde_json::to_vec_pretty(&view).unwrap(),
    )
    .unwrap();
    let c = db.connect().await;
    let history:Vec<Value>=c.query("SELECT jsonb_build_object('thread',to_jsonb(t),'events',(SELECT jsonb_agg(to_jsonb(e) ORDER BY seq) FROM thread_events e WHERE e.thread_id=t.id),'model_calls',(SELECT jsonb_agg(to_jsonb(m) ORDER BY id) FROM model_calls_accounted m WHERE m.thread_id=t.id)) FROM threads t WHERE t.id=$1 OR t.id=ANY($2)",&[&j.coordinator,&resources.iter().map(|r|r.attempt).collect::<Vec<_>>()]).await.unwrap().iter().map(|r|r.get(0)).collect();
    std::fs::write(
        evidence.root.join("journal-and-usage.json"),
        serde_json::to_vec_pretty(&history).unwrap(),
    )
    .unwrap();
    evidence.checkpoint("verified_publications_and_actual_deletion",json!({"first":first,"second":second,"receipts":receipts,"native_worker_absence":true,"fleet_completed":true,"canonical_retained":j.canonical.id}));
}
fn file_sha(path: &Path) -> String {
    let mut file = File::open(path).unwrap();
    let mut digest = Sha256::new();
    let mut bytes = [0; 65536];
    loop {
        let count = file.read(&mut bytes).unwrap();
        if count == 0 {
            break;
        }
        digest.update(&bytes[..count]);
    }
    format!("{:x}", digest.finalize())
}
