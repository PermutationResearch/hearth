//! Control plane operations. Each one:
//! 1. looks up who is asking and their roles,
//! 2. calls [`authorize`] (a denial is audited and stops here, before any
//!    host is contacted),
//! 3. asks the host to act,
//! 4. writes back what the host reports, and
//! 5. audits the outcome.

use std::collections::HashMap;
use std::sync::{Arc, Mutex as StdMutex};

use deadpool_postgres::Pool;
use serde_json::{Value, json};
use tokio::sync::Mutex as AsyncMutex;
use tokio_postgres::GenericClient;
use uuid::Uuid;

use crate::audit::{self, Event, Outcome};
use crate::authz::{Action, Decision, MachineRole, Subject, TeamRole, authorize};
use crate::hostrpc::HostRpc;
use crate::principal::Principal;
use crate::registry::{self, Host, MACHINE_COLUMNS, Machine, Team};
use crate::secret::random_bytes;
use crate::sshca::{SshCa, VALID_AFTER_SECS, VALID_BEFORE_SECS, validate_user_key};
use crate::{Error, Result};

pub struct Control<R: HostRpc> {
    pool: Pool,
    rpc: R,
    ssh_ca: Option<SshCa>,
    activity: Arc<Activity>,
}

/// Open tunnels per machine, and one lock per machine that serializes waking
/// it against stopping it for idleness. In memory: one control plane per
/// installation (D3); a restart forgets open tunnels, which close with it.
#[derive(Default)]
pub struct Activity {
    open: StdMutex<HashMap<Uuid, usize>>,
    locks: StdMutex<HashMap<Uuid, Arc<AsyncMutex<()>>>>,
}

impl Activity {
    fn lock_for(&self, machine: Uuid) -> Arc<AsyncMutex<()>> {
        self.locks
            .lock()
            .unwrap()
            .entry(machine)
            .or_default()
            .clone()
    }

    pub fn open_count(&self, machine: Uuid) -> usize {
        self.open
            .lock()
            .unwrap()
            .get(&machine)
            .copied()
            .unwrap_or(0)
    }

    fn open_machines(&self) -> Vec<Uuid> {
        self.open
            .lock()
            .unwrap()
            .iter()
            .filter(|(_, n)| **n > 0)
            .map(|(id, _)| *id)
            .collect()
    }

    fn opened(&self, machine: Uuid) {
        *self.open.lock().unwrap().entry(machine).or_default() += 1;
    }

    fn closed(&self, machine: Uuid) {
        let mut open = self.open.lock().unwrap();
        if let Some(n) = open.get_mut(&machine) {
            *n = n.saturating_sub(1);
            if *n == 0 {
                open.remove(&machine);
            }
        }
    }
}

/// One open tunnel. It counts as activity until [`TunnelTicket::close`]
/// (or drop), which also records the time it closed.
pub struct TunnelTicket {
    pub machine_id: Uuid,
    pub guest_addr: std::net::SocketAddr,
    activity: Arc<Activity>,
    pool: Pool,
    closed: bool,
}

impl TunnelTicket {
    pub async fn close(mut self) {
        self.closed = true;
        self.activity.closed(self.machine_id);
        if let Ok(client) = self.pool.get().await {
            let _ = client
                .execute(
                    "UPDATE machines SET last_activity_at = clock_timestamp() WHERE id = $1",
                    &[&self.machine_id],
                )
                .await;
        }
    }
}

impl Drop for TunnelTicket {
    fn drop(&mut self) {
        if !self.closed {
            self.activity.closed(self.machine_id);
        }
    }
}

/// What `hearth ssh` needs to reach a machine: a fresh certificate, the host
/// key to pin, and where to connect.
#[derive(Clone, Debug, serde::Serialize)]
pub struct IssuedCertificate {
    pub certificate: String,
    pub principal: String,
    /// Serialized as a string: 63-bit serials do not survive JavaScript numbers.
    #[serde(serialize_with = "u64_as_string")]
    pub serial: u64,
    pub valid_before_unix: i64,
    pub host_alias: String,
    pub host_key: Option<String>,
    pub guest_ip: Option<String>,
    pub state: String,
}

#[derive(Clone, Debug, serde::Serialize)]
pub struct Member {
    pub email: Option<String>,
    pub display_name: Option<String>,
    pub role: String,
    pub added_at_unix: i64,
}

#[derive(Clone, Debug, Default)]
pub struct AuditFilter {
    /// A machine's current name in the team.
    pub machine: Option<String>,
    /// An actor's email.
    pub actor: Option<String>,
    /// `ok`, `denied` or `failed`.
    pub outcome: Option<String>,
    /// Rows with an id below this (the previous page's `next_before`).
    pub before: Option<i64>,
    pub limit: i64,
}

#[derive(Clone, Debug, serde::Serialize)]
pub struct AuditPage {
    pub rows: Vec<Value>,
    /// Pass as `before` for the next page; absent on the last one.
    pub next_before: Option<i64>,
}

#[derive(Clone, Debug, serde::Serialize)]
pub struct Membership {
    pub slug: String,
    pub name: String,
    pub role: String,
}

#[derive(Clone, Debug)]
pub struct NewMachine {
    pub name: String,
    pub image: String,
    pub vcpus: u8,
    pub mem_mib: u32,
    pub disk_gib: Option<u32>,
}

#[derive(Clone, Debug)]
pub struct HostEnrollment {
    pub name: String,
    pub ssh_user: String,
    pub ssh_address: String,
    pub ssh_port: u16,
    pub ssh_host_key: String,
    pub region: String,
    pub arch: String,
}

#[derive(Clone, Copy, Debug, Default)]
pub struct MachineResize {
    pub vcpus: Option<u8>,
    pub mem_mib: Option<u32>,
    pub disk_gib: Option<u32>,
}

/// What an operation is about, for authorization and the audit row.
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct Target {
    pub(crate) team: Option<Uuid>,
    pub(crate) machine: Option<Uuid>,
    pub(crate) host: Option<Uuid>,
}

impl<R: HostRpc> Control<R> {
    pub fn new(pool: Pool, rpc: R) -> Self {
        Control {
            pool,
            rpc,
            ssh_ca: None,
            activity: Arc::new(Activity::default()),
        }
    }

    /// With a CA, new machines trust it for their own principal, and
    /// [`Control::issue_ssh_certificate`] can sign for them.
    pub fn with_ssh_ca(mut self, ca: SshCa) -> Self {
        self.ssh_ca = Some(ca);
        self
    }

    /// The `cert_access` a machine named `host_name` on its host gets.
    fn cert_access(&self, host_name: &str) -> Value {
        match &self.ssh_ca {
            Some(ca) => json!({"user_ca": ca.public_key(), "principals": [host_name]}),
            None => Value::Null,
        }
    }

    pub fn rpc(&self) -> &R {
        &self.rpc
    }

    pub fn activity(&self) -> &Activity {
        &self.activity
    }

    // ---- teams and members ---------------------------------------------

