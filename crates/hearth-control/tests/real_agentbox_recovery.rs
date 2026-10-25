//! Cleanup-only qualification of an explicitly selected, preserved failed run.
//! Run with HEARTH_REAL_AGENTBOX_CONFIG and HEARTH_REAL_AGENTBOX_RECOVERY_MANIFEST
//! plus `cargo test -p hearth-control --test real_agentbox_recovery -- --ignored`.
//! Does not qualify publication, create workers, grant discard consent, migrate,
//! or drop the existing database. Original failed-run evidence stays unchanged.
mod common;
#[path = "fixtures/real_agentbox_probe.rs"]
mod docker_probe;

use docker_probe::DockerProbe;
use hearth_control::{
    db::GenericClient,
    fleet::{
        agentbox::{AgentBoxConfig, Ownership},
        agentbox_io::AgentBoxIoConfig,
        runtime::{FleetConfig, FleetProject, FleetRuntime},
    },
    models::Models,
    threads::Threads,
};
use serde::Deserialize;
use serde_json::{Value, json};
use std::{
    io::Write,
    os::unix::fs::OpenOptionsExt,
    path::{Path, PathBuf},
    time::Duration,
};
use uuid::Uuid;

#[derive(Deserialize)]
struct Configuration {
    agentbox: AgentBoxConfig,
    io: AgentBoxIoConfig,
    project: FleetProject,
    #[serde(rename = "timeout_secs")]
    _timeout_secs: Option<u64>,
    docker_probe: Option<PathBuf>,
    docker_host: Option<String>,
    #[serde(default = "docker_default")]
    docker_executable: PathBuf,
    #[serde(default = "template_default")]
    container_name_template: String,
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
}
fn text<'a>(value: &'a Value, key: &str) -> &'a str {
    value[key]
        .as_str()
        .unwrap_or_else(|| panic!("manifest missing {key}"))
}
fn record(path: &Path, report: &Value) {
    let mut file = std::fs::OpenOptions::new()
        .create(true)
        .truncate(true)
        .write(true)
        .mode(0o600)
        .open(path)
        .unwrap();
    file.write_all(&serde_json::to_vec_pretty(report).unwrap())
        .unwrap();
    file.sync_all().unwrap();
}
async fn unchanged_work(db: &common::TestDb, run: Uuid) -> Value {
    let c = db.pool.get().await.unwrap();
    c.query_one(
        "SELECT jsonb_build_object(
          'attempts',(SELECT count(*) FROM fleet_attempts a JOIN fleet_items i ON i.id=a.item_id WHERE i.run_id=$1),
          'integrations',(SELECT count(*) FROM fleet_integrations g JOIN fleet_attempts a ON a.id=g.attempt_id JOIN fleet_items i ON i.id=a.item_id WHERE i.run_id=$1),
          'model_calls',(SELECT count(*) FROM model_calls),
          'tool_calls',(SELECT count(*) FROM thread_tool_calls),
          'ssh_certificates',(SELECT count(*) FROM ssh_certificates),
          'items',(SELECT jsonb_agg(jsonb_build_object('id',i.id,'attempt',i.active_attempt,'state',i.state,'task_status',t.status,'attempt_state',a.state,'receipt',a.receipt) ORDER BY i.id) FROM fleet_items i JOIN machine_tasks t ON t.id=i.task_id JOIN fleet_attempts a ON a.id=i.active_attempt WHERE i.run_id=$1),
          'retention',(SELECT count(*) FROM fleet_diagnostic_retention d JOIN fleet_attempts a ON a.id=d.attempt_id JOIN fleet_items i ON i.id=a.item_id WHERE i.run_id=$1))",
        &[&run],
    ).await.unwrap().get(0)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "requires a preserved failed real AgentBox run; observes stopped cleanup only"]
