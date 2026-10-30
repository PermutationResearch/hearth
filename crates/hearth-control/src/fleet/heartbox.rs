//! Heartbox: attempt-owned native Hearth machines, with no external sandbox service.
use crate::db::GenericClient;
use crate::registry::Machine;
use crate::sshexec::Output;
use crate::{Error, Result};
use deadpool_postgres::Pool;
use serde::{Deserialize, Serialize};
use std::sync::{Arc, OnceLock, Weak};
use std::time::Duration;
use tokio::sync::watch;
use uuid::Uuid;

mod access;

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct HeartboxConfig {
    /// Operator-prepared, credential-free native guest image.
    pub image: String,
    pub vcpus: u8,
    pub mem_mib: u32,
    pub disk_gib: Option<u32>,
    pub region: Option<String>,
}
impl HeartboxConfig {
    pub fn validate(&self) -> Result<()> {
        crate::service::validate_label("Heartbox image", &self.image)?;
        if self.vcpus == 0
            || self.vcpus > 32
            || !(128..=262144).contains(&self.mem_mib)
            || self.disk_gib.is_some_and(|n| n == 0 || n > 4096)
        {
            return Err(Error::Invalid(
                "Heartbox requires bounded native worker resources".into(),
            ));
        }
        Ok(())
    }
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct Ownership {
    pub attempt: Uuid,
    pub epoch: i64,
}
impl Ownership {
    /// Registry names include the full attempt UUID; epoch is checked in PostgreSQL.
    pub fn name(self) -> String {
        format!("hb-{}", self.attempt.simple())
    }
    pub fn validate(self) -> Result<()> {
        if self.attempt.is_nil() || self.epoch < 1 {
            return Err(Error::Invalid(
                "Heartbox ownership needs an attempt and positive epoch".into(),
            ));
        }
        Ok(())
    }
}

#[derive(Clone, Debug, Serialize)]
pub struct BoxRecord {
    pub id: String,
    pub name: String,
    pub status: String,
}

/// Native create identity is reserved before the host receives a mutation.
#[derive(Clone, Debug)]
pub struct HeartboxCreate {
    pub id: Uuid,
    pub user: Uuid,
    pub team: String,
    pub config: HeartboxConfig,
}

/// Explicit person and resource binding for one bounded authenticated command.
pub struct HeartboxExecution {
    pub user: Uuid,
    pub team: String,
    pub resource: Uuid,
    pub attempt: Uuid,
    pub login: String,
    pub expected_uid: u32,
    pub workdir: String,
    pub argv: Vec<String>,
    pub input: Vec<u8>,
    pub timeout: Duration,
}

/// The application implements this through native Control and its SSH/vsock transport.
#[async_trait::async_trait]
pub trait HeartboxHost: Send + Sync {
    async fn create(&self, request: HeartboxCreate) -> Result<Machine>;
    /// Live host inventory, not a cached registry state. Errors never mean absence.
    async fn observe(&self, user: Uuid, team: &str, id: Uuid) -> Result<Option<Machine>>;
    async fn start(&self, user: Uuid, team: &str, id: Uuid) -> Result<Machine>;
    async fn stop(&self, user: Uuid, team: &str, id: Uuid) -> Result<Machine>;
    async fn destroy(&self, user: Uuid, team: &str, id: Uuid) -> Result<()>;
    async fn execute(
        &self,
        request: HeartboxExecution,
        cancel: &mut watch::Receiver<bool>,
    ) -> Result<Output>;
}

#[derive(Clone)]
pub struct HeartboxClient {
    pool: Pool,
    config: HeartboxConfig,
    host: Arc<OnceLock<Weak<dyn HeartboxHost>>>,
}
impl HeartboxClient {
    pub fn new(pool: Pool, config: HeartboxConfig) -> Result<Self> {
        config.validate()?;
        Ok(Self {
            pool,
            config,
            host: Arc::new(OnceLock::new()),
        })
    }
    pub fn attach(&self, host: Weak<dyn HeartboxHost>) -> Result<()> {
        self.host
            .set(host)
            .map_err(|_| Error::Conflict("Heartbox native host is already attached".into()))
    }
    pub fn host(&self) -> Result<Arc<dyn HeartboxHost>> {
        self.host
            .get()
            .and_then(Weak::upgrade)
            .ok_or_else(|| Error::Conflict("Heartbox native host is not composed".into()))
    }
    pub async fn qualify(&self) -> Result<()> {
        self.config.validate()?;
        self.host().map(|_| ())
    }
    async fn scope(&self, canonical: Uuid, owner: Ownership) -> Result<(Uuid, String)> {
        owner.validate()?;
        let c = self.pool.get().await?;
        let row = c.query_opt("SELECT r.started_by,t.slug FROM fleet_attempts a JOIN fleet_items i ON i.id=a.item_id JOIN fleet_runs r ON r.id=i.run_id JOIN machines m ON m.id=r.machine_id JOIN teams t ON t.id=m.team_id JOIN fleet_environments e ON e.attempt_id=a.id WHERE a.id=$1 AND a.epoch=$2 AND r.machine_id=$3 AND e.backend='heartbox' AND e.ownership_name=$4", &[&owner.attempt,&owner.epoch,&canonical,&owner.name()]).await?.ok_or_else(|| Error::Conflict("Heartbox resource is not bound to this fleet attempt, epoch and canonical machine".into()))?;
        Ok((row.get(0), row.get(1)))
    }
    pub async fn create(&self, canonical: Uuid, owner: Ownership) -> Result<BoxRecord> {
        let (user, team) = self.scope(canonical, owner).await?;
        require_current(&self.pool, owner).await?;
        let host = self.host()?;
        host.create(HeartboxCreate {
            id: owner.attempt,
            user,
            team: team.clone(),
            config: self.config.clone(),
        })
        .await?;
        require_current(&self.pool, owner).await?;
        self.inspect_owned_live(canonical, owner, &owner.attempt.to_string())
            .await?
            .ok_or_else(|| {
                Error::Host("Heartbox create completed without a live native worker".into())
            })
    }
    /// Start is a separate recorded phase so cancellation after create cannot boot a worker.
    pub async fn start_owned(
        &self,
        canonical: Uuid,
        owner: Ownership,
        id: &str,
    ) -> Result<BoxRecord> {
        self.inspect_owned_live(canonical, owner, id)
            .await?
            .ok_or_else(|| Error::NotFound("Heartbox worker is absent before start".into()))?;
        require_current(&self.pool, owner).await?;
        let (user, team) = self.scope(canonical, owner).await?;
        self.host()?.start(user, &team, owner.attempt).await?;
        self.inspect_owned_live(canonical, owner, id)
            .await?
            .filter(|r| r.status == "running")
            .ok_or_else(|| Error::Host("Heartbox start lacks a live running observation".into()))
    }
    pub async fn inspect_owned_live(
        &self,
        canonical: Uuid,
        owner: Ownership,
        id: &str,
    ) -> Result<Option<BoxRecord>> {
        let resource = Uuid::parse_str(id).map_err(|_| {
            Error::Invalid("Heartbox resource requires a native machine UUID".into())
        })?;
        if resource != owner.attempt {
            return Err(Error::Conflict(
                "Heartbox resource belongs to another attempt".into(),
            ));
        }
        let (user, team) = self.scope(canonical, owner).await?;
        let Some(machine) = self.host()?.observe(user, &team, resource).await? else {
            return Ok(None);
        };
        if machine.id != resource
            || machine.name != owner.name()
            || machine.image != self.config.image
            || machine.vcpus != i32::from(self.config.vcpus)
            || machine.mem_mib != self.config.mem_mib as i32
            || self
                .config
                .disk_gib
                .is_some_and(|n| machine.disk_gib != Some(n as i32))
        {
            return Err(Error::Conflict(
                "native Heartbox inventory does not match its recorded identity/image".into(),
            ));
        }
        Ok(Some(BoxRecord {
            id: resource.to_string(),
            name: machine.name,
            status: machine.state,
        }))
    }
    pub async fn locate_creation(
        &self,
        canonical: Uuid,
        owner: Ownership,
    ) -> Result<Option<BoxRecord>> {
        self.inspect_owned_live(canonical, owner, &owner.attempt.to_string())
            .await
    }
    pub async fn stop_owned(&self, canonical: Uuid, owner: Ownership, id: &str) -> Result<()> {
        self.inspect_owned_live(canonical, owner, id)
            .await?
            .ok_or_else(|| {
                Error::NotFound("Heartbox worker is absent; reconcile cleanup".into())
            })?;
        let (user, team) = self.scope(canonical, owner).await?;
        self.host()?.stop(user, &team, owner.attempt).await?;
        Ok(())
    }
    pub async fn destroy_owned(&self, canonical: Uuid, owner: Ownership, id: &str) -> Result<()> {
        if Uuid::parse_str(id).ok() != Some(owner.attempt) {
            return Err(Error::Conflict(
                "Heartbox resource belongs to another attempt".into(),
            ));
        }
        self.inspect_owned_live(canonical, owner, id).await?;
        let (user, team) = self.scope(canonical, owner).await?;
        self.host()?.destroy(user, &team, owner.attempt).await
    }
    pub async fn execute(
        &self,
        canonical: Uuid,
        owner: Ownership,
        id: &str,
        mut request: HeartboxExecution,
        cancel: &mut watch::Receiver<bool>,
    ) -> Result<Output> {
        let live = self
            .inspect_owned_live(canonical, owner, id)
            .await?
            .ok_or_else(|| Error::NotFound("Heartbox worker is absent".into()))?;
        if live.status != "running" {
            return Err(Error::Conflict("Heartbox worker is not running".into()));
        }
        let (user, team) = self.scope(canonical, owner).await?;
        request.user = user;
        request.team = team;
        request.resource = owner.attempt;
        request.attempt = owner.attempt;
        self.host()?.execute(request, cancel).await
    }
}

/// Reuse the fleet's complete lease/access decision before a native execution effect.
pub(crate) async fn require_current(pool: &Pool, owner: Ownership) -> Result<()> {
    owner.validate()?;
    let c = pool.get().await?;
    let row = c.query_opt("SELECT a.id,a.item_id,i.run_id,i.task_id,a.epoch,a.holder,i.paths FROM fleet_attempts a JOIN fleet_items i ON i.id=a.item_id WHERE a.id=$1 AND a.epoch=$2", &[&owner.attempt,&owner.epoch]).await?.ok_or_else(|| Error::Conflict("Heartbox attempt generation is no longer current".into()))?;
    let attempt = super::store::Attempt {
        id: row.get(0),
        item: row.get(1),
        run: row.get(2),
        task: row.get(3),
        epoch: row.get(4),
        holder: row.get(5),
        paths: row.get(6),
    };
    drop(c);
    super::store::FleetStore::new(pool.clone())
        .ensure_current(&attempt)
        .await
}