    pub async fn create_team(&self, who: &Principal, slug: &str, name: &str) -> Result<Team> {
        validate_label("team", slug)?;
        self.require(who, Action::CreateTeam, Target::default())
            .await?;
        let client = self.pool.get().await?;
        let team = Team {
            id: Uuid::new_v4(),
            slug: slug.to_string(),
            name: name.to_string(),
        };
        let inserted = client
            .execute(
                "INSERT INTO teams (id, slug, name) VALUES ($1, $2, $3)",
                &[&team.id, &team.slug, &team.name],
            )
            .await;
        if let Err(err) = inserted {
            let err = conflict_as(Error::from(err), format!("team {slug} already exists"));
            self.audit(
                who,
                Action::CreateTeam,
                Outcome::Failed,
                Target::default(),
                json!({"slug": slug, "error": err.message()}),
            )
            .await?;
            return Err(err);
        }
        // A user who creates a team owns it; the local admin adds owners itself.
        if let Some(user) = who.user_id() {
            client
                .execute(
                    "INSERT INTO team_members (team_id, user_id, role) VALUES ($1, $2, 'owner')",
                    &[&team.id, &user],
                )
                .await?;
        }
        let target = Target {
            team: Some(team.id),
            ..Target::default()
        };
        self.audit(
            who,
            Action::CreateTeam,
            Outcome::Ok,
            target,
            json!({"slug": slug}),
        )
        .await?;
        Ok(team)
    }

    /// Add someone to a team. People already in the team are refused: their
    /// role changes through [`Control::set_member_role`], which enforces the
    /// owner rules.
    pub async fn add_member(
        &self,
        who: &Principal,
        team_slug: &str,
        user: Uuid,
        role: TeamRole,
    ) -> Result<()> {
        let team = self.visible_team(who, team_slug).await?;
        let target = Target {
            team: Some(team.id),
            ..Target::default()
        };
        self.require(who, Action::ManageMembers, target).await?;
        let client = self.pool.get().await?;
        if role == TeamRole::Owner {
            self.require_owner_rights(&**client, who, team.id, target)
                .await?;
        }
        let inserted = client
            .execute(
                "INSERT INTO team_members (team_id, user_id, role) VALUES ($1, $2, $3)
                 ON CONFLICT (team_id, user_id) DO NOTHING",
                &[&team.id, &user, &registry::team_role_str(role)],
            )
            .await
            .map_err(|e| match e.code() {
                Some(c) if *c == tokio_postgres::error::SqlState::FOREIGN_KEY_VIOLATION => {
                    Error::NotFound(format!("no user {user}"))
                }
                _ => Error::from(e),
            })?;
        if inserted == 0 {
            return Err(Error::Conflict(
                "already a member of this team; change their role instead".into(),
            ));
        }
        self.audit(
            who,
            Action::ManageMembers,
            Outcome::Ok,
            target,
            json!({"user": user, "role": registry::team_role_str(role)}),
        )
        .await
    }

    /// Members of a team, for anyone in it.
    pub async fn list_members(&self, who: &Principal, team_slug: &str) -> Result<Vec<Member>> {
        let team = self.visible_team(who, team_slug).await?;
        let target = Target {
            team: Some(team.id),
            ..Target::default()
        };
        self.require(who, Action::ViewTeam, target).await?;
        let client = self.pool.get().await?;
        let rows = client
            .query(
                "SELECT u.email, u.display_name, m.role, extract(epoch FROM m.added_at)::bigint
                 FROM team_members m JOIN users u ON u.id = m.user_id
                 WHERE m.team_id = $1
                 ORDER BY CASE m.role WHEN 'owner' THEN 0 WHEN 'admin' THEN 1 ELSE 2 END, lower(u.email)",
                &[&team.id],
            )
            .await?;
        Ok(rows
            .iter()
            .map(|r| Member {
                email: r.get(0),
                display_name: r.get(1),
                role: r.get(2),
                added_at_unix: r.get(3),
            })
            .collect())
    }

    /// Change a member's role. Granting or taking away `owner` needs an owner,
    /// and the team's last owner cannot be demoted.
    pub async fn set_member_role(
        &self,
        who: &Principal,
        team_slug: &str,
        user: Uuid,
        role: TeamRole,
    ) -> Result<()> {
        self.change_membership(who, team_slug, user, Some(role))
            .await
    }

    /// Remove someone from a team, together with their grants on its
    /// machines (so re-adding them later grants nothing by surprise). The
    /// last owner cannot be removed.
    pub async fn remove_member(&self, who: &Principal, team_slug: &str, user: Uuid) -> Result<()> {
        self.change_membership(who, team_slug, user, None).await
    }

    async fn change_membership(
        &self,
        who: &Principal,
        team_slug: &str,
        user: Uuid,
        new_role: Option<TeamRole>,
    ) -> Result<()> {
        let team = self.visible_team(who, team_slug).await?;
        let target = Target {
            team: Some(team.id),
            ..Target::default()
        };
        self.require(who, Action::ManageMembers, target).await?;
        let mut client = self.pool.get().await?;
        let tx = client.transaction().await?;
        // Lock the team's memberships so two changes cannot both remove "the
        // other" owner.
        let roles: Vec<(Uuid, String)> = tx
            .query(
                "SELECT user_id, role FROM team_members WHERE team_id = $1 FOR UPDATE",
                &[&team.id],
            )
            .await?
            .iter()
            .map(|r| (r.get(0), r.get(1)))
            .collect();
        let current = roles
            .iter()
            .find(|(id, _)| *id == user)
            .map(|(_, role)| registry::parse_team_role(role))
            .ok_or_else(|| Error::NotFound("not a member of this team".into()))?;
        if current == TeamRole::Owner || new_role == Some(TeamRole::Owner) {
            self.require_owner_rights(&*tx, who, team.id, target)
                .await?;
        }
        let owners = roles.iter().filter(|(_, r)| r == "owner").count();
        if current == TeamRole::Owner && new_role != Some(TeamRole::Owner) && owners <= 1 {
            return Err(Error::Conflict(
                "a team must keep at least one owner".into(),
            ));
        }
        match new_role {
            Some(role) => {
                tx.execute(
                    "UPDATE team_members SET role = $3 WHERE team_id = $1 AND user_id = $2",
                    &[&team.id, &user, &registry::team_role_str(role)],
                )
                .await?;
            }
            None => {
                tx.execute(
                    "DELETE FROM machine_grants WHERE user_id = $1
                       AND machine_id IN (SELECT id FROM machines WHERE team_id = $2)",
                    &[&user, &team.id],
                )
                .await?;
                tx.execute(
                    "DELETE FROM team_members WHERE team_id = $1 AND user_id = $2",
                    &[&team.id, &user],
                )
                .await?;
            }
        }
        tx.commit().await?;
        let detail = match new_role {
            Some(role) => json!({"user": user, "role": registry::team_role_str(role)}),
            None => json!({"user": user, "removed": true}),
        };
        self.audit(who, Action::ManageMembers, Outcome::Ok, target, detail)
            .await
    }

    /// Only an owner (or the local admin) may make or unmake owners.
    async fn require_owner_rights(
        &self,
        client: &impl GenericClient,
        who: &Principal,
        team: Uuid,
        target: Target,
    ) -> Result<()> {
        let allowed = match who {
            Principal::LocalAdmin => true,
            Principal::User { id, .. } => {
                registry::team_role(client, team, *id).await? == Some(TeamRole::Owner)
            }
            Principal::System => false,
        };
        if allowed {
            return Ok(());
        }
        self.audit(
            who,
            Action::ManageMembers,
            Outcome::Denied,
            target,
            json!({"needs": "owner"}),
        )
        .await?;
        Err(Error::Denied(
            "only a team owner can grant or remove the owner role".into(),
        ))
    }