async fn stopped_real_workers_reconcile_without_publication_or_discard() {
    let config_path =
        std::env::var("HEARTH_REAL_AGENTBOX_CONFIG").expect("explicit real lab config");
    let manifest_path = PathBuf::from(
        std::env::var("HEARTH_REAL_AGENTBOX_RECOVERY_MANIFEST")
            .expect("explicit failed-run manifest.json"),
    );
    let config: Configuration =
        serde_json::from_slice(&std::fs::read(&config_path).unwrap()).unwrap();
    assert_eq!(config.agentbox.provider, "docker", "no cloud fallback");
    let probe = config.probe();
    probe.validate();
    let original = std::fs::read(&manifest_path).unwrap();
    let manifest: Value = serde_json::from_slice(&original).unwrap();
    assert_eq!(
        manifest["status"], "failed",
        "select an observed failed run"
    );
    let checkpoints = &manifest["checkpoints"];
    let saved = &checkpoints["fleet_recorded"];
    let run: Uuid = text(saved, "run").parse().unwrap();
    let database = text(&checkpoints["postgres_preserved"], "database");
    assert!(
        database.starts_with("hearth_t_") && database[9..].bytes().all(|b| b.is_ascii_hexdigit())
    );
    let admin =
        std::env::var("HEARTH_TEST_DATABASE_URL").expect("existing lab PostgreSQL connection");
    // existing() never drops or migrates this preserved database, even on panic.
    let db = common::TestDb::existing(&format!("{admin} dbname={database}"));
    let mut project = config.project.clone();
    project.machine = text(saved, "machine").parse().unwrap();
    project.repository = text(saved, "repository").to_owned();
    project.artifact_root = text(saved, "artifacts").to_owned();
    project.seed_head = text(saved, "seed").to_owned();
    let c = db.pool.get().await.unwrap();
    let row = c
        .query_one(
            "SELECT machine_id,repo,coordinator FROM fleet_runs WHERE id=$1",
            &[&run],
        )
        .await
        .unwrap();
    assert_eq!(row.get::<_, Uuid>(0), project.machine);
    assert_eq!(row.get::<_, String>(1), project.repository);
    assert_eq!(
        row.get::<_, Uuid>(2),
        text(saved, "coordinator").parse::<Uuid>().unwrap()
    );
    drop(c);
    let runtime = FleetRuntime::new(
        db.pool.clone(),
        FleetConfig {
            agentbox: config.agentbox,
            io: config.io.clone(),
            projects: vec![project.clone()],
            lease_secs: 30,
            tick_secs: 1,
            max_workers: 2,
        },
    )
    .unwrap();
    runtime.client.qualify().await.unwrap();
    // No model, agent signer, MachineAccess, supervisor, or World service: an
    // unexpected canonical command cannot execute in this cleanup-only test.
    let threads = Threads::new(db.pool.clone(), Models::default(), Duration::from_secs(30));
    let before = unchanged_work(&db, run).await;
    assert_eq!(before["retention"], 0, "no owner discard consent was given");
    assert_eq!(
        before["integrations"], 0,
        "old runs never reached integration"
    );
    for item in before["items"].as_array().expect("historical tasks") {
        assert_eq!(item["task_status"], "open");
        assert_eq!(item["attempt_state"], "uncertain");
        assert!(item["receipt"].is_null());
    }
    let environments: Vec<_> = runtime
        .store
        .recoverable_environments()
        .await
        .unwrap()
        .into_iter()
        .filter(|env| env.attempt.run == run)
        .collect();
    assert_eq!(
        environments.len(),
        2,
        "each observed failed run owns two unreconciled workers"
    );
    let report_path = manifest_path
        .parent()
        .unwrap()
        .join(format!("recovery-{}.json", Uuid::new_v4()));
    let mut report = json!({
        "scope":"real_stopped_worker_recovery_only", "status":"observing",
        "original_manifest":manifest_path,"original_status":"failed","run":run,
        "database":database,"docker_probe":probe.description(),"resources":[],"before":before,
    });
    record(&report_path, &report);
    eprintln!("cleanup-only recovery evidence: {}", report_path.display());
    for env in environments {
        let owner = Ownership {
            attempt: env.attempt.id,
            epoch: env.attempt.epoch,
        };
        assert_eq!(env.backend, "agentbox");
        assert_eq!(env.ownership_name, owner.name());
        let resource = runtime
            .client
            .reconcile(&project.project_id, owner)
            .await
            .unwrap()
            .expect("the real historical resource must still exist");
        assert_eq!(
            resource.status, "stopped",
            "only the already stopped observed workers qualify"
        );
        if let Some(expected) = &env.resource_id {
            assert_eq!(&resource.id, expected);
        }
        let observed = probe
            .inspect(&config.io.operator_home, &resource.id, &owner.name())
            .await;
        assert!(
            observed.present && !observed.running,
            "real Docker worker remains stopped/present"
        );
        let container_id = observed
            .container_id
            .as_deref()
            .expect("actual Docker container ID");
        report["resources"].as_array_mut().unwrap().push(json!({
            "attempt":env.attempt.id,"epoch":env.attempt.epoch,"resource":resource.id,"before":observed,
        }));
        record(&report_path, &report);
        tokio::time::timeout(
            Duration::from_secs(120),
            runtime.reconcile_environment(&threads, &env),
        )
        .await
        .expect("bounded real cleanup observation")
        .expect("production historical cleanup");
        let live = runtime
            .client
            .inspect_owned_live(&project.project_id, owner, &resource.id)
            .await
            .unwrap()
            .expect("no unconsented provider deletion");
        assert_eq!(live.id, resource.id);
        assert_eq!(live.status, "stopped");
        let after = probe
            .inspect_known(&config.io.operator_home, container_id)
            .await;
        assert!(
            after.present && !after.running,
            "the exact real Docker container survives cleanup"
        );
        assert_eq!(after.container_id, observed.container_id);
        assert_eq!(after.daemon_id, observed.daemon_id);
        let c = db.pool.get().await.unwrap();
        let row = c
            .query_one(
                "SELECT resource_id,state,joined FROM fleet_environments WHERE attempt_id=$1",
                &[&env.attempt.id],
            )
            .await
            .unwrap();
        assert_eq!(
            row.get::<_, Option<String>>(0).as_deref(),
            Some(resource.id.as_str())
        );
        assert_eq!(row.get::<_, String>(1), "stopped");
        assert!(row.get::<_, bool>(2));
        report["resources"]
            .as_array_mut()
            .unwrap()
            .last_mut()
            .unwrap()["after"] = json!(after);
        record(&report_path, &report);
    }
    let after = unchanged_work(&db, run).await;
    assert_eq!(
        after, before,
        "cleanup must not replay work, publish, close tasks, collect artifacts, or grant discard consent"
    );
    assert_eq!(
        std::fs::read(&manifest_path).unwrap(),
        original,
        "original failure evidence remains unchanged"
    );
    report["after"] = after;
    report["status"] = json!("passed_cleanup_only");
    record(&report_path, &report);
}
