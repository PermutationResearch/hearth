//! Installation-owned backend composition. Repository prompts cannot choose infrastructure.
use super::heartbox::{HeartboxClient, HeartboxConfig};
use super::store::{Attempt, FleetStore, validate_hash};
use super::transport::{HeartboxCommand, HeartboxIoConfig};
use crate::db::GenericClient;
use crate::sshexec::SshTarget;
use crate::threads::{BoundFleetCommand, FleetTools};
use crate::{Error, Result};
use deadpool_postgres::Pool;
use serde::Deserialize;
use std::collections::HashSet;
use std::sync::Arc;
use uuid::Uuid;

#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FleetProject {
    pub machine: Uuid,
    pub repository: String,
    /// Canonical repository ancestor required before exporting a complete worker bundle.
    pub seed_head: String,
    /// Durable canonical-machine storage, never a disposable worker volume.
    pub artifact_root: String,
}
#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FleetConfig {
    pub heartbox: HeartboxConfig,
    pub projects: Vec<FleetProject>,
    pub lease_secs: i32,
    pub tick_secs: u64,
    #[serde(default = "default_max_workers")]
    pub max_workers: usize,
}
#[derive(Clone)]
pub struct FleetRuntime {
    pub(crate) pool: Pool,
    pub store: FleetStore,
    pub client: HeartboxClient,
    pub(crate) config: FleetConfig,
}
impl FleetRuntime {
    pub fn new(pool: Pool, config: FleetConfig) -> Result<Self> {
        if !(3..=300).contains(&config.lease_secs)
            || !(1..=60).contains(&config.tick_secs)
            || !(1..=32).contains(&config.max_workers)
            || config.projects.is_empty()
        {
            return Err(Error::Invalid(
                "fleet needs qualified projects and bounded lease/tick intervals".into(),
            ));
        }
        let mut seen = HashSet::new();
        for p in &config.projects {
            validate_hash(&p.seed_head)?;
            if p.machine.is_nil()
                || !p.repository.starts_with('/')
                || !p.artifact_root.starts_with('/')
                || p.artifact_root == p.repository
                || p.artifact_root
                    .starts_with(&format!("{}/", p.repository.trim_end_matches('/')))
                || !seen.insert((p.machine, p.repository.clone()))
            {
                return Err(Error::Invalid(
                    "invalid or duplicate fleet project binding".into(),
                ));
            }
        }
        let client = HeartboxClient::new(pool.clone(), config.heartbox.clone())?;
        Ok(Self {
            store: FleetStore::new(pool.clone()),
            pool,
            client,
            config,
        })
    }
    /// Non-secret installation identity, sealed before any remote create.
    pub fn environment_binding(&self, project: &FleetProject) -> String {
        let identity = serde_json::json!({
            "backend": "heartbox",
            "native": self.config.heartbox,
            "machine": project.machine,
            "repository": project.repository,
            "seed": project.seed_head,
            "workspace_layout": "person-home/.heartbox/workspace",
            "artifacts": project.artifact_root,
        });
        crate::tools::sha256_hex(identity.to_string().as_bytes())
    }
    pub fn project(&self, machine: Uuid, repository: &str) -> Result<&FleetProject> {
        self.config
            .projects
            .iter()
            .find(|p| p.machine == machine && p.repository == repository)
            .ok_or_else(|| {
                Error::Conflict(
                    "no qualified Heartbox project is configured for this canonical repository"
                        .into(),
                )
            })
    }
    pub(crate) async fn io_for(&self, user: Uuid) -> Result<HeartboxIoConfig> {
        let c = self.pool.get().await?;
        let r = c
            .query_one("SELECT unix_name,unix_uid FROM users WHERE id=$1", &[&user])
            .await?;
        let login: Option<String> = r.get(0);
        let uid: Option<i32> = r.get(1);
        let (login, uid) = match (login, uid) {
            (Some(n), Some(u)) if u > 0 => (n, u as u32),
            _ => {
                return Err(Error::Conflict(
                    "person must have an admitted Unix identity before fleet execution".into(),
                ));
            }
        };
        let io = HeartboxIoConfig {
            login: login.clone(),
            expected_uid: uid,
            worker_home: crate::people::home(&login),
            workdir: format!("{}/.heartbox/workspace", crate::people::home(&login)),
            timeout_secs: 120,
            max_output_bytes: 4 * 1024 * 1024,
        };
        Ok(io)
    }
}
#[async_trait::async_trait]
impl FleetTools for FleetRuntime {
    fn authorize_observation(&self, machine: Uuid, repository: &str) -> Result<()> {
        self.project(machine, repository).map(|_| ())
    }

    async fn command_for(&self, thread: Uuid) -> Result<Option<BoundFleetCommand>> {
        let c = self.pool.get().await?;
        let row=c.query_opt("SELECT a.id,a.item_id,i.run_id,i.task_id,a.epoch,a.holder,i.paths,r.machine_id,r.repo,r.started_by,e.resource_id,a.worker_thread,t.started_by,t.machine_id FROM fleet_attempts a JOIN fleet_items i ON i.id=a.item_id JOIN fleet_runs r ON r.id=i.run_id LEFT JOIN fleet_environments e ON e.attempt_id=a.id LEFT JOIN threads t ON t.id=$1 WHERE a.id=$1 OR a.worker_thread=$1", &[&thread]).await?;
        drop(c);
        let Some(r) = row else { return Ok(None) };
        let user: Uuid = r.get(9);
        let machine: Uuid = r.get(7);
        if r.get::<_, Option<Uuid>>(11) != Some(thread)
            || r.get::<_, Option<Uuid>>(12) != Some(user)
            || r.get::<_, Option<Uuid>>(13) != Some(machine)
        {
            return Err(Error::Conflict(
                "fleet worker thread is not bound to this person and canonical machine".into(),
            ));
        }
        let a = Attempt {
            id: r.get(0),
            item: r.get(1),
            run: r.get(2),
            task: r.get(3),
            epoch: r.get(4),
            holder: r.get(5),
            paths: r.get(6),
        };
        self.store.ensure_current(&a).await?;
        let repo: String = r.get(8);
        let resource: Option<String> = r.get(10);
        let resource = resource.ok_or_else(|| {
            Error::Conflict("fleet environment has no admitted backend resource".into())
        })?;
        let project = self.project(machine, &repo)?;
        self.store
            .ensure_environment_binding(&a, &self.environment_binding(project))
            .await?;
        let io = self.io_for(user).await?;
        let login = io.login.clone();
        let command = HeartboxCommand::new(
            a,
            self.store.clone(),
            self.client.clone(),
            project.machine,
            resource,
            io,
        )?;
        Ok(Some(BoundFleetCommand {
            command: Arc::new(command),
            target: SshTarget {
                addr: "127.0.0.1:1".parse().expect("constant address"),
                user: login,
                host_key: String::new(),
                certificate: String::new(),
            },
        }))
    }
}

fn default_max_workers() -> usize {
    4
}