    /// Teams the caller belongs to, with their role.
    pub async fn my_teams(&self, who: &Principal) -> Result<Vec<Membership>> {
        let Some(user) = who.user_id() else {
            return Ok(Vec::new());
        };
        let client = self.pool.get().await?;
        let rows = client
            .query(
                "SELECT t.slug, t.name, m.role FROM team_members m JOIN teams t ON t.id = m.team_id
                 WHERE m.user_id = $1 ORDER BY t.slug",
                &[&user],
            )
            .await?;
        Ok(rows
            .iter()
            .map(|r| Membership {
                slug: r.get(0),
                name: r.get(1),
                role: r.get(2),
            })
            .collect())
    }

    /// The user with this email. People are added by email because that is
    /// what a teammate knows; they must have signed in once to exist.
    pub async fn user_by_email(&self, email: &str) -> Result<Uuid> {
        let client = self.pool.get().await?;
        let rows = client
            .query(
                "SELECT id FROM users WHERE lower(email) = lower($1)",
                &[&email],
            )
            .await?;
        match rows.as_slice() {
            [row] => Ok(row.get(0)),
            [] => Err(Error::NotFound(format!(
                "no user with email {email}; they must sign in once first"
            ))),
            _ => Err(Error::Conflict(format!(
                "more than one user has email {email}"
            ))),
        }
    }

    /// Audit rows for a team, newest first, filtered and paged by id. Team
    /// admins only.
    pub async fn audit_log(
        &self,
        who: &Principal,
        team_slug: &str,
        filter: &AuditFilter,
    ) -> Result<AuditPage> {
        let team = self.visible_team(who, team_slug).await?;
        let target = Target {
            team: Some(team.id),
            ..Target::default()
        };
        self.require(who, Action::ViewAudit, target).await?;
        if let Some(outcome) = &filter.outcome
            && !matches!(outcome.as_str(), "ok" | "denied" | "failed")
        {
            return Err(Error::Invalid("outcome is ok, denied or failed".into()));
        }
        let client = self.pool.get().await?;
        let machine = match &filter.machine {
            Some(name) => Some(
                registry::machine_by_name(&**client, team.id, name)
                    .await?
                    .ok_or_else(|| Error::NotFound(format!("no machine {team_slug}/{name}")))?
                    .id,
            ),
            None => None,
        };
        let limit = filter.limit.clamp(1, 500);
        let rows = client
            .query(
                "SELECT a.id, extract(epoch FROM a.at)::bigint, a.actor_kind, u.email, a.action,
                        m.name, a.outcome, a.detail
                 FROM audit_events a
                 LEFT JOIN users u ON u.id = a.actor_user_id
                 LEFT JOIN machines m ON m.id = a.machine_id
                 WHERE a.team_id = $1
                   AND ($2::uuid IS NULL OR a.machine_id = $2)
                   AND ($3::text IS NULL OR lower(u.email) = lower($3))
                   AND ($4::text IS NULL OR a.outcome = $4)
                   AND ($5::bigint IS NULL OR a.id < $5)
                 ORDER BY a.id DESC LIMIT $6",
                &[
                    &team.id,
                    &machine,
                    &filter.actor,
                    &filter.outcome,
                    &filter.before,
                    &limit,
                ],
            )
            .await?;
        let next_before = if rows.len() as i64 == limit {
            rows.last().map(|r| r.get::<_, i64>(0))
        } else {
            None
        };
        Ok(AuditPage {
            rows: rows
                .iter()
                .map(|r| {
                    json!({
                        "id": r.get::<_, i64>(0),
                        "at_unix": r.get::<_, i64>(1),
                        "actor_kind": r.get::<_, String>(2),
                        "actor_email": r.get::<_, Option<String>>(3),
                        "action": r.get::<_, String>(4),
                        "machine": r.get::<_, Option<String>>(5),
                        "outcome": r.get::<_, String>(6),
                        "detail": r.get::<_, Value>(7),
                    })
                })
                .collect(),
            next_before,
        })
    }

    // ---- hosts -----------------------------------------------------------

    pub async fn enroll_host(&self, who: &Principal, req: &HostEnrollment) -> Result<Host> {
        validate_label("host", &req.name)?;
        // A key file ends with a newline; one in the middle is an injection.
        validate_host_key(req.ssh_host_key.trim())?;
        self.require(who, Action::EnrollHost, Target::default())
            .await?;
        let client = self.pool.get().await?;
        let id = Uuid::new_v4();
        let port = i32::from(req.ssh_port);
        client
            .execute(
                "INSERT INTO hosts (id, name, ssh_user, ssh_address, ssh_port, ssh_host_key, region, arch)
                 VALUES ($1, $2, $3, $4, $5, $6, $7, $8)",
                &[&id, &req.name, &req.ssh_user, &req.ssh_address, &port, &req.ssh_host_key.trim(), &req.region, &req.arch],
            )
            .await
            .map_err(|e| match e.code() {
                Some(c) if *c == tokio_postgres::error::SqlState::CHECK_VIOLATION => {
                    Error::Invalid(format!("host enrollment rejected: {e}"))
                }
                _ => conflict_as(Error::from(e), format!("host {} already exists", req.name)),
            })?;
        let target = Target {
            host: Some(id),
            ..Target::default()
        };
        self.audit(
            who,
            Action::EnrollHost,
            Outcome::Ok,
            target,
            json!({"name": req.name, "address": req.ssh_address}),
        )
        .await?;
        registry::host_by_id(&**client, id)
            .await?
            .ok_or_else(|| Error::Internal("host vanished after insert".into()))
    }

    /// Round-trip to the host (list its images) and record that it answered.
    pub async fn check_host(&self, who: &Principal, name: &str) -> Result<Value> {
        self.require(who, Action::EnrollHost, Target::default())
            .await?;
        let client = self.pool.get().await?;
        let host = registry::host_by_name(&**client, name)
            .await?
            .ok_or_else(|| Error::NotFound(format!("no host {name}")))?;
        let images = self.rpc.call(&host, &json!({"op": "images"})).await?;
        client
            .execute(
                "UPDATE hosts SET last_checked_at = clock_timestamp() WHERE id = $1",
                &[&host.id],
            )
            .await?;
        Ok(images)
    }

    // ---- machines --------------------------------------------------------

    pub async fn create_machine(
        &self,
        who: &Principal,
        team_slug: &str,
        req: &NewMachine,
    ) -> Result<Machine> {
        validate_label("machine", &req.name)?;
        let team = self.visible_team(who, team_slug).await?;
        let target = Target {
            team: Some(team.id),
            ..Target::default()
        };
        self.require(who, Action::CreateMachine, target).await?;

        let client = self.pool.get().await?;
        let host = registry::hosts(&**client)
            .await?
            .into_iter()
            .next()
            .ok_or_else(|| Error::Invalid("no host is enrolled".into()))?;
        let id = Uuid::new_v4();
        let host_name = host_machine_name(id);
        self.reserve_machine(
            &client, who, id, &team, &req.name, &host, &host_name, req, None,
        )
        .await?;
        let target = Target {
            machine: Some(id),
            host: Some(host.id),
            ..target
        };

        let request = json!({
            "op": "create",
            "name": host_name,
            "image": req.image,
            "vcpus": req.vcpus,
            "mem_mib": req.mem_mib,
            "disk_gib": req.disk_gib,
            "cert_access": self.cert_access(&host_name),
        });
        match self.rpc.call(&host, &request).await {
            Ok(view) => {
                let machine = self.write_back(&client, id, &view).await?;
                self.audit(
                    who,
                    Action::CreateMachine,
                    Outcome::Ok,
                    target,
                    json!({"name": req.name, "image": req.image}),
                )
                .await?;
                Ok(machine)
            }
            Err(err) => {
                client
                    .execute("DELETE FROM machines WHERE id = $1", &[&id])
                    .await?;
                self.audit(
                    who,
                    Action::CreateMachine,
                    Outcome::Failed,
                    target,
                    json!({"name": req.name, "error": err.message()}),
                )
                .await?;
                Err(err)
            }
        }
    }

    pub async fn start_machine(&self, who: &Principal, team: &str, name: &str) -> Result<Machine> {
        let (machine, host, target) = self.machine_for(who, team, name, Action::Start).await?;
        let reply = self
            .host_call(
                who,
                Action::Start,
                target,
                &host,
                json!({"op": "start", "name": machine.host_machine_name}),
            )
            .await?;
        self.finish(who, Action::Start, target, machine.id, &reply)
            .await
    }

    pub async fn stop_machine(&self, who: &Principal, team: &str, name: &str) -> Result<Machine> {
        let (machine, host, target) = self.machine_for(who, team, name, Action::Stop).await?;
        let reply = self
            .host_call(
                who,
                Action::Stop,
                target,
                &host,
                json!({"op": "stop", "name": machine.host_machine_name}),
            )
            .await?;
        let view = reply.get("machine").cloned().unwrap_or(Value::Null);
        self.finish(who, Action::Stop, target, machine.id, &view)
            .await
    }

    pub async fn resize_machine(
        &self,
        who: &Principal,
        team: &str,
        name: &str,
        resize: MachineResize,
    ) -> Result<Machine> {
        if resize.vcpus.is_none() && resize.mem_mib.is_none() && resize.disk_gib.is_none() {
            return Err(Error::Invalid("nothing to resize".into()));
        }
        let (machine, host, target) = self.machine_for(who, team, name, Action::Resize).await?;
        let request = json!({
            "op": "resize",
            "name": machine.host_machine_name,
            "vcpus": resize.vcpus,
            "mem_mib": resize.mem_mib,
            "disk_gib": resize.disk_gib,
        });
        let reply = self
            .host_call(who, Action::Resize, target, &host, request)
            .await?;
        self.finish(who, Action::Resize, target, machine.id, &reply)
            .await
    }

    /// The clone lands on the source's host (it is a ZFS clone there).
    pub async fn clone_machine(
        &self,
        who: &Principal,
        team_slug: &str,
        source: &str,
        new_name: &str,
    ) -> Result<Machine> {
        validate_label("machine", new_name)?;
        let (src, host, src_target) = self
            .machine_for(who, team_slug, source, Action::Clone)
            .await?;
        let team = self.visible_team(who, team_slug).await?;
        let client = self.pool.get().await?;
        let id = Uuid::new_v4();
        let host_name = host_machine_name(id);
        let spec = NewMachine {
            name: new_name.to_string(),
            image: src.image.clone(),
            vcpus: u8::try_from(src.vcpus).unwrap_or(1),
            mem_mib: u32::try_from(src.mem_mib).unwrap_or(128),
            disk_gib: src.disk_gib.and_then(|d| u32::try_from(d).ok()),
        };
        self.reserve_machine(
            &client,
            who,
            id,
            &team,
            new_name,
            &host,
            &host_name,
            &spec,
            Some(src.id),
        )
        .await?;
        let target = Target {
            machine: Some(id),
            ..src_target
        };
        // The clone gets its own principal; it never inherits the source's.
        let request = json!({
            "op": "clone",
            "source": src.host_machine_name,
            "target": host_name,
            "cert_access": self.cert_access(&host_name),
        });
        match self.rpc.call(&host, &request).await {
            Ok(view) => {
                let machine = self.write_back(&client, id, &view).await?;
                self.audit(
                    who,
                    Action::Clone,
                    Outcome::Ok,
                    target,
                    json!({"source": source, "name": new_name}),
                )
                .await?;
                Ok(machine)
            }
            Err(err) => {
                client
                    .execute("DELETE FROM machines WHERE id = $1", &[&id])
                    .await?;
                self.audit(
                    who,
                    Action::Clone,
                    Outcome::Failed,
                    target,
                    json!({"source": source, "name": new_name, "error": err.message()}),
                )
                .await?;
                Err(err)
            }
        }
    }

    pub async fn delete_machine(&self, who: &Principal, team: &str, name: &str) -> Result<()> {
        let (machine, host, target) = self.machine_for(who, team, name, Action::Delete).await?;
        self.host_call(
            who,
            Action::Delete,
            target,
            &host,
            json!({"op": "delete", "name": machine.host_machine_name}),
        )
        .await?;
        let client = self.pool.get().await?;
        client
            .execute("DELETE FROM machines WHERE id = $1", &[&machine.id])
            .await?;
        self.audit(
            who,
            Action::Delete,
            Outcome::Ok,
            target,
            json!({"name": name}),
        )
        .await
    }

    /// Sign `public_key` for one machine, for five minutes. Needs
    /// `machine.ssh` (editor or above). Every certificate is recorded.
    pub async fn issue_ssh_certificate(
        &self,
        who: &Principal,
        team: &str,
        name: &str,
        public_key: &str,
    ) -> Result<IssuedCertificate> {
        self.issue_certificate(who, team, name, public_key, None)
            .await
    }

    /// A certificate for the control plane's agent key, acting for `who` in a
    /// thread: the same checks and record as a person's, with the thread and
    /// call in its key id so sshd logs and the record show which call it was.
    pub async fn issue_agent_certificate(
        &self,
        who: &Principal,
        team: &str,
        name: &str,
        public_key: &str,
        thread: uuid::Uuid,
        call: &str,
    ) -> Result<IssuedCertificate> {
        let call: String = call
            .chars()
            .filter(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
            .take(80)
            .collect();
        let note = format!("thread={thread} call={call}");
        self.issue_certificate(who, team, name, public_key, Some(&note))
            .await
    }

    async fn issue_certificate(
        &self,
        who: &Principal,
        team: &str,
        name: &str,
        public_key: &str,
        note: Option<&str>,
    ) -> Result<IssuedCertificate> {
        let ca = self
            .ssh_ca
            .as_ref()
            .ok_or_else(|| Error::Invalid("this control plane has no SSH CA".into()))?;
        validate_user_key(public_key)?;
        let (machine, _host, target) = self.machine_for(who, team, name, Action::Ssh).await?;
        if machine.state == "creating" {
            return Err(Error::Conflict(format!(
                "{team}/{name} is still being created"
            )));
        }
        let user = who
            .user_id()
            .ok_or_else(|| Error::Denied("only users receive SSH certificates".into()))?;
        let client = self.pool.get().await?;
        let email: Option<String> = client
            .query_opt("SELECT email FROM users WHERE id = $1", &[&user])
            .await?
            .and_then(|r| r.get(0));
        let serial = random_serial()?;
        let who_text: String = email
            .unwrap_or_else(|| user.to_string())
            .chars()
            .filter(|c| c.is_ascii_graphic())
            .take(120)
            .collect();
        let mut key_id = format!("hearth user={who_text} machine={team}/{name} serial={serial}");
        if let Some(note) = note {
            key_id.push(' ');
            key_id.push_str(note);
        }
        let signed = ca
            .sign(public_key, &key_id, &machine.host_machine_name, serial)
            .await?;
        let row = client
            .query_one(
                "INSERT INTO ssh_certificates
                    (id, serial, user_id, machine_id, principal, key_id, key_fingerprint, valid_after, valid_before)
                 VALUES ($1, $2, $3, $4, $5, $6, $7,
                         clock_timestamp() + make_interval(secs => $8),
                         clock_timestamp() + make_interval(secs => $9))
                 RETURNING extract(epoch FROM valid_before)::bigint",
                &[
                    &Uuid::new_v4(),
                    &(serial as i64),
                    &user,
                    &machine.id,
                    &machine.host_machine_name,
                    &key_id,
                    &signed.fingerprint,
                    &(VALID_AFTER_SECS as f64),
                    &(VALID_BEFORE_SECS as f64),
                ],
            )
            .await?;
        self.audit(
            who,
            Action::Ssh,
            Outcome::Ok,
            target,
            json!({"serial": serial.to_string(), "fingerprint": signed.fingerprint}),
        )
        .await?;
        Ok(IssuedCertificate {
            certificate: signed.certificate,
            principal: machine.host_machine_name,
            serial,
            valid_before_unix: row.get(0),
            host_alias: format!("{name}.{team}.hearth"),
            host_key: machine.guest_host_key,
            guest_ip: machine.guest_ip,
            state: machine.state,
        })
    }

    /// Open a tunnel to a machine's SSH port: needs `machine.ssh`. A stopped
    /// machine is started first (audited as a start with reason "wake"). The
    /// returned ticket keeps the machine from being stopped for idleness.
    pub async fn open_tunnel(
        &self,
        who: &Principal,
        team: &str,
        name: &str,
    ) -> Result<TunnelTicket> {
        let (machine, host, target) = self.machine_for(who, team, name, Action::Ssh).await?;
        let lock = self.activity.lock_for(machine.id);
        let _serial = lock.lock().await;
        self.activity.opened(machine.id);
        let mut ticket = TunnelTicket {
            machine_id: machine.id,
            guest_addr: std::net::SocketAddr::from(([0, 0, 0, 0], 22)),
            activity: self.activity.clone(),
            pool: self.pool.clone(),
            closed: false,
        };
        let client = self.pool.get().await?;
        // Ask the host, not the cache: a VMM that crashed shows as stopped
        // there, and gets started instead of dialled.
        let shown = self
            .host_call(
                who,
                Action::Ssh,
                target,
                &host,
                json!({"op": "show", "name": machine.host_machine_name}),
            )
            .await?;
        let current = self.write_back(&client, machine.id, &shown).await?;
        let running = match current.state.as_str() {
            "running" => current,
            "creating" => {
                return Err(Error::Conflict(format!(
                    "{team}/{name} is still being created"
                )));
            }
            _ => {
                let reply = self
                    .host_call(
                        who,
                        Action::Start,
                        target,
                        &host,
                        json!({"op": "start", "name": current.host_machine_name}),
                    )
                    .await?;
                let woken = self.write_back(&client, current.id, &reply).await?;
                self.audit(
                    who,
                    Action::Start,
                    Outcome::Ok,
                    target,
                    json!({"reason": "wake"}),
                )
                .await?;
                woken
            }
        };
        let ip: std::net::Ipv4Addr = running
            .guest_ip
            .as_deref()
            .and_then(|ip| ip.parse().ok())
            .ok_or_else(|| Error::Host(format!("{team}/{name} has no address")))?;
        ticket.guest_addr = std::net::SocketAddr::from((ip, 22));
        client
            .execute(
                "UPDATE machines SET last_activity_at = clock_timestamp() WHERE id = $1",
                &[&machine.id],
            )
            .await?;
        self.audit(
            who,
            Action::Ssh,
            Outcome::Ok,
            target,
            json!({"tunnel": "open"}),
        )
        .await?;
        Ok(ticket)
    }

    /// Stop running machines that nobody is using: no open tunnel, and both
    /// their last tunnel activity and their last state change older than
    /// their `idle_stop_minutes`. Returns the machines stopped.
    pub async fn idle_sweep(&self) -> Result<Vec<Uuid>> {
        let client = self.pool.get().await?;
        let idle = |extra: &str| {
            format!(
                "SELECT {MACHINE_COLUMNS} FROM machines
                 WHERE state = 'running'
                   AND GREATEST(COALESCE(last_activity_at, created_at), COALESCE(state_checked_at, created_at))
                       < clock_timestamp() - make_interval(mins => idle_stop_minutes)
                   {extra}"
            )
        };
        let open = self.activity.open_machines();
        let candidates: Vec<Machine> = client
            .query(&idle("AND NOT (id = ANY($1))"), &[&open])
            .await?
            .iter()
            .map(Machine::from_row)
            .collect();
        let mut stopped = Vec::new();
        for candidate in candidates {
            let lock = self.activity.lock_for(candidate.id);
            let _serial = lock.lock().await;
            // A tunnel may have opened, or the machine changed, while we waited.
            if self.activity.open_count(candidate.id) > 0 {
                continue;
            }
            let still_idle = client
                .query_opt(&idle("AND id = $1"), &[&candidate.id])
                .await?
                .is_some();
            if !still_idle {
                continue;
            }
            let Some(host) = registry::host_by_id(&**client, candidate.host_id).await? else {
                continue;
            };
            let target = Target {
                team: Some(candidate.team_id),
                machine: Some(candidate.id),
                host: Some(host.id),
            };
            let reply = self
                .host_call(
                    &Principal::System,
                    Action::Stop,
                    target,
                    &host,
                    json!({"op": "stop", "name": candidate.host_machine_name}),
                )
                .await;
            let Ok(reply) = reply else { continue };
            let view = reply.get("machine").cloned().unwrap_or(Value::Null);
            self.write_back(&client, candidate.id, &view).await?;
            self.audit(
                &Principal::System,
                Action::Stop,
                Outcome::Ok,
                target,
                json!({"reason": "idle", "idle_stop_minutes": candidate.idle_stop_minutes}),
            )
            .await?;
            stopped.push(candidate.id);
        }
        Ok(stopped)
    }

    /// Who holds which role on a machine; for whoever may share it.
    pub async fn list_grants(
        &self,
        who: &Principal,
        team: &str,
        name: &str,
    ) -> Result<Vec<Member>> {
        let (machine, _, _) = self.machine_for(who, team, name, Action::Share).await?;
        let client = self.pool.get().await?;
        let rows = client
            .query(
                "SELECT u.email, u.display_name, g.role, extract(epoch FROM g.granted_at)::bigint
                 FROM machine_grants g JOIN users u ON u.id = g.user_id
                 WHERE g.machine_id = $1 ORDER BY lower(u.email)",
                &[&machine.id],
            )
            .await?;
        Ok(rows
            .iter()
            .map(|r| Member {
                email: r.get(0),
                display_name: r.get(1),
                role: r.get(2),
                added_at_unix: r.get(3),
            })
            .collect())
    }

    /// Change a machine's settings (today: its idle limit, 1 to 1440 minutes).
    pub async fn configure_machine(
        &self,
        who: &Principal,
        team: &str,
        name: &str,
        idle_stop_minutes: Option<i32>,
    ) -> Result<Machine> {
        let Some(minutes) = idle_stop_minutes else {
            return Err(Error::Invalid("nothing to change".into()));
        };
        if !(1..=1440).contains(&minutes) {
            return Err(Error::Invalid(
                "idle_stop_minutes must be between 1 and 1440".into(),
            ));
        }
        let (machine, _, target) = self.machine_for(who, team, name, Action::Configure).await?;
        let client = self.pool.get().await?;
        let row = client
            .query_one(
                &format!("UPDATE machines SET idle_stop_minutes = $2 WHERE id = $1 RETURNING {MACHINE_COLUMNS}"),
                &[&machine.id, &minutes],
            )
            .await?;
        self.audit(
            who,
            Action::Configure,
            Outcome::Ok,
            target,
            json!({"idle_stop_minutes": minutes}),
        )
        .await?;
        Ok(Machine::from_row(&row))
    }

    /// Certificates issued to the caller, newest first. Serials are strings:
    /// they are 63-bit and JavaScript numbers are not.
    pub async fn my_certificates(&self, who: &Principal, limit: i64) -> Result<Vec<Value>> {
        let user = who
            .user_id()
            .ok_or_else(|| Error::Denied("only users have certificates".into()))?;
        let client = self.pool.get().await?;
        let rows = client
            .query(
                "SELECT c.serial, c.principal, c.key_fingerprint,
                        extract(epoch FROM c.valid_after)::bigint, extract(epoch FROM c.valid_before)::bigint,
                        extract(epoch FROM c.issued_at)::bigint, t.slug, m.name
                 FROM ssh_certificates c
                 LEFT JOIN machines m ON m.id = c.machine_id
                 LEFT JOIN teams t ON t.id = m.team_id
                 WHERE c.user_id = $1 ORDER BY c.issued_at DESC LIMIT $2",
                &[&user, &limit.clamp(1, 500)],
            )
            .await?;
        Ok(rows
            .iter()
            .map(|r| {
                json!({
                    "serial": r.get::<_, i64>(0).to_string(),
                    "principal": r.get::<_, String>(1),
                    "key_fingerprint": r.get::<_, String>(2),
                    "valid_after_unix": r.get::<_, i64>(3),
                    "valid_before_unix": r.get::<_, i64>(4),
                    "issued_at_unix": r.get::<_, i64>(5),
                    "team": r.get::<_, Option<String>>(6),
                    "machine": r.get::<_, Option<String>>(7),
                })
            })
            .collect())
    }

    /// The caller's effective role on each machine: `owner` for team owners
    /// and admins, otherwise their grant. Machines they hold nothing on are
    /// absent. The console uses it to offer only what will be allowed.
    pub async fn my_roles(
        &self,
        who: &Principal,
        machines: &[Machine],
    ) -> Result<HashMap<Uuid, MachineRole>> {
        let mut roles = HashMap::new();
        let Some(user) = who.user_id() else {
            return Ok(roles);
        };
        let client = self.pool.get().await?;
        for team in machines
            .iter()
            .map(|m| m.team_id)
            .collect::<std::collections::HashSet<_>>()
        {
            if registry::team_role(&**client, team, user).await? >= Some(TeamRole::Admin) {
                for m in machines.iter().filter(|m| m.team_id == team) {
                    roles.insert(m.id, MachineRole::Owner);
                }
            }
        }
        let ids: Vec<Uuid> = machines
            .iter()
            .map(|m| m.id)
            .filter(|id| !roles.contains_key(id))
            .collect();
        if !ids.is_empty() {
            let rows = client
                .query(
                    "SELECT g.machine_id, g.role FROM machine_grants g
                     JOIN machines m ON m.id = g.machine_id
                     JOIN team_members t ON t.team_id = m.team_id AND t.user_id = g.user_id
                     WHERE g.user_id = $1 AND g.machine_id = ANY($2)",
                    &[&user, &ids],
                )
                .await?;
            for row in rows {
                roles.insert(row.get(0), registry::parse_machine_role(row.get(1)));
            }
        }
        Ok(roles)
    }

    /// The images machines can be created from, for any signed-in person.
    pub async fn list_images(&self, who: &Principal) -> Result<Vec<Value>> {
        if who.user_id().is_none() {
            return Err(Error::Denied("only users list images".into()));
        }
        let client = self.pool.get().await?;
        let mut images = Vec::new();
        for host in registry::hosts(&**client).await? {
            let reply = self.rpc.call(&host, &json!({"op": "images"})).await?;
            for image in reply.as_array().into_iter().flatten() {
                images.push(json!({
                    "name": image["name"],
                    "os": image["os"],
                    "size_gib": image["size_gib"],
                    "host": host.name,
                }));
            }
        }
        Ok(images)
    }

    pub async fn show_machine(&self, who: &Principal, team: &str, name: &str) -> Result<Machine> {
        Ok(self
            .machine_for(who, team, name, Action::ViewMachine)
            .await?
            .0)
    }

    /// Machines in the team the caller may see: all of them for team admins,
    /// otherwise those the caller holds a grant on.
    pub async fn list_machines(&self, who: &Principal, team_slug: &str) -> Result<Vec<Machine>> {
        let team = self.visible_team(who, team_slug).await?;
        let Some(user) = who.user_id() else {
            return Err(Error::Denied("only users list machines".into()));
        };
        let client = self.pool.get().await?;
        let role = registry::team_role(&**client, team.id, user).await?;
        let rows = match role {
            None => return Err(denied_team(team_slug)),
            Some(r) if r >= TeamRole::Admin => client
                .query(
                    &format!(
                        "SELECT {MACHINE_COLUMNS} FROM machines WHERE team_id = $1 ORDER BY name"
                    ),
                    &[&team.id],
                )
                .await?,
            Some(_) => {
                client
                    .query(
                        &format!(
                            "SELECT {} FROM machines m JOIN machine_grants g ON g.machine_id = m.id
                             WHERE m.team_id = $1 AND g.user_id = $2 ORDER BY m.name",
                            prefixed_columns("m")
                        ),
                        &[&team.id, &user],
                    )
                    .await?
            }
        };
        Ok(rows.iter().map(Machine::from_row).collect())
    }

    /// Give a team member a role on a machine (or change it).
    pub async fn grant(
        &self,
        who: &Principal,
        team_slug: &str,
        machine: &str,
        user: Uuid,
        role: MachineRole,
    ) -> Result<()> {
        let (m, _, target) = self
            .machine_for(who, team_slug, machine, Action::Share)
            .await?;
        let client = self.pool.get().await?;
        if registry::team_role(&**client, m.team_id, user)
            .await?
            .is_none()
        {
            return Err(Error::Invalid(format!(
                "user {user} is not a member of team {team_slug}; add them to the team first"
            )));
        }
        client
            .execute(
                "INSERT INTO machine_grants (machine_id, user_id, role) VALUES ($1, $2, $3)
                 ON CONFLICT (machine_id, user_id) DO UPDATE SET role = EXCLUDED.role",
                &[&m.id, &user, &registry::machine_role_str(role)],
            )
            .await?;
        self.audit(
            who,
            Action::Share,
            Outcome::Ok,
            target,
            json!({"user": user, "role": registry::machine_role_str(role)}),
        )
        .await
    }

    pub async fn revoke(
        &self,
        who: &Principal,
        team_slug: &str,
        machine: &str,
        user: Uuid,
    ) -> Result<()> {
        let (m, _, target) = self
            .machine_for(who, team_slug, machine, Action::Share)
            .await?;
        let client = self.pool.get().await?;
        client
            .execute(
                "DELETE FROM machine_grants WHERE machine_id = $1 AND user_id = $2",
                &[&m.id, &user],
            )
            .await?;
        self.audit(
            who,
            Action::Share,
            Outcome::Ok,
            target,
            json!({"user": user, "revoked": true}),
        )
        .await
    }

    // ---- internals -------------------------------------------------------

    async fn subject(
        &self,
        client: &impl GenericClient,
        who: &Principal,
        target: Target,
    ) -> Result<Subject> {
        let mut subject = Subject::default();
        match who {
            Principal::LocalAdmin => subject.local_admin = true,
            // No roles at all: authorize() denies System everything.
            Principal::System => {}
            Principal::User { id, instance_admin } => {
                subject.instance_admin = *instance_admin;
                if let Some(team) = target.team {
                    subject.team_role = registry::team_role(client, team, *id).await?;
                }
                if let Some(machine) = target.machine {
                    subject.machine_role = registry::machine_role(client, machine, *id).await?;
                }
            }
        }
        Ok(subject)
    }

    /// Authorize, and audit a denial. Nothing past this point runs when it
    /// returns `Err`.
    async fn require(&self, who: &Principal, action: Action, target: Target) -> Result<()> {
        let client = self.pool.get().await?;
        let subject = self.subject(&**client, who, target).await?;
        match authorize(&subject, action) {
            Decision::Allow => Ok(()),
            Decision::Deny => {
                self.audit(who, action, Outcome::Denied, target, json!({}))
                    .await?;
                Err(Error::Denied(format!("not allowed to {}", action.name())))
            }
        }
    }

    /// The team named `slug`, as far as the caller may know it. A user who is
    /// not a member gets the same denial whether or not the team exists.
    async fn visible_team(&self, who: &Principal, slug: &str) -> Result<Team> {
        let client = self.pool.get().await?;
        let team = registry::team_by_slug(&**client, slug).await?;
        match (who, team) {
            (Principal::LocalAdmin | Principal::System, Some(team)) => Ok(team),
            (Principal::LocalAdmin | Principal::System, None) => {
                Err(Error::NotFound(format!("no team {slug}")))
            }
            (Principal::User { id, .. }, Some(team)) => {
                if registry::team_role(&**client, team.id, *id)
                    .await?
                    .is_some()
                {
                    Ok(team)
                } else {
                    Err(denied_team(slug))
                }
            }
            (Principal::User { .. }, None) => Err(denied_team(slug)),
        }
    }

    /// Authorize `action` on a machine known by id (a thread's machine).
    /// A machine that no longer exists refuses everything but viewing.
    pub(crate) async fn require_on(
        &self,
        who: &Principal,
        action: Action,
        team: Uuid,
        machine: Uuid,
    ) -> Result<()> {
        if action != Action::ViewThread {
            let client = self.pool.get().await?;
            if registry::machine_by_id(&**client, machine).await?.is_none() {
                return Err(Error::NotFound("the thread's machine was deleted".into()));
            }
        }
        self.require(
            who,
            action,
            Target {
                team: Some(team),
                machine: Some(machine),
                host: None,
            },
        )
        .await
    }

    /// A team the caller may see, and `action` authorized on it.
    pub(crate) async fn team_for(
        &self,
        who: &Principal,
        slug: &str,
        action: Action,
    ) -> Result<Team> {
        let team = self.visible_team(who, slug).await?;
        self.require(
            who,
            action,
            Target {
                team: Some(team.id),
                machine: None,
                host: None,
            },
        )
        .await?;
        Ok(team)
    }

    /// The team's papercuts (T-D12): open ones, or all with `all`.
    pub async fn papercuts(&self, who: &Principal, team: &str, all: bool) -> Result<Vec<Value>> {
        let team = self.team_for(who, team, Action::ViewPapercuts).await?;
        let client = self.pool.get().await?;
        crate::papercuts::list(&**client, team.id, all).await
    }

    /// Resolve a papercut with a note on the fix; team admins only.
    pub async fn resolve_papercut(
        &self,
        who: &Principal,
        team: &str,
        id: i64,
        note: &str,
    ) -> Result<()> {
        let team = self.team_for(who, team, Action::ResolvePapercut).await?;
        let user = who
            .user_id()
            .ok_or_else(|| Error::Denied("only people resolve papercuts".into()))?;
        let client = self.pool.get().await?;
        crate::papercuts::resolve(&**client, team.id, id, user, note).await?;
        self.record_ok(
            who,
            Action::ResolvePapercut,
            Some(team.id),
            None,
            json!({"papercut": id}),
        )
        .await
    }

    /// A machine's task graph (T-D11): open tasks, or all.
    pub async fn tasks(
        &self,
        who: &Principal,
        team: &str,
        machine: &str,
        all: bool,
    ) -> Result<Vec<Value>> {
        let scope = self
            .task_scope(who, team, machine, Action::ViewThread)
            .await?;
        let client = self.pool.get().await?;
        crate::tasks::list(&**client, scope, all).await
    }

    pub async fn task(&self, who: &Principal, team: &str, machine: &str, id: i64) -> Result<Value> {
        let scope = self
            .task_scope(who, team, machine, Action::ViewThread)
            .await?;
        let client = self.pool.get().await?;
        crate::tasks::show(&**client, scope, id).await
    }

    /// Let go of a thread's claim on a task.
    pub async fn release_task(
        &self,
        who: &Principal,
        team: &str,
        machine: &str,
        id: i64,
    ) -> Result<()> {
        let scope = self
            .task_scope(who, team, machine, Action::ReleaseTask)
            .await?;
        let user = who
            .user_id()
            .ok_or_else(|| Error::Denied("only people release tasks".into()))?;
        let mut client = self.pool.get().await?;
        let tx = client.transaction().await?;
        crate::tasks::release(&*tx, scope, id, user).await?;
        tx.commit().await?;
        self.record_ok(
            who,
            Action::ReleaseTask,
            Some(scope.team),
            Some(scope.machine),
            json!({"task": id}),
        )
        .await
    }

    async fn task_scope(
        &self,
        who: &Principal,
        team: &str,
        machine: &str,
        action: Action,
    ) -> Result<crate::tasks::Scope> {
        let (machine, _, _) = self.machine_for(who, team, machine, action).await?;
        Ok(crate::tasks::Scope {
            machine: machine.id,
            team: machine.team_id,
        })
    }

    /// An audit row for something that succeeded.
    pub(crate) async fn record_ok(
        &self,
        who: &Principal,
        action: Action,
        team: Option<Uuid>,
        machine: Option<Uuid>,
        detail: Value,
    ) -> Result<()> {
        self.audit(
            who,
            action,
            Outcome::Ok,
            Target {
                team,
                machine,
                host: None,
            },
            detail,
        )
        .await
    }

    /// Resolve a machine and authorize `action` on it.
    pub(crate) async fn machine_for(
        &self,
        who: &Principal,
        team_slug: &str,
        name: &str,
        action: Action,
    ) -> Result<(Machine, Host, Target)> {
        let team = self.visible_team(who, team_slug).await?;
        let client = self.pool.get().await?;
        let machine = registry::machine_by_name(&**client, team.id, name).await?;
        let Some(machine) = machine else {
            // A member may learn a name is free; everyone else was stopped by
            // visible_team already.
            return Err(Error::NotFound(format!("no machine {team_slug}/{name}")));
        };
        let target = Target {
            team: Some(team.id),
            machine: Some(machine.id),
            host: Some(machine.host_id),
        };
        self.require(who, action, target).await?;
        let host = registry::host_by_id(&**client, machine.host_id)
            .await?
            .ok_or_else(|| Error::Internal(format!("machine {name} points at a missing host")))?;
        Ok((machine, host, target))
    }

    async fn host_call(
        &self,
        who: &Principal,
        action: Action,
        target: Target,
        host: &Host,
        request: Value,
    ) -> Result<Value> {
        match self.rpc.call(host, &request).await {
            Ok(reply) => Ok(reply),
            Err(err) => {
                self.audit(
                    who,
                    action,
                    Outcome::Failed,
                    target,
                    json!({"error": err.message()}),
                )
                .await?;
                Err(err)
            }
        }
    }

    async fn finish(
        &self,
        who: &Principal,
        action: Action,
        target: Target,
        id: Uuid,
        view: &Value,
    ) -> Result<Machine> {
        let client = self.pool.get().await?;
        let machine = self.write_back(&client, id, view).await?;
        self.audit(
            who,
            action,
            Outcome::Ok,
            target,
            json!({"state": machine.state}),
        )
        .await?;
        Ok(machine)
    }

    #[allow(clippy::too_many_arguments)]
    async fn reserve_machine(
        &self,
        client: &deadpool_postgres::Object,
        who: &Principal,
        id: Uuid,
        team: &Team,
        name: &str,
        host: &Host,
        host_name: &str,
        spec: &NewMachine,
        cloned_from: Option<Uuid>,
    ) -> Result<()> {
        let vcpus = i32::from(spec.vcpus);
        let mem =
            i32::try_from(spec.mem_mib).map_err(|_| Error::Invalid("memory too large".into()))?;
        let disk = spec.disk_gib.map(|d| i32::try_from(d).unwrap_or(i32::MAX));
        let creator = who.user_id();
        let reserved = client
            .execute(
                "INSERT INTO machines (id, team_id, name, host_id, host_machine_name, image, vcpus, mem_mib,
                                       disk_gib, state, cloned_from, created_by)
                 VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, 'creating', $10, $11)",
                &[&id, &team.id, &name, &host.id, &host_name, &spec.image, &vcpus, &mem, &disk, &cloned_from, &creator],
            )
            .await;
        if let Err(err) = reserved {
            return Err(conflict_as(
                Error::from(err),
                format!("machine {}/{name} already exists", team.slug),
            ));
        }
        if let Some(user) = creator {
            client
                .execute(
                    "INSERT INTO machine_grants (machine_id, user_id, role) VALUES ($1, $2, 'owner')",
                    &[&id, &user],
                )
                .await?;
        }
        Ok(())
    }

    /// Store what the host says about a machine. The registry's state is a
    /// cache of the host's answer, never the other way round.
    async fn write_back(
        &self,
        client: &deadpool_postgres::Object,
        id: Uuid,
        view: &Value,
    ) -> Result<Machine> {
        let state = view
            .pointer("/power/state")
            .and_then(Value::as_str)
            .filter(|s| matches!(*s, "running" | "stopped"))
            .ok_or_else(|| Error::Host(format!("host reply has no machine state: {view}")))?;
        let last_stop = view.pointer("/power/last_stop").and_then(Value::as_str);
        let int = |key: &str| {
            view.get(key)
                .and_then(Value::as_i64)
                .and_then(|v| i32::try_from(v).ok())
        };
        let row = client
            .query_one(
                &format!(
                    "UPDATE machines SET state = $2, last_stop = $3, guest_ip = $4, guest_host_key = $5,
                         vcpus = COALESCE($6, vcpus), mem_mib = COALESCE($7, mem_mib),
                         disk_gib = COALESCE($8, disk_gib), state_checked_at = clock_timestamp()
                     WHERE id = $1 RETURNING {MACHINE_COLUMNS}"
                ),
                &[
                    &id,
                    &state,
                    &last_stop,
                    &view.get("guest_ip").and_then(Value::as_str),
                    &view.get("host_key").and_then(Value::as_str),
                    &int("vcpus"),
                    &int("mem_mib"),
                    &int("disk_gib"),
                ],
            )
            .await?;
        Ok(Machine::from_row(&row))
    }

    async fn audit(
        &self,
        who: &Principal,
        action: Action,
        outcome: Outcome,
        target: Target,
        detail: Value,
    ) -> Result<()> {
        let client = self.pool.get().await?;
        audit::record(
            &**client,
            Event {
                actor: who,
                action: action.name(),
                outcome,
                team: target.team,
                machine: target.machine,
                host: target.host,
                detail,
            },
        )
        .await
    }
}

/// `m-` plus 12 hex digits of the machine id.
pub fn host_machine_name(id: Uuid) -> String {
    format!("m-{}", &id.simple().to_string()[..12])
}

fn denied_team(slug: &str) -> Error {
    Error::Denied(format!("no team {slug}, or no access to it"))
}

fn conflict_as(err: Error, message: String) -> Error {
    match err {
        Error::Conflict(_) => Error::Conflict(message),
        other => other,
    }
}

fn prefixed_columns(alias: &str) -> String {
    MACHINE_COLUMNS
        .split(", ")
        .map(|c| format!("{alias}.{c}"))
        .collect::<Vec<_>>()
        .join(", ")
}

/// Team, host and machine names are DNS labels (same rule as `hearth-host`).
pub fn validate_label(kind: &str, name: &str) -> Result<()> {
    let b = name.as_bytes();
    let ok = !b.is_empty()
        && b.len() <= 40
        && b[0].is_ascii_lowercase()
        && b[b.len() - 1] != b'-'
        && b.iter()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || *c == b'-');
    if ok {
        Ok(())
    } else {
        Err(Error::Invalid(format!(
            "invalid {kind} name {name:?}: use 1-40 of a-z, 0-9 and '-', starting with a letter"
        )))
    }
}

fn validate_host_key(key: &str) -> Result<()> {
    let mut fields = key.split_whitespace();
    let ok = matches!(
        (fields.next(), fields.next()),
        (Some(kind), Some(material))
            if (kind.starts_with("ssh-") || kind.starts_with("ecdsa-"))
                && material.bytes().all(|b| b.is_ascii_alphanumeric() || b"+/=".contains(&b))
    ) && !key.contains('\n');
    if ok {
        Ok(())
    } else {
        Err(Error::Invalid(
            "host key must be one OpenSSH public key line".into(),
        ))
    }
}

/// A random positive 63-bit certificate serial (stored as bigint).
fn random_serial() -> Result<u64> {
    let bytes = random_bytes(8)?;
    let mut buf = [0u8; 8];
    buf.copy_from_slice(&bytes);
    Ok(u64::from_be_bytes(buf) >> 1)
}

fn u64_as_string<S: serde::Serializer>(
    value: &u64,
    serializer: S,
) -> std::result::Result<S::Ok, S::Error> {
    serializer.serialize_str(&value.to_string())
}
