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
use uuid::Uuid;

use crate::audit::{self, Event, Outcome};
use crate::authz::{Action, Decision, MachineRole, Subject, TeamRole, authorize};
use crate::db::GenericClient;
use crate::hostrpc::HostRpc;
use crate::people;
use crate::placement::{self, Amount, Policy, Quota};
use crate::principal::Principal;
use crate::registry::{self, Host, MACHINE_COLUMNS, Machine, Team};
use crate::secret::random_bytes;
use crate::sshca::{SshCa, VALID_AFTER_SECS, VALID_BEFORE_SECS, validate_user_key};
use crate::{Error, Result};

mod approval_rules;
mod billing;
pub mod ci;
pub mod egress;
mod heartbox;
mod improvement;
mod notes;
mod skills;
pub mod task_evidence;
mod templates;
mod trials;
mod usage;

pub use usage::{
    HostOverview, MachineUsage, RECENT as USAGE_RECENT, Reading, Sampled, cpu_permille, skew,
    with_reading,
};

pub(crate) use templates::TemplateHost;

/// Images only the GitHub Actions runner may use (`service/ci.rs`).
pub const CI_IMAGE_PREFIX: &str = "ci-";
/// A checked-out creation connection is discarded rather than recycled: it
/// may hold a session advisory lock even if its future was cancelled.
struct CreationClient(Option<deadpool_postgres::Object>);

impl std::ops::Deref for CreationClient {
    type Target = deadpool_postgres::ClientWrapper;
    fn deref(&self) -> &Self::Target {
        self.0.as_deref().expect("creation client is present")
    }
}

impl std::ops::DerefMut for CreationClient {
    fn deref_mut(&mut self) -> &mut Self::Target {
        self.0.as_deref_mut().expect("creation client is present")
    }
}

impl Drop for CreationClient {
    fn drop(&mut self) {
        if let Some(client) = self.0.take() {
            drop(deadpool_postgres::Object::take(client));
        }
    }
}

pub struct Control<R: HostRpc> {
    pub(crate) pool: Pool,
    pub(crate) wallet_proof: Option<crate::wallets::ProofVerifier>,
    pub(crate) pact: Option<crate::pact::Gateway>,
    pub(crate) payments: Option<crate::commerce::PaymentsConfig>,
    heartboxes: Option<Arc<crate::heartbox::Heartboxes>>,
    upstream: Option<Arc<crate::upstream::Upstream>>,
    rpc: Arc<R>,
    ssh_ca: Option<SshCa>,
    activity: Arc<Activity>,
    placement: Policy,
    /// This process, as the holder of its activity leases.
    instance: String,
    guest_route: crate::config::GuestRoute,
    prices: crate::billing::Prices,
    /// How often machine usage is sampled ([`Control::sample_usage`]).
    usage_every: std::time::Duration,
}

/// Open tunnels per machine, and one lock per machine that serializes waking
/// it against stopping it for idleness, within this process. Across
/// control-plane instances the same is held in Postgres: each open tunnel has
/// a renewed row in `machine_activity_leases`, and wake and stop take the
/// machine's advisory lock ([`machine_lock_key`]).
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

/// How long an open tunnel's activity lease lasts without renewal, and how
/// often it is renewed. A crashed instance's leases lapse within the first.
pub const ACTIVITY_LEASE: std::time::Duration = std::time::Duration::from_secs(90);
pub const ACTIVITY_RENEW: std::time::Duration = std::time::Duration::from_secs(30);

/// The advisory lock that serializes waking a machine against stopping it,
/// across every instance sharing the database.
pub fn machine_lock_key(machine: Uuid) -> i64 {
    let bytes = machine.as_bytes();
    i64::from_be_bytes(bytes[..8].try_into().unwrap())
        ^ i64::from_be_bytes(bytes[8..].try_into().unwrap())
}

/// One open tunnel. It counts as activity, on every instance, until
/// [`TunnelTicket::close`] (or drop), which also records the time it closed.
/// Guest cleanup holds are separate and survive both ticket close and restart.
pub struct TunnelTicket {
    pub machine_id: Uuid,
    pub guest_addr: std::net::SocketAddr,
    activity: Arc<Activity>,
    pool: Pool,
    lease: Uuid,
    renewal: Option<tokio::task::JoinHandle<()>>,
    lost: tokio::sync::watch::Receiver<bool>,
    /// With the host route: the loopback forwarder behind `guest_addr`.
    forwarder: Option<tokio::task::JoinHandle<()>>,
    closed: bool,
}

/// Bound to one admitted machine ticket, not a renewable execution grant.
#[derive(Clone, Debug)]
pub(crate) struct GuestActivity {
    pool: Pool,
    machine: Uuid,
    lease: Uuid,
    holder: String,
    lost: tokio::sync::watch::Receiver<bool>,
}

impl GuestActivity {
    pub(crate) async fn begin(&self) -> Result<()> {
        if *self.lost.borrow() {
            return Err(Error::Conflict("machine activity renewal failed".into()));
        }
        let mut client = self.pool.get().await?;
        let tx = client.transaction().await?;
        tx.execute(
            "SELECT pg_advisory_xact_lock($1)",
            &[&machine_lock_key(self.machine)],
        )
        .await?;
        let hold = Uuid::new_v4();
        let inserted = tx.execute(
            "INSERT INTO machine_activity_leases(id,machine_id,holder,expires_at)
             SELECT $1,$2,$3,'infinity'::timestamptz FROM machine_activity_leases l
             JOIN machines m ON m.id=l.machine_id
             WHERE l.id=$4 AND l.machine_id=$2 AND l.expires_at>clock_timestamp() AND m.state='running'",
            &[&hold, &self.machine, &self.holder, &self.lease],
        ).await?;
        if inserted != 1 {
            return Err(Error::Conflict(
                "guest work lost its machine activity lease".into(),
            ));
        }
        tx.commit().await?;
        Ok(())
    }
}

impl TunnelTicket {
    pub(crate) fn guest_activity(&self, thread: Uuid) -> GuestActivity {
        GuestActivity {
            pool: self.pool.clone(),
            machine: self.machine_id,
            lease: self.lease,
            holder: format!("guest:{thread}:{}", self.lease),
            lost: self.lost.clone(),
        }
    }

    /// Loss is terminal: a failed renewal never silently restores authority.
    pub(crate) fn activity_lost(&self) -> tokio::sync::watch::Receiver<bool> {
        self.lost.clone()
    }

    pub(crate) async fn require_activity(&self) -> Result<()> {
        if *self.lost.borrow() {
            return Err(Error::Conflict("machine activity lease was lost".into()));
        }
        let live: bool = self.pool.get().await?.query_one(
            "SELECT EXISTS (SELECT 1 FROM machine_activity_leases WHERE id=$1 AND expires_at>clock_timestamp())",
            &[&self.lease],
        ).await?.get(0);
        if !live {
            return Err(Error::Conflict("machine activity lease expired".into()));
        }
        Ok(())
    }

    pub async fn close(mut self) {
        self.closed = true;
        self.activity.closed(self.machine_id);
        if let Some(renewal) = self.renewal.take() {
            renewal.abort();
            let _ = renewal.await;
        }
        if let Some(forwarder) = self.forwarder.take() {
            forwarder.abort();
            let _ = forwarder.await;
        }
        if let Ok(client) = self.pool.get().await {
            let _ = client
                .execute(
                    "UPDATE machines SET last_activity_at = clock_timestamp() WHERE id = $1",
                    &[&self.machine_id],
                )
                .await;
            let _ = client
                .execute(
                    "DELETE FROM machine_activity_leases WHERE id = $1",
                    &[&self.lease],
                )
                .await;
        }
    }
}

/// Who a tunnel is opened for, which decides what happens to a stopped machine.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum TunnelFor {
    /// A person asking in their own name: a stopped machine is started.
    Person,
    /// Anonymous traffic to a published app. Nobody decided to start anything: this
    /// would undo the owner's stop, and a failed start quarantines the machine's
    /// accounts, locking everyone out until the owner reprovisions.
    PublishedApp,
}

impl Drop for TunnelTicket {
    fn drop(&mut self) {
        if !self.closed {
            self.activity.closed(self.machine_id);
            // Not renewed any more: the lease lapses within ACTIVITY_LEASE.
            if let Some(renewal) = self.renewal.take() {
                renewal.abort();
            }
            if let Some(forwarder) = self.forwarder.take() {
                forwarder.abort();
            }
        }
    }
}

/// A loopback listener whose every connection is relayed to the guest's
/// sshd through its host (`hearth-host machine connect <name> 22`). Ending
/// the returned task ends its connections too.
async fn forward_to_guest<R: HostRpc + 'static>(
    rpc: Arc<R>,
    host: Host,
    machine: String,
    mut lost: tokio::sync::watch::Receiver<bool>,
) -> Result<(std::net::SocketAddr, tokio::task::JoinHandle<()>)> {
    let listener = tokio::net::TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0)).await?;
    let addr = listener.local_addr()?;
    let task = tokio::spawn(async move {
        let mut connections = tokio::task::JoinSet::new();
        loop {
            tokio::select! {
                accepted = listener.accept() => {
                    let Ok((mut local, _)) = accepted else { break };
                    crate::without_delay(&local);
                    let (rpc, host, machine) = (rpc.clone(), host.clone(), machine.clone());
                    connections.spawn(async move {
                        if let Ok(mut guest) = rpc.connect(&host, &machine, 22).await {
                            let _ = tokio::io::copy_bidirectional(&mut local, &mut guest).await;
                        }
                    });
                }
                Some(_) = connections.join_next() => {}
                _ = async {
                    while !*lost.borrow_and_update() {
                        if lost.changed().await.is_err() { break; }
                    }
                } => break,
            }
        }
    });
    Ok((addr, task))
}

/// Keep a tunnel's activity lease alive until the ticket ends.
async fn renew_activity(pool: Pool, lease: Uuid, lost: tokio::sync::watch::Sender<bool>) {
    loop {
        tokio::time::sleep(ACTIVITY_RENEW).await;
        let renewed = tokio::time::timeout(ACTIVITY_RENEW, async {
            let renewed: Result<u64> = async {
                Ok(pool
                    .get()
                    .await?
                    .execute(
                        "UPDATE machine_activity_leases
                    SET expires_at = clock_timestamp() + make_interval(secs => $2)
                  WHERE id = $1 AND expires_at > clock_timestamp()",
                        &[&lease, &(ACTIVITY_LEASE.as_secs_f64())],
                    )
                    .await?)
            }
            .await;
            renewed
        })
        .await;
        if !matches!(renewed, Ok(Ok(1))) {
            let _ = lost.send(true);
            return;
        }
    }
}

/// What `hearth ssh` needs to reach a machine: a fresh certificate, the host
/// key to pin, and where to connect.
#[derive(Clone, Debug, serde::Serialize)]
pub struct IssuedCertificate {
    pub certificate: String,
    /// `<machine>.<login>`: this person on this machine (K-D1 B).
    pub principal: String,
    /// The account the certificate logs in as.
    pub login: String,
    /// Serialized as a string: 63-bit serials do not survive JavaScript numbers.
    #[serde(serialize_with = "u64_as_string")]
    pub serial: u64,
    pub valid_before_unix: i64,
    pub host_alias: String,
    pub host_key: Option<String>,
    pub guest_ip: Option<String>,
    pub state: String,
}

/// One person's account on a machine.
#[derive(Clone, Debug, serde::Serialize)]
pub struct MachineAccount {
    pub email: Option<String>,
    pub display_name: Option<String>,
    /// Assigned the first time the person needs an account anywhere.
    pub login: Option<String>,
    pub uid: Option<i32>,
    /// `active` (written at the last start), `next_start` (allowed; written
    /// at the next start), `locks_at_next_start`, `locked` (home kept), or
    /// `reprovision_required` (legacy privileged account quarantined).
    pub status: String,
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
    /// Only hosts in this region; any region when absent.
    pub region: Option<String>,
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

/// The right a request addressed by email needs before the email is looked
/// up ([`Control::user_by_email_for`]).
#[derive(Clone, Copy, Debug)]
pub enum EmailScope<'a> {
    /// Adding, re-roling or removing a team member.
    Members { team: &'a str },
    /// Sharing or unsharing a machine.
    Share { team: &'a str, machine: &'a str },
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
            wallet_proof: None,
            payments: None,
            heartboxes: None,
            upstream: None,
            pact: None,
            rpc: Arc::new(rpc),
            ssh_ca: None,
            activity: Arc::new(Activity::default()),
            placement: Policy::default(),
            instance: format!("control-{}", Uuid::new_v4().simple()),
            guest_route: crate::config::GuestRoute::Direct,
            prices: crate::billing::Prices::default(),
            usage_every: std::time::Duration::from_secs(15),
        }
    }

    /// Enable the personal-agent PACT gateway with installation-owned keys.
    pub fn with_pact(mut self, gateway: Option<crate::pact::Gateway>) -> Self {
        self.pact = gateway;
        self
    }

    /// Compose standalone tools without requiring fleet configuration.
    pub fn with_heartboxes(mut self, settings: Option<crate::heartbox::Settings>) -> Result<Self> {
        self.heartboxes = settings
            .map(|settings| {
                crate::heartbox::Heartboxes::new(self.pool.clone(), settings).map(Arc::new)
            })
            .transpose()?;
        Ok(self)
    }
    pub fn heartboxes(&self) -> Option<&Arc<crate::heartbox::Heartboxes>> {
        self.heartboxes.as_ref()
    }

    /// Enable upstream sync with the operator's host allowlist; its mirrors
    /// live under `state_dir/upstream`.
    pub fn with_upstream(
        mut self,
        settings: Option<crate::upstream::Settings>,
        state_dir: std::path::PathBuf,
    ) -> Result<Self> {
        self.upstream = settings
            .map(|settings| crate::upstream::Upstream::new(self.pool.clone(), settings, state_dir))
            .transpose()?;
        Ok(self)
    }
    pub fn upstream(&self) -> Option<&Arc<crate::upstream::Upstream>> {
        self.upstream.as_ref()
    }

    /// Configure the operator-owned payment helper and service catalog.
    pub fn with_payments(mut self, payments: Option<crate::commerce::PaymentsConfig>) -> Self {
        self.payments = payments;
        self
    }

    /// Configure an operator-owned offline wallet ownership verifier.
    pub fn with_wallet_proof(mut self, verifier: Option<crate::wallets::ProofVerifier>) -> Self {
        self.wallet_proof = verifier;
        self
    }

    /// Reach guests directly, or through their host's vsock relay.
    pub fn with_guest_route(mut self, route: crate::config::GuestRoute) -> Self {
        self.guest_route = route;
        self
    }

    /// Where new machines go, and how a host's capacity is counted
    /// (`[placement]` in the config).
    pub fn with_placement(mut self, policy: Policy) -> Self {
        self.placement = policy;
        self
    }

    /// How often machine usage is sampled; a sample older than three
    /// intervals is shown as none.
    pub fn with_usage_interval(mut self, every: std::time::Duration) -> Self {
        self.usage_every = every;
        self
    }

    /// With a CA, new machines trust it for their own principal, and
    /// [`Control::issue_ssh_certificate`] can sign for them.
    pub fn with_ssh_ca(mut self, ca: SshCa) -> Self {
        self.ssh_ca = Some(ca);
        self
    }

    /// The `cert_access` a new machine gets: trust in the user CA, and no
    /// principal for root. People's principals come with their accounts at
    /// every start ([`people`]).
    fn cert_access(&self) -> Value {
        match &self.ssh_ca {
            Some(ca) => json!({"user_ca": ca.public_key()}),
            None => Value::Null,
        }
    }

    /// The `start` request for `machine`: the accounts of everyone allowed to
    /// reach it now, and whose accounts they are.
    async fn start_request_in(
        &self,
        client: &impl GenericClient,
        machine: &Machine,
        reprovision: bool,
    ) -> Result<(Value, Vec<(Uuid, String)>)> {
        let accounts = people::for_start(client, machine.team_id, machine.id, reprovision).await?;
        let owners = accounts
            .iter()
            .map(|(user, a)| (*user, a.name.clone()))
            .collect();
        let list: Vec<&people::Account> = accounts.iter().map(|(_, a)| a).collect();
        Ok((
            json!({"op": "start", "name": machine.host_machine_name, "accounts": list}),
            owners,
        ))
    }

    /// Only an exact, policy-qualified host receipt proves the roster was written.
    async fn record_accounts_in(
        &self,
        client: &impl GenericClient,
        machine: Uuid,
        owners: &[(Uuid, String)],
        reply: &Value,
    ) -> Result<()> {
        validate_accounts_receipt(owners, reply)?;
        let users: Vec<Uuid> = owners.iter().map(|(user, _)| *user).collect();
        people::written(client, machine, &users).await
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
        let mut client = self.pool.get().await?;
        let tx = client.transaction().await?;
        let team = Team {
            id: Uuid::new_v4(),
            slug: slug.to_string(),
            name: name.to_string(),
        };
        let inserted = tx
            .execute(
                "INSERT INTO teams (id, slug, name) VALUES ($1, $2, $3)",
                &[&team.id, &team.slug, &team.name],
            )
            .await;
        if let Err(err) = inserted {
            tx.rollback().await?;
            drop(client);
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
            tx.execute(
                "INSERT INTO team_members (team_id, user_id, role) VALUES ($1, $2, 'owner')",
                &[&team.id, &user],
            )
            .await?;
        }
        let target = Target {
            team: Some(team.id),
            ..Target::default()
        };
        self.audit_in(
            &tx,
            who,
            Action::CreateTeam,
            Outcome::Ok,
            target,
            json!({"slug": slug}),
        )
        .await?;
        tx.commit().await?;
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
        who.require_recent_sign_in("Adding a team member")?;
        let team = self.visible_team(who, team_slug).await?;
        let target = Target {
            team: Some(team.id),
            ..Target::default()
        };
        self.require(who, Action::ManageMembers, target).await?;
        let mut client = self.pool.get().await?;
        let tx = client.transaction().await?;
        if role == TeamRole::Owner && !self.owner_allowed(&tx, who, team.id).await? {
            drop(tx);
            drop(client);
            return self.deny_owner(who, target).await;
        }
        let inserted = tx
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
        self.audit_in(
            &tx,
            who,
            Action::ManageMembers,
            Outcome::Ok,
            target,
            json!({"user": user, "role": registry::team_role_str(role)}),
        )
        .await?;
        tx.commit().await?;
        Ok(())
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
        who.require_recent_sign_in("Changing a member's role")?;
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
        if (current == TeamRole::Owner || new_role == Some(TeamRole::Owner))
            && !self.owner_allowed(&tx, who, team.id).await?
        {
            drop(tx);
            drop(client);
            return self.deny_owner(who, target).await;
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
        let detail = match new_role {
            Some(role) => json!({"user": user, "role": registry::team_role_str(role)}),
            None => json!({"user": user, "removed": true}),
        };
        self.audit_in(&tx, who, Action::ManageMembers, Outcome::Ok, target, detail)
            .await?;
        tx.commit().await?;
        Ok(())
    }

    /// Only an owner (or the local admin) may make or unmake owners.
    async fn owner_allowed(
        &self,
        client: &impl GenericClient,
        who: &Principal,
        team: Uuid,
    ) -> Result<bool> {
        let allowed = match who {
            Principal::LocalAdmin => true,
            Principal::User { id, .. } => {
                registry::team_role(client, team, *id).await? == Some(TeamRole::Owner)
            }
            Principal::System => false,
        };
        Ok(allowed)
    }

    async fn deny_owner(&self, who: &Principal, target: Target) -> Result<()> {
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

    /// A17: [`Self::user_by_email`] for a request addressed by email, after
    /// checking the right the request needs. Someone without it gets the same
    /// refusal for any address, so it reveals nothing about who is registered.
    pub async fn user_by_email_for(
        &self,
        who: &Principal,
        scope: EmailScope<'_>,
        email: &str,
    ) -> Result<Uuid> {
        match scope {
            EmailScope::Members { team } => {
                let team = self.visible_team(who, team).await?;
                let target = Target {
                    team: Some(team.id),
                    ..Target::default()
                };
                self.require(who, Action::ManageMembers, target).await?;
            }
            EmailScope::Share { team, machine } => {
                self.machine_for(who, team, machine, Action::Share).await?;
            }
        }
        self.user_by_email(email).await
    }

    /// The user with this email. People are added by email because that is
    /// what a teammate knows; they must have signed in once to exist.
    pub async fn user_by_email(&self, email: &str) -> Result<Uuid> {
        let client = self.pool.get().await?;
        let rows = client
            .query(
                "SELECT id FROM users WHERE email_verified AND lower(email) = lower($1)",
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
                registry::machine_by_name(&*client, team.id, name)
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
        let mut client = self.pool.get().await?;
        let tx = client.transaction().await?;
        let id = Uuid::new_v4();
        let port = i32::from(req.ssh_port);
        tx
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
        self.audit_in(
            &tx,
            who,
            Action::EnrollHost,
            Outcome::Ok,
            target,
            json!({"name": req.name, "address": req.ssh_address}),
        )
        .await?;
        let host = registry::host_by_id(&tx, id)
            .await?
            .ok_or_else(|| Error::Internal("host vanished after insert".into()))?;
        tx.commit().await?;
        Ok(host)
    }

    /// Round-trip to the host (list its images), record that it answered,
    /// and record the capacity it reports (unless an admin set one). A host
    /// too old to report keeps what was recorded. Templates whose image the
    /// host no longer holds are taken off it.
    pub async fn check_host(&self, who: &Principal, name: &str) -> Result<Value> {
        self.require(who, Action::EnrollHost, Target::default())
            .await?;
        let client = self.pool.get().await?;
        let host = registry::host_by_name(&*client, name)
            .await?
            .ok_or_else(|| Error::NotFound(format!("no host {name}")))?;
        let images = self.rpc.call(&host, &json!({"op": "images"})).await?;
        // Only public images are placed by name; private ones are templates'.
        let list = images
            .as_array()
            .ok_or_else(|| Error::Host("host image inventory is not an array".into()))?;
        let mut names = Vec::new();
        for image in list {
            let name = image
                .get("name")
                .and_then(Value::as_str)
                .filter(|name| !name.is_empty())
                .ok_or_else(|| Error::Host("host image inventory has an invalid name".into()))?;
            validate_label("image", name)
                .map_err(|_| Error::Host("host image inventory has an invalid name".into()))?;
            match image.get("artifact") {
                None | Some(Value::Null) => names.push(name.to_owned()),
                Some(Value::String(id))
                    if id.len() == 32
                        && id
                            .bytes()
                            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b)) => {}
                _ => {
                    return Err(Error::Host(
                        "host image inventory has an invalid artifact".into(),
                    ));
                }
            }
        }
        client
            .execute(
                "UPDATE hosts SET last_checked_at = clock_timestamp(), images = $2 WHERE id = $1",
                &[&host.id, &names],
            )
            .await?;
        drop(client);
        let dropped = self.drop_gone_receipts(who, &host, &images).await?;
        let client = self.pool.get().await?;
        let capacity = match self.rpc.call(&host, &json!({"op": "info"})).await {
            Ok(info) => {
                placement::record_reported(&*client, &self.placement, host.id, &info).await?
            }
            Err(err) => json!({
                "unreported": err.message(),
                "recorded": placement::capacity(&*client, &self.placement, host.id).await?,
            }),
        };
        Ok(json!({"images": images, "capacity": capacity, "dropped_templates": dropped}))
    }

    // ---- capacity and quotas (instance admins) ---------------------------

    /// Every host's capacity, cordon state and what its machines hold.
    pub async fn host_capacities(&self, who: &Principal) -> Result<Vec<Value>> {
        self.require(who, Action::ManageCapacity, Target::default())
            .await?;
        let client = self.pool.get().await?;
        let mut out = Vec::new();
        for host in registry::hosts(&*client).await? {
            out.push(placement::capacity(&*client, &self.placement, host.id).await?);
        }
        Ok(out)
    }

    /// Set a host's capacity by hand; its own reports no longer change it.
    /// `None` keeps a dimension as it is.
    pub async fn set_host_capacity(
        &self,
        who: &Principal,
        name: &str,
        vcpus: Option<i32>,
        mem_mib: Option<i32>,
        disk_gib: Option<i32>,
    ) -> Result<Value> {
        for (what, v) in [
            ("vcpus", vcpus),
            ("mem_mib", mem_mib),
            ("disk_gib", disk_gib),
        ] {
            if v.is_some_and(|v| v <= 0) {
                return Err(Error::Invalid(format!("{what} must be positive")));
            }
        }
        self.require(who, Action::ManageCapacity, Target::default())
            .await?;
        let mut client = self.pool.get().await?;
        let tx = client.transaction().await?;
        let host = registry::host_by_name(&tx, name)
            .await?
            .ok_or_else(|| Error::NotFound(format!("no host {name}")))?;
        tx.execute(
            "UPDATE hosts SET vcpus_total = coalesce($2, vcpus_total),
                    mem_mib_total = coalesce($3, mem_mib_total),
                    disk_gib_total = coalesce($4, disk_gib_total), capacity_source = 'set'
              WHERE id = $1",
            &[&host.id, &vcpus, &mem_mib, &disk_gib],
        )
        .await?;
        let target = Target {
            host: Some(host.id),
            ..Target::default()
        };
        self.audit_in(
            &tx,
            who,
            Action::ManageCapacity,
            Outcome::Ok,
            target,
            json!({"host": name, "vcpus": vcpus, "mem_mib": mem_mib, "disk_gib": disk_gib}),
        )
        .await?;
        let capacity = placement::capacity(&tx, &self.placement, host.id).await?;
        tx.commit().await?;
        Ok(capacity)
    }

    /// Cordon a host (no new machines; the ones on it keep running) or open
    /// it again.
    pub async fn set_host_schedulable(
        &self,
        who: &Principal,
        name: &str,
        schedulable: bool,
    ) -> Result<Value> {
        self.require(who, Action::ManageCapacity, Target::default())
            .await?;
        let mut client = self.pool.get().await?;
        let tx = client.transaction().await?;
        let host = registry::host_by_name(&tx, name)
            .await?
            .ok_or_else(|| Error::NotFound(format!("no host {name}")))?;
        tx.execute(
            "UPDATE hosts SET schedulable = $2 WHERE id = $1",
            &[&host.id, &schedulable],
        )
        .await?;
        let target = Target {
            host: Some(host.id),
            ..Target::default()
        };
        self.audit_in(
            &tx,
            who,
            Action::ManageCapacity,
            Outcome::Ok,
            target,
            json!({"host": name, "schedulable": schedulable}),
        )
        .await?;
        let capacity = placement::capacity(&tx, &self.placement, host.id).await?;
        tx.commit().await?;
        Ok(capacity)
    }

    /// A team's quota and what its machines hold. Members and instance
    /// admins may read it.
    pub async fn team_quota(&self, who: &Principal, slug: &str) -> Result<Value> {
        let team = match self
            .require_quietly(who, Action::ManageCapacity, Target::default())
            .await?
        {
            true => {
                let client = self.pool.get().await?;
                registry::team_by_slug(&*client, slug)
                    .await?
                    .ok_or_else(|| Error::NotFound(format!("no team {slug}")))?
            }
            false => {
                let team = self.visible_team(who, slug).await?;
                let target = Target {
                    team: Some(team.id),
                    ..Target::default()
                };
                self.require(who, Action::ViewTeam, target).await?;
                team
            }
        };
        let mut client = self.pool.get().await?;
        let tx = client.transaction().await?;
        let (quota, used) = placement::lock_team(&tx, &self.placement, team.id, None).await?;
        tx.commit().await?;
        Ok(json!({"team": team.slug, "quota": quota, "used": used}))
    }

    /// Replace a team's quota; every `None` is no limit. Takes the team lock,
    /// so it never interleaves with a placement for that team. A quota
    /// below what the team already holds blocks growth only.
    pub async fn set_team_quota(&self, who: &Principal, slug: &str, quota: Quota) -> Result<Value> {
        who.require_browser("Changing a team's quota")?;
        for (what, v) in [
            ("max_machines", quota.max_machines),
            ("max_vcpus", quota.max_vcpus),
            ("max_mem_mib", quota.max_mem_mib),
            ("max_disk_gib", quota.max_disk_gib),
        ] {
            if v.is_some_and(|v| v < 0) {
                return Err(Error::Invalid(format!("{what} cannot be negative")));
            }
        }
        if quota.max_machines.is_some_and(|v| v > i64::from(i32::MAX))
            || quota.max_vcpus.is_some_and(|v| v > i64::from(i32::MAX))
        {
            return Err(Error::Invalid("quota too large".into()));
        }
        self.require(who, Action::ManageCapacity, Target::default())
            .await?;
        let mut client = self.pool.get().await?;
        let tx = client.transaction().await?;
        let team = registry::team_by_slug(&tx, slug)
            .await?
            .ok_or_else(|| Error::NotFound(format!("no team {slug}")))?;
        let (_, used) = placement::lock_team(&tx, &self.placement, team.id, None).await?;
        let narrow = |v: Option<i64>| v.map(|v| i32::try_from(v).unwrap_or(i32::MAX));
        tx.execute(
            "INSERT INTO team_quotas (team_id, max_machines, max_vcpus, max_mem_mib, max_disk_gib, updated_by)
             VALUES ($1, $2, $3, $4, $5, $6)
             ON CONFLICT (team_id) DO UPDATE SET max_machines = $2, max_vcpus = $3, max_mem_mib = $4,
                 max_disk_gib = $5, updated_by = $6, updated_at = clock_timestamp()",
            &[
                &team.id,
                &narrow(quota.max_machines),
                &narrow(quota.max_vcpus),
                &quota.max_mem_mib,
                &quota.max_disk_gib,
                &who.user_id(),
            ],
        )
        .await?;
        let target = Target {
            team: Some(team.id),
            ..Target::default()
        };
        self.audit_in(
            &tx,
            who,
            Action::ManageCapacity,
            Outcome::Ok,
            target,
            json!({"team": slug, "quota": quota}),
        )
        .await?;
        tx.commit().await?;
        Ok(json!({"team": team.slug, "quota": quota, "used": used}))
    }

    // ---- machines --------------------------------------------------------

    /// Create a machine from a public base image, chosen by name: one an
    /// operator imported. A host's private images are not chosen by name.
    pub async fn create_machine(
        &self,
        who: &Principal,
        team_slug: &str,
        req: &NewMachine,
    ) -> Result<Machine> {
        who.require_browser("Creating a machine")?;
        // An image under this prefix carries the CI egress class, whose list
        // reaches hosts no agent machine should. Only the runner creates these.
        if req.image.starts_with(CI_IMAGE_PREFIX) {
            return Err(Error::Denied(format!(
                "image {} is for CI machines only",
                req.image
            )));
        }
        self.create_machine_from(who, team_slug, req, None, None)
            .await
    }

    /// Create a machine from the team's template `template` (see
    /// `templates`): on a host where it is ready, from that host's image of
    /// it. `req.image` is not used; the template names the image.
    pub async fn create_machine_from_template(
        &self,
        who: &Principal,
        team_slug: &str,
        template: &str,
        req: &NewMachine,
    ) -> Result<Machine> {
        self.create_machine_from(who, team_slug, req, Some(template), None)
            .await
    }

    async fn create_machine_from(
        &self,
        who: &Principal,
        team_slug: &str,
        req: &NewMachine,
        template: Option<&str>,
        reserved_id: Option<Uuid>,
    ) -> Result<Machine> {
        validate_label("machine", &req.name)?;
        let team = self.visible_team(who, team_slug).await?;
        let target = Target {
            team: Some(team.id),
            ..Target::default()
        };
        self.require(who, Action::CreateMachine, target).await?;
        let ready = match template {
            Some(name) => Some(self.template_hosts(&team, name).await?),
            None => None,
        };
        let mut spec = req.clone();
        if let Some(first) = ready.as_ref().and_then(|hosts| hosts.first()) {
            spec.image = first.host_image.clone();
        }
        let req = &spec;

        let id = reserved_id.unwrap_or_else(Uuid::new_v4);
        let mut client = self.creation_client(id).await?;
        let host_name = host_machine_name(id);
        let host = self
            .place_and_reserve(
                &mut client,
                who,
                id,
                &team,
                &req.name,
                &host_name,
                req,
                None,
                ready.as_deref(),
                None,
            )
            .await?;
        let target = Target {
            machine: Some(id),
            host: Some(host.id),
            ..target
        };

        let mut request = json!({
            "op": "create",
            "name": host_name,
            "image": req.image,
            "vcpus": req.vcpus,
            "mem_mib": req.mem_mib,
            "disk_gib": req.disk_gib,
            "cert_access": self.cert_access(),
        });
        // The host uses a private image only for a request naming its artifact.
        if let Some(on) = ready
            .iter()
            .flatten()
            .find(|ready| ready.host_id == host.id)
        {
            request["image"] = json!(on.host_image);
            request["artifact"] = json!(on.artifact);
        }
        match self.rpc.call(&host, &request).await {
            Ok(view) => {
                let tx = client.transaction().await?;
                let machine = self
                    .finish_in(
                        &tx,
                        who,
                        Action::CreateMachine,
                        target,
                        id,
                        &view,
                        json!({"name": req.name, "image": req.image, "template": template}),
                    )
                    .await?;
                tx.commit().await?;
                Ok(machine)
            }
            Err(err) => {
                // A lost reply is not proof that the host did nothing. Keep
                // the reserved identity and reconcile that exact host name.
                let report = self
                    .rpc
                    .call(&host, &json!({"op": "show", "name": host_name}))
                    .await;
                self.record_uncertain_machine(
                    &mut client, who, Action::CreateMachine, target, report,
                    json!({"name": req.name, "error": err.message(), "reconciliation_required": true}),
                )
                .await?;
                Err(err)
            }
        }
    }

    pub async fn start_machine(&self, who: &Principal, team: &str, name: &str) -> Result<Machine> {
        self.start_accounts(who, team, name, false).await
    }

    /// Explicit machine-owner cutover. Never stops a guest on the owner's behalf.
    pub async fn reprovision_accounts(
        &self,
        who: &Principal,
        team: &str,
        name: &str,
    ) -> Result<Machine> {
        who.require_browser("Reprovisioning accounts")?;
        self.start_accounts(who, team, name, true).await
    }

    async fn start_accounts(
        &self,
        who: &Principal,
        team: &str,
        name: &str,
        reprovision: bool,
    ) -> Result<Machine> {
        let action = if reprovision {
            Action::Configure
        } else {
            Action::Start
        };
        let (machine, host, target) = self.machine_for(who, team, name, action).await?;
        self.require_heartbox_machine_current(machine.id).await?;
        if who.is_token() {
            // A token wakes a stopped machine it can already reach, and nothing
            // more: a stolen one can spend compute, not interrupt work.
            match machine.state.as_str() {
                "running" => return Ok(machine),
                "stopped" => self.require_token_start_budget(who).await?,
                state => {
                    return Err(Error::Conflict(format!(
                        "a CLI token can only start a stopped machine; this one is {state}"
                    )));
                }
            }
        }
        if reprovision && machine.state != "stopped" {
            return Err(Error::Conflict(
                "stop the machine before reprovisioning its accounts".into(),
            ));
        }
        if reprovision {
            self.audit(
                who,
                action,
                Outcome::Ok,
                target,
                json!({"accounts_reprovision": "intent", "policy": "unprivileged-v1"}),
            )
            .await?;
        }
        let mut client = self.pool.get().await?;
        let tx = client.transaction().await?;
        tx.execute(
            "SELECT pg_advisory_xact_lock($1)",
            &[&machine_lock_key(machine.id)],
        )
        .await?;
        // Recheck the explicit grant under lock; team/instance administration is not ownership.
        if reprovision {
            let owner = tx
                .query_opt(
                    "SELECT 1 FROM machine_grants g JOIN team_members tm ON tm.user_id=g.user_id
                  WHERE g.machine_id=$1 AND tm.team_id=$2 AND g.user_id=$3 AND g.role='owner'
                  FOR SHARE OF g, tm",
                    &[&machine.id, &machine.team_id, &who.user_id()],
                )
                .await?;
            if owner.is_none() {
                return Err(Error::Denied(
                    "only an explicit machine owner may reprovision accounts".into(),
                ));
            }
            let shown = match self
                .rpc
                .call(
                    &host,
                    &json!({"op": "show", "name": machine.host_machine_name}),
                )
                .await
            {
                Ok(shown) => shown,
                Err(error) => {
                    self.audit_in(&tx, who, action, Outcome::Failed, target,
                        json!({"accounts_reprovision": true, "error": error.message(), "reconciliation_required": true})).await?;
                    tx.commit().await?;
                    return Err(error);
                }
            };
            if shown.pointer("/power/state").and_then(Value::as_str) != Some("stopped") {
                if shown.pointer("/power/state").and_then(Value::as_str) == Some("running") {
                    self.write_back(&tx, machine.id, &shown).await?;
                    self.audit_in(
                        &tx,
                        who,
                        action,
                        Outcome::Failed,
                        target,
                        json!({"accounts_reprovision": true, "error": "host reports running"}),
                    )
                    .await?;
                    tx.commit().await?;
                }
                return Err(Error::Conflict(
                    "the host must confirm the machine is stopped before reprovisioning".into(),
                ));
            }
        }
        let (request, owners) = self.start_request_in(&tx, &machine, reprovision).await?;
        let result = self.rpc.call(&host, &request).await.and_then(|reply| {
            validate_accounts_receipt(&owners, &reply)?;
            if reply.pointer("/power/state").and_then(Value::as_str) != Some("running") {
                return Err(Error::Host(
                    "start did not confirm a running machine".into(),
                ));
            }
            Ok(reply)
        });
        let reply = match result {
            Ok(reply) => reply,
            Err(error) => {
                people::quarantine(&tx, machine.id).await?;
                self.audit_in(&tx, who, action, Outcome::Failed, target,
                    json!({"accounts_reprovision": reprovision, "error": error.message(), "reconciliation_required": true})).await?;
                tx.commit().await?;
                return Err(error);
            }
        };
        if reprovision {
            tx.execute(
                "UPDATE machine_accounts SET reprovision_required=false WHERE machine_id=$1",
                &[&machine.id],
            )
            .await?;
        }
        self.record_accounts_in(&tx, machine.id, &owners, &reply)
            .await?;
        let started = self.finish_in(&tx, who, action, target, machine.id, &reply,
            json!({"accounts_reprovision": reprovision, "policy": "unprivileged-v1", "accounts": request["accounts"]})).await?;
        tx.commit().await?;
        Ok(started)
    }

    /// How many machines one person's tokens may start in an hour, from the
    /// audit log so that a restart cannot reset it.
    async fn require_token_start_budget(&self, who: &Principal) -> Result<()> {
        let client = self.pool.get().await?;
        let started: i64 = client
            .query_one(
                "SELECT count(*) FROM audit_events
                  WHERE actor_user_id = $1 AND action = $2 AND outcome = 'ok'
                    AND detail->>'session' = 'cli'
                    AND at > clock_timestamp() - interval '1 hour'",
                &[&who.user_id(), &Action::Start.name()],
            )
            .await?
            .get(0);
        if started >= TOKEN_STARTS_PER_HOUR {
            return Err(Error::TooMany(format!(
                "a CLI token may start {TOKEN_STARTS_PER_HOUR} machines an hour; try later or use the console"
            )));
        }
        Ok(())
    }

    pub async fn stop_machine(&self, who: &Principal, team: &str, name: &str) -> Result<Machine> {
        who.require_browser("Stopping a machine")?;
        let (machine, host, target) = self.machine_for(who, team, name, Action::Stop).await?;
        self.stop_admitted_machine(who, &machine, &host, target, json!({}))
            .await
            .map(|(machine, _)| machine)
    }

    /// Fixed internal callers must establish ownership before entering here.
    /// Returns the host's reply too: only its machine view can prove a stop.
    pub(crate) async fn stop_admitted_machine(
        &self,
        who: &Principal,
        machine: &Machine,
        host: &Host,
        target: Target,
        mut detail: Value,
    ) -> Result<(Machine, Value)> {
        let mut client = self.pool.get().await?;
        let guard = client.transaction().await?;
        guard
            .execute(
                "SELECT pg_advisory_xact_lock($1)",
                &[&machine_lock_key(machine.id)],
            )
            .await?;
        let reply = match self
            .rpc
            .call(
                host,
                &json!({"op": "stop", "name": machine.host_machine_name}),
            )
            .await
        {
            Ok(reply) => reply,
            Err(error) => {
                detail["error"] = json!(error.message());
                self.audit_in(&guard, who, Action::Stop, Outcome::Failed, target, detail)
                    .await?;
                guard.commit().await?;
                return Err(error);
            }
        };
        let view = reply.get("machine").cloned().unwrap_or(Value::Null);
        let stopped = self
            .finish_in(&guard, who, Action::Stop, target, machine.id, &view, detail)
            .await?;
        // A successful RPC is not by itself stop proof. Retain all uncertain
        // guest holds unless the authenticated host confirms the guest stopped.
        if view.pointer("/power/state").and_then(Value::as_str) == Some("stopped") {
            guard
                .execute(
                    "DELETE FROM machine_activity_leases l WHERE l.machine_id=$1 AND (
                   (l.holder LIKE 'guest:%' AND l.expires_at='infinity'::timestamptz)
                   OR EXISTS (SELECT 1 FROM machine_activity_leases h WHERE h.machine_id=$1
                     AND h.holder LIKE 'guest:%' AND h.expires_at='infinity'::timestamptz
                     AND right(h.holder,36)=l.id::text))",
                    &[&machine.id],
                )
                .await?;
        }
        guard.commit().await?;
        Ok((stopped, reply))
    }

    pub async fn resize_machine(
        &self,
        who: &Principal,
        team: &str,
        name: &str,
        resize: MachineResize,
    ) -> Result<Machine> {
        who.require_browser("Resizing a machine")?;
        if resize.vcpus.is_none() && resize.mem_mib.is_none() && resize.disk_gib.is_none() {
            return Err(Error::Invalid("nothing to resize".into()));
        }
        let (machine, host, target) = self.machine_for(who, team, name, Action::Resize).await?;
        self.reserve_resize(team, &machine, &resize).await?;
        let request = json!({
            "op": "resize",
            "name": machine.host_machine_name,
            "vcpus": resize.vcpus,
            "mem_mib": resize.mem_mib,
            "disk_gib": resize.disk_gib,
        });
        let reply = match self.rpc.call(&host, &request).await {
            Ok(reply) => reply,
            Err(err) => {
                // No report can refund a reservation: growth may already have
                // happened. Keep it until qualified reconciliation.
                let show = json!({"op": "show", "name": machine.host_machine_name});
                let report = self.rpc.call(&host, &show).await;
                let mut client = self.pool.get().await?;
                self.record_uncertain_machine(
                    &mut client,
                    who,
                    Action::Resize,
                    target,
                    report,
                    json!({"error": err.message(), "reconciliation_required": true}),
                )
                .await?;
                return Err(err);
            }
        };
        self.finish(who, Action::Resize, target, machine.id, &reply)
            .await
    }

    /// Hold a resize's new size against the team's quota and its host's
    /// capacity, recording it before the host is asked. A resize that only
    /// shrinks is never refused.
    async fn reserve_resize(
        &self,
        team: &str,
        machine: &Machine,
        resize: &MachineResize,
    ) -> Result<()> {
        let policy = &self.placement;
        let old_disk = i64::from(
            machine
                .disk_gib
                .unwrap_or(i32::try_from(policy.assumed_disk_gib).unwrap_or(i32::MAX)),
        );
        let want = Amount::one(
            resize.vcpus.map_or(i64::from(machine.vcpus), i64::from),
            resize.mem_mib.map_or(i64::from(machine.mem_mib), i64::from),
            resize.disk_gib.map_or(old_disk, i64::from),
        );
        let grows = want.vcpus > i64::from(machine.vcpus)
            || want.mem_mib > i64::from(machine.mem_mib)
            || want.disk_gib > old_disk;
        if !grows {
            return Ok(());
        }
        let mut client = self.pool.get().await?;
        let tx = client.transaction().await?;
        let (quota, used) =
            placement::lock_team(&tx, policy, machine.team_id, Some(machine.id)).await?;
        placement::check_quota(team, &quota, &used, &want)?;
        let hosts = placement::lock_hosts(
            &tx,
            policy,
            Some(machine.host_id),
            None,
            None,
            Some(machine.id),
        )
        .await?;
        if !hosts.iter().any(|h| h.fits(policy, &want)) {
            return Err(Error::Conflict(placement::explain(policy, &hosts, &want)));
        }
        let narrow = |v: i64| i32::try_from(v).unwrap_or(i32::MAX);
        let disk = resize
            .disk_gib
            .map(|d| narrow(i64::from(d)))
            .or(machine.disk_gib);
        tx.execute(
            "UPDATE machines SET vcpus = $2, mem_mib = $3, disk_gib = $4 WHERE id = $1",
            &[
                &machine.id,
                &narrow(want.vcpus),
                &narrow(want.mem_mib),
                &disk,
            ],
        )
        .await?;
        tx.commit().await?;
        Ok(())
    }

    /// The clone lands on the source's host (it is a ZFS clone there).
    pub async fn clone_machine(
        &self,
        who: &Principal,
        team_slug: &str,
        source: &str,
        new_name: &str,
    ) -> Result<Machine> {
        who.require_browser("Cloning a machine")?;
        // A clone keeps its source's image, and so its egress class, and a seed's disk.
        let (src, _, _) = self
            .machine_for(who, team_slug, source, Action::Clone)
            .await?;
        if src.image.starts_with(CI_IMAGE_PREFIX) {
            return Err(Error::Denied(format!(
                "{source} is a CI machine, and only the runner clones those"
            )));
        }
        self.clone_admitted(who, team_slug, source, new_name).await
    }

    /// [`Control::clone_machine`], past the check for CI images.
    pub(crate) async fn clone_admitted(
        &self,
        who: &Principal,
        team_slug: &str,
        source: &str,
        new_name: &str,
    ) -> Result<Machine> {
        validate_label("machine", new_name)?;
        // The clone's host is the source's; placement checks it has room.
        let (src, _, src_target) = self
            .machine_for(who, team_slug, source, Action::Clone)
            .await?;
        let team = self.visible_team(who, team_slug).await?;
        let id = Uuid::new_v4();
        let mut client = self.creation_client(id).await?;
        let host_name = host_machine_name(id);
        let spec = NewMachine {
            name: new_name.to_string(),
            image: src.image.clone(),
            vcpus: u8::try_from(src.vcpus).unwrap_or(1),
            mem_mib: u32::try_from(src.mem_mib).unwrap_or(128),
            disk_gib: src.disk_gib.and_then(|d| u32::try_from(d).ok()),
            region: None,
        };
        let host = self
            .place_and_reserve(
                &mut client,
                who,
                id,
                &team,
                new_name,
                &host_name,
                &spec,
                Some(&src),
                None,
                None,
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
            "cert_access": self.cert_access(),
        });
        match self.rpc.call(&host, &request).await {
            Ok(view) => {
                let tx = client.transaction().await?;
                let machine = self
                    .finish_in(
                        &tx,
                        who,
                        Action::Clone,
                        target,
                        id,
                        &view,
                        json!({"source": source, "name": new_name}),
                    )
                    .await?;
                tx.commit().await?;
                Ok(machine)
            }
            Err(err) => {
                // A lost reply is not proof that the host did nothing. Keep
                // the reserved identity and reconcile that exact host name.
                let report = self
                    .rpc
                    .call(&host, &json!({"op": "show", "name": host_name}))
                    .await;
                self.record_uncertain_machine(
                    &mut client, who, Action::Clone, target, report,
                    json!({"source": source, "name": new_name, "error": err.message(), "reconciliation_required": true}),
                )
                .await?;
                Err(err)
            }
        }
    }

    pub async fn delete_machine(&self, who: &Principal, team: &str, name: &str) -> Result<()> {
        who.require_browser("Deleting a machine")?;
        let (machine, host, target) = self.machine_for(who, team, name, Action::Delete).await?;
        // Its trial copies go first: each is a clone of its disk.
        self.remove_trials_of(who, &machine).await?;
        self.delete_admitted_machine(who, &machine, &host, target, json!({"name": name}))
            .await
    }

    /// Share lifecycle mechanics without granting general machine authority.
    async fn delete_admitted_machine(
        &self,
        who: &Principal,
        machine: &Machine,
        host: &Host,
        target: Target,
        mut detail: Value,
    ) -> Result<()> {
        let heartbox = self.require_heartbox_delete(machine.id).await?;
        let mut client = self.pool.get().await?;
        let tx = client.transaction().await?;
        tx.execute(
            "SELECT pg_advisory_xact_lock($1)",
            &[&machine_lock_key(machine.id)],
        )
        .await?;
        // Heartbox has its own ownership and absence protocol.
        let exists = !heartbox || self.heartbox_live_view(host, machine).await?.is_some();
        if exists
            && let Err(error) = self
                .rpc
                .call(
                    host,
                    &json!({"op":"delete", "name":machine.host_machine_name}),
                )
                .await
        {
            // A lost reply cannot prove deletion. For ordinary machines,
            // the host may instead prove absence and durably fence the
            // name; partial resources or an unreachable host keep the row.
            let fenced = if heartbox {
                false
            } else {
                matches!(
                    self.rpc
                        .call(
                            host,
                            &json!({"op":"retire_absent_machine", "name":machine.host_machine_name})
                        )
                        .await,
                    Ok(Value::Bool(true))
                )
            };
            if !fenced {
                detail["error"] = json!(error.message());
                self.audit_in(&tx, who, Action::Delete, Outcome::Failed, target, detail)
                    .await?;
                tx.commit().await?;
                return Err(error);
            }
            detail["host_delete_reply"] = json!("unconfirmed; fenced absence proved");
        }
        if heartbox {
            self.verify_heartbox_absent(host, machine).await?;
        }
        tx.execute("DELETE FROM machines WHERE id = $1", &[&machine.id])
            .await?;
        self.audit_in(&tx, who, Action::Delete, Outcome::Ok, target, detail)
            .await?;
        tx.commit().await?;
        Ok(())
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
        self.issue_certificate(who, team, name, public_key, None, None)
            .await
    }

    /// A certificate for the control plane's agent key, acting for `who` in a
    /// thread: the same checks and record as a person's, with the thread and
    /// call in its key id so sshd logs and the record show which call it was.
    /// It forces [`crate::sshca::AGENT_FORCE_COMMAND`], so agent code runs with
    /// `no_new_privs`; the guest dispatcher also confines human login lineages.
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
        self.issue_certificate(
            who,
            team,
            name,
            public_key,
            Some(&note),
            Some(crate::sshca::AGENT_FORCE_COMMAND),
        )
        .await
    }

    /// A certificate for one browser terminal session's key, acting as `who`:
    /// the same checks and record as `hearth ssh`, with the session in its
    /// key id.
    pub async fn issue_terminal_certificate(
        &self,
        who: &Principal,
        team: &str,
        name: &str,
        public_key: &str,
        session: uuid::Uuid,
    ) -> Result<IssuedCertificate> {
        let note = format!("terminal={session}");
        self.issue_certificate(who, team, name, public_key, Some(&note), None)
            .await
    }

    /// A certificate for a key the control plane made to act as `who` once
    /// (a pi-durable check), with `note` (`[a-z]+=<uuid>`) in its key id.
    pub(crate) async fn issue_noted_certificate(
        &self,
        who: &Principal,
        team: &str,
        name: &str,
        public_key: &str,
        note: &str,
    ) -> Result<IssuedCertificate> {
        self.issue_certificate(who, team, name, public_key, Some(note), None)
            .await
    }

    async fn issue_certificate(
        &self,
        who: &Principal,
        team: &str,
        name: &str,
        public_key: &str,
        note: Option<&str>,
        force_command: Option<&str>,
    ) -> Result<IssuedCertificate> {
        let ca = self
            .ssh_ca
            .as_ref()
            .ok_or_else(|| Error::Invalid("this control plane has no SSH CA".into()))?;
        validate_user_key(public_key)?;
        self.check_warfare_key(who, public_key).await?;
        let (machine, _host, target) = self.machine_for(who, team, name, Action::Ssh).await?;
        if machine.state == "creating" {
            return Err(Error::Conflict(format!(
                "{team}/{name} is still being created"
            )));
        }
        let user = who
            .user_id()
            .ok_or_else(|| Error::Denied("only users receive SSH certificates".into()))?;
        let mut client = self.pool.get().await?;
        let (login, _uid, email, live) =
            people::identity_and_email(&*client, user, Some(machine.id)).await?;
        // A running machine has the accounts its last start wrote; someone
        // granted since then gets theirs at the next start.
        if machine.state == "running" && !live {
            return Err(Error::Conflict(format!(
                "your account on {team}/{name} is created when it next starts: stop and start it, then connect again"
            )));
        }
        let principal = people::principal(&machine.host_machine_name, &login);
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
            .sign(public_key, &key_id, &principal, serial, force_command)
            .await?;
        // The record and its audit row commit together; on failure the signed
        // certificate is dropped, never returned.
        let tx = client.transaction().await?;
        let row = tx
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
                    &principal,
                    &key_id,
                    &signed.fingerprint,
                    &(VALID_AFTER_SECS as f64),
                    &(VALID_BEFORE_SECS as f64),
                ],
            )
            .await?;
        self.audit_in(
            &tx,
            who,
            Action::Ssh,
            Outcome::Ok,
            target,
            json!({"serial": serial.to_string(), "fingerprint": signed.fingerprint}),
        )
        .await?;
        tx.commit().await?;
        Ok(IssuedCertificate {
            certificate: signed.certificate,
            principal,
            login,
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
    pub async fn open_tunnel(&self, who: &Principal, team: &str, name: &str) -> Result<TunnelTicket>
    where
        R: 'static,
    {
        self.tunnel_for(who, team, name, TunnelFor::Person).await
    }

    /// [`Self::open_tunnel`] for a visitor to a published app, carried as `owner`, the
    /// route's owner. A machine that is not running stays that way and this is a
    /// `Conflict`: see [`TunnelFor::PublishedApp`].
    pub async fn open_app_tunnel(
        &self,
        owner: &Principal,
        team: &str,
        name: &str,
    ) -> Result<TunnelTicket>
    where
        R: 'static,
    {
        self.tunnel_for(owner, team, name, TunnelFor::PublishedApp)
            .await
    }

    async fn tunnel_for(
        &self,
        who: &Principal,
        team: &str,
        name: &str,
        purpose: TunnelFor,
    ) -> Result<TunnelTicket>
    where
        R: 'static,
    {
        let (machine, host, target) = self.machine_for(who, team, name, Action::Ssh).await?;
        self.require_heartbox_machine_current(machine.id).await?;
        let lock = self.activity.lock_for(machine.id);
        let _serial = lock.lock().await;
        self.activity.opened(machine.id);
        // Visible to every instance's idle sweep before anything else.
        let lease = Uuid::new_v4();
        let (lost_tx, lost) = tokio::sync::watch::channel(false);
        let mut ticket = TunnelTicket {
            machine_id: machine.id,
            guest_addr: std::net::SocketAddr::from(([0, 0, 0, 0], 22)),
            activity: self.activity.clone(),
            pool: self.pool.clone(),
            lease,
            renewal: None,
            lost,
            forwarder: None,
            closed: false,
        };
        let client = self.pool.get().await?;
        client
            .execute(
                "INSERT INTO machine_activity_leases (id, machine_id, holder, expires_at)
                 VALUES ($1, $2, $3, clock_timestamp() + make_interval(secs => $4))",
                &[
                    &lease,
                    &machine.id,
                    &self.instance,
                    &(ACTIVITY_LEASE.as_secs_f64()),
                ],
            )
            .await?;
        ticket.renewal = Some(tokio::spawn(renew_activity(
            self.pool.clone(),
            lease,
            lost_tx,
        )));
        drop(client);
        // Wake against a stop by any instance's sweep.
        let mut guard_client = self.pool.get().await?;
        let guard = guard_client.transaction().await?;
        guard
            .execute(
                "SELECT pg_advisory_xact_lock($1)",
                &[&machine_lock_key(machine.id)],
            )
            .await?;
        // Ask the host, not the cache: a VMM that crashed shows as stopped
        // there, and gets started instead of dialled.
        let shown = match self
            .rpc
            .call(
                &host,
                &json!({"op": "show", "name": machine.host_machine_name}),
            )
            .await
        {
            Ok(reply) => reply,
            Err(err) => {
                self.audit_in(
                    &guard,
                    who,
                    Action::Ssh,
                    Outcome::Failed,
                    target,
                    json!({"error": err.message()}),
                )
                .await?;
                guard.commit().await?;
                return Err(err);
            }
        };
        let current = self.write_back(&guard, machine.id, &shown).await?;
        let running = match current.state.as_str() {
            "running" => current,
            "creating" => {
                return Err(Error::Conflict(format!(
                    "{team}/{name} is still being created"
                )));
            }
            _ if purpose == TunnelFor::PublishedApp => {
                return Err(Error::Conflict(format!("{team}/{name} is not running")));
            }
            _ => {
                let (request, owners) = self.start_request_in(&guard, &current, false).await?;
                let result = self.rpc.call(&host, &request).await.and_then(|reply| {
                    validate_accounts_receipt(&owners, &reply)?;
                    if reply.pointer("/power/state").and_then(Value::as_str) != Some("running") {
                        return Err(Error::Host("wake did not confirm a running machine".into()));
                    }
                    Ok(reply)
                });
                let reply = match result {
                    Ok(reply) => reply,
                    Err(err) => {
                        people::quarantine(&guard, current.id).await?;
                        self.audit_in(
                            &guard,
                            who,
                            Action::Start,
                            Outcome::Failed,
                            target,
                            json!({"error": err.message(), "reconciliation_required": true}),
                        )
                        .await?;
                        guard.commit().await?;
                        return Err(err);
                    }
                };
                self.record_accounts_in(&guard, current.id, &owners, &reply)
                    .await?;
                self.finish_in(
                    &guard,
                    who,
                    Action::Start,
                    target,
                    current.id,
                    &reply,
                    json!({"reason": "wake"}),
                )
                .await?
            }
        };
        let user = who
            .user_id()
            .ok_or_else(|| Error::Denied("only users reach guest accounts".into()))?;
        if !people::has_live_account(&guard, running.id, user).await? {
            return Err(Error::Conflict(
                "your guest account has no committed unprivileged provisioning receipt; stop and reprovision the machine".into(),
            ));
        }
        ticket.guest_addr = match self.guest_route {
            crate::config::GuestRoute::Direct => {
                let ip: std::net::Ipv4Addr = running
                    .guest_ip
                    .as_deref()
                    .and_then(|ip| ip.parse().ok())
                    .ok_or_else(|| Error::Host(format!("{team}/{name} has no address")))?;
                std::net::SocketAddr::from((ip, 22))
            }
            // Through the host's vsock relay, behind a loopback forwarder that
            // lives as long as this ticket.
            crate::config::GuestRoute::Host => {
                let (addr, task) = forward_to_guest(
                    self.rpc.clone(),
                    host.clone(),
                    running.host_machine_name.clone(),
                    ticket.activity_lost(),
                )
                .await?;
                ticket.forwarder = Some(task);
                addr
            }
        };
        guard
            .execute(
                "UPDATE machines SET last_activity_at = clock_timestamp() WHERE id = $1",
                &[&machine.id],
            )
            .await?;
        // The chain names the owner, so it says when the owner did not ask for this.
        let detail = match purpose {
            TunnelFor::Person => json!({"tunnel": "open"}),
            TunnelFor::PublishedApp => json!({"tunnel": "open", "for": "published_app"}),
        };
        self.audit_in(&guard, who, Action::Ssh, Outcome::Ok, target, detail)
            .await?;
        guard.commit().await?;
        Ok(ticket)
    }

    /// Observe launch intent without modifying it. Host show may refresh power.
    pub async fn launch_recovery(&self, who: &Principal, team: &str, name: &str) -> Result<Value> {
        let (machine, host, _) = self
            .machine_for(who, team, name, Action::ViewMachine)
            .await?;
        let view = self
            .rpc
            .call(
                &host,
                &json!({"op":"show", "name":machine.host_machine_name}),
            )
            .await?;
        let incomplete = view
            .get("launch_incomplete")
            .and_then(Value::as_bool)
            .ok_or_else(|| Error::Host("host does not report launch recovery status".into()))?;
        let running = match view.pointer("/power/state").and_then(Value::as_str) {
            Some("running") => true,
            Some("stopped") => false,
            _ => return Err(Error::Host("host did not report valid power state".into())),
        };
        let reason = view.get("launch_recovery_reason").and_then(Value::as_str);
        Ok(json!({"incomplete":incomplete, "running":running, "reason":reason}))
    }

    /// Explicit retry never stops a VMM: the host proves quiescence itself.
    pub async fn retry_launch_recovery(
        &self,
        who: &Principal,
        team: &str,
        name: &str,
    ) -> Result<Machine> {
        let (machine, host, target) = self.machine_for(who, team, name, Action::Stop).await?;
        let mut client = self.pool.get().await?;
        let tx = client.transaction().await?;
        tx.execute(
            "SELECT pg_advisory_xact_lock($1)",
            &[&machine_lock_key(machine.id)],
        )
        .await?;
        let view = match self
            .rpc
            .call(
                &host,
                &json!({"op":"reconcile_launch", "name":machine.host_machine_name}),
            )
            .await
        {
            Ok(view) if view.pointer("/power/state").and_then(Value::as_str) == Some("stopped") => {
                view
            }
            result => {
                let error = match result {
                    Err(error) => error,
                    Ok(_) => Error::Host("host did not confirm a stopped machine".into()),
                };
                self.audit_in(
                    &tx,
                    who,
                    Action::Stop,
                    Outcome::Failed,
                    target,
                    json!({"reason":"launch_recovery", "error":error.message()}),
                )
                .await?;
                tx.commit().await?;
                return Err(error);
            }
        };
        let repaired = self
            .finish_in(
                &tx,
                who,
                Action::Stop,
                target,
                machine.id,
                &view,
                json!({"reason":"launch_recovery"}),
            )
            .await?;
        tx.commit().await?;
        Ok(repaired)
    }

    /// List only current machine owners to a person allowed to view it.
    pub async fn machine_owner_contacts(
        &self,
        who: &Principal,
        team: &str,
        name: &str,
    ) -> Result<Vec<Value>> {
        let (machine, _, _) = self
            .machine_for(who, team, name, Action::ViewMachine)
            .await?;
        let client = self.pool.get().await?;
        let rows = client.query("SELECT u.email,u.display_name FROM machine_grants g JOIN users u ON u.id=g.user_id JOIN team_members tm ON tm.user_id=g.user_id AND tm.team_id=$2 WHERE g.machine_id=$1 AND g.role='owner' ORDER BY lower(u.email)", &[&machine.id, &machine.team_id]).await?;
        Ok(rows.iter().map(|row| json!({"email":row.get::<_, Option<String>>(0), "display_name":row.get::<_, Option<String>>(1)})).collect())
    }

    /// Diagnose an unresolved creation without deleting its resources. Host
    /// show may refresh power. An in-flight creator retains the same lock, so
    /// its resources are not described as abandoned while it is running.
    pub async fn creation_recovery(
        &self,
        who: &Principal,
        team: &str,
        name: &str,
    ) -> Result<Value> {
        let (machine, host, _) = self
            .machine_for(who, team, name, Action::ViewMachine)
            .await?;
        let response = |status: &str| json!({"status":status, "host":host.name, "host_machine_name":machine.host_machine_name});
        if machine.state != "creating" {
            return Ok(response("resolved"));
        }
        let mut client = self.pool.get().await?;
        let tx = client.transaction().await?;
        let locked: bool = tx
            .query_one(
                "SELECT pg_try_advisory_xact_lock($1)",
                &[&machine_lock_key(machine.id)],
            )
            .await?
            .get(0);
        if !locked {
            return Ok(response("in_progress"));
        }
        if tx
            .query_opt(
                "SELECT 1 FROM machines WHERE id=$1 AND state='creating'",
                &[&machine.id],
            )
            .await?
            .is_none()
        {
            return Ok(response("resolved"));
        }
        match self
            .rpc
            .call(
                &host,
                &json!({"op":"show", "name":machine.host_machine_name}),
            )
            .await
        {
            Ok(view)
                if view.get("name").and_then(Value::as_str)
                    == Some(machine.host_machine_name.as_str())
                    && matches!(
                        view.pointer("/power/state").and_then(Value::as_str),
                        Some("running" | "stopped")
                    ) =>
            {
                Ok(response("recovering"))
            }
            Ok(_) => Ok(response("host_unavailable")),
            Err(_) => match self
                .rpc
                .call(
                    &host,
                    &json!({"op":"resource_presence", "name":machine.host_machine_name}),
                )
                .await
            {
                Ok(Value::Bool(true)) => Ok(response("resource_present")),
                Ok(Value::Bool(false)) => Ok(response("recovering")),
                _ => Ok(response("host_unavailable")),
            },
        }
    }

    /// Bound maintenance observations independently of the longer timeout
    /// used for interactive operations such as guest boot.
    async fn reconciliation_call(&self, host: &Host, request: &Value) -> Result<Value> {
        tokio::time::timeout(
            std::time::Duration::from_secs(5),
            self.rpc.call(host, request),
        )
        .await
        .map_err(|_| Error::Host(format!("reconciliation timed out on {}", host.name)))?
    }

    /// Recover ordinary reservations without replaying create or clone. A
    /// host-side fence is required before releasing an absent identity: an
    /// earlier timed-out RPC may still reach the host later.
    pub async fn reconcile_creating_machines(&self) -> Result<Vec<Uuid>> {
        let mut client = self.pool.get().await?;
        let sql = format!("SELECT {MACHINE_COLUMNS} FROM machines m WHERE m.state='creating'
                AND NOT EXISTS (SELECT 1 FROM heartbox_sessions h WHERE h.resource_id=m.id)
                AND NOT EXISTS (SELECT 1 FROM fleet_environments e WHERE e.attempt_id=m.id AND e.backend='heartbox')");
        let candidates: Vec<Machine> = client
            .query(&sql, &[])
            .await?
            .iter()
            .map(Machine::from_row)
            .collect();
        let mut resolved = Vec::new();
        for candidate in candidates {
            let tx = client.transaction().await?;
            let locked: bool = tx
                .query_one(
                    "SELECT pg_try_advisory_xact_lock($1)",
                    &[&machine_lock_key(candidate.id)],
                )
                .await?
                .get(0);
            if !locked {
                continue;
            }
            if tx
                .query_opt(
                    "SELECT 1 FROM machines WHERE id=$1 AND state='creating'",
                    &[&candidate.id],
                )
                .await?
                .is_none()
            {
                continue;
            }
            let Some(host) = registry::host_by_id(&tx, candidate.host_id).await? else {
                continue;
            };
            let shown = self
                .reconciliation_call(
                    &host,
                    &json!({"op":"show", "name":candidate.host_machine_name}),
                )
                .await;
            let outcome = match shown {
                Ok(view) => {
                    if view.get("name").and_then(Value::as_str)
                        != Some(candidate.host_machine_name.as_str())
                        || !matches!(
                            view.pointer("/power/state").and_then(Value::as_str),
                            Some("running" | "stopped")
                        )
                    {
                        continue;
                    }
                    self.write_back(&tx, candidate.id, &view).await?;
                    "adopted"
                }
                Err(_) => {
                    let retired = self.reconciliation_call(&host, &json!({"op":"retire_absent_machine", "name":candidate.host_machine_name})).await;
                    if !matches!(retired, Ok(Value::Bool(true))) {
                        continue;
                    }
                    tx.execute(
                        "DELETE FROM machines WHERE id=$1 AND state='creating'",
                        &[&candidate.id],
                    )
                    .await?;
                    "retired_absent"
                }
            };
            self.audit_in(
                &tx,
                &Principal::System,
                if candidate.cloned_from.is_some() {
                    Action::Clone
                } else {
                    Action::CreateMachine
                },
                Outcome::Ok,
                Target {
                    team: Some(candidate.team_id),
                    machine: Some(candidate.id),
                    host: Some(host.id),
                },
                json!({"reconciliation": outcome}),
            )
            .await?;
            tx.commit().await?;
            resolved.push(candidate.id);
        }
        Ok(resolved)
    }

    /// Refresh cached power from an authenticated host view. A stopped host
    /// with an incomplete launch is repaired only by the host's existing
    /// quiescence-checked reconcile operation. The historical method name is
    /// retained for callers; both running and stopped caches are examined.
    pub async fn reconcile_running_machines(&self) -> Result<Vec<Uuid>> {
        let mut client = self.pool.get().await?;
        let candidates: Vec<Machine> = client
            .query(
                &format!(
                    "SELECT {MACHINE_COLUMNS} FROM machines WHERE state IN ('running','stopped')"
                ),
                &[],
            )
            .await?
            .iter()
            .map(Machine::from_row)
            .collect();
        let mut changed = Vec::new();
        for candidate in candidates {
            let tx = client.transaction().await?;
            let locked: bool = tx
                .query_one(
                    "SELECT pg_try_advisory_xact_lock($1)",
                    &[&machine_lock_key(candidate.id)],
                )
                .await?
                .get(0);
            if !locked {
                continue;
            }
            let Some(row) = tx
                .query_opt(
                    "SELECT state FROM machines WHERE id=$1 AND state IN ('running','stopped')",
                    &[&candidate.id],
                )
                .await?
            else {
                continue;
            };
            let cached: String = row.get(0);
            let Some(host) = registry::host_by_id(&tx, candidate.host_id).await? else {
                continue;
            };
            let mut view = match self
                .reconciliation_call(
                    &host,
                    &json!({"op":"show", "name":candidate.host_machine_name}),
                )
                .await
            {
                Ok(view) => view,
                Err(error) => {
                    eprintln!(
                        "hearth-control: machine reconciliation on {}: {error}",
                        host.name
                    );
                    continue;
                }
            };
            let mut repaired = false;
            if view.pointer("/power/state").and_then(Value::as_str) == Some("stopped")
                && view.get("launch_incomplete").and_then(Value::as_bool) == Some(true)
            {
                match self
                    .reconciliation_call(
                        &host,
                        &json!({"op":"reconcile_launch", "name":candidate.host_machine_name}),
                    )
                    .await
                {
                    Ok(reconciled)
                        if reconciled.pointer("/power/state").and_then(Value::as_str)
                            == Some("stopped") =>
                    {
                        view = reconciled;
                        repaired = true;
                    }
                    Ok(_) => eprintln!(
                        "hearth-control: invalid launch reconciliation reply on {}",
                        host.name
                    ),
                    Err(error) => eprintln!(
                        "hearth-control: launch reconciliation on {}: {error}",
                        host.name
                    ),
                }
            }
            let observed = view.pointer("/power/state").and_then(Value::as_str);
            if matches!(observed, Some("running" | "stopped"))
                && (observed != Some(cached.as_str()) || repaired)
            {
                self.write_back(&tx, candidate.id, &view).await?;
                tx.commit().await?;
                changed.push(candidate.id);
            }
        }
        Ok(changed)
    }

    /// Stop running machines that nobody is using: no open tunnel, no tool
    /// call running on a running thread, and both their last tunnel activity
    /// and their last state change older than their `idle_stop_minutes`.
    /// Returns the machines stopped.
    pub async fn idle_sweep(&self) -> Result<Vec<Uuid>> {
        let mut client = self.pool.get().await?;
        let idle = |extra: &str| {
            format!(
                "SELECT {MACHINE_COLUMNS} FROM machines
                 WHERE state = 'running'
                   AND GREATEST(COALESCE(last_activity_at, created_at), COALESCE(state_checked_at, created_at))
                       < clock_timestamp() - make_interval(mins => idle_stop_minutes)
                   AND NOT EXISTS (SELECT 1 FROM machine_activity_leases l
                                    WHERE l.machine_id = machines.id AND l.expires_at > clock_timestamp())
                   AND NOT EXISTS (SELECT 1 FROM provider_runtime_sessions s
                                    WHERE s.machine_id = machines.id AND s.state IN ('active','cleanup_uncertain'))
                   -- A call still running on a running thread: its command
                   -- may outlive its control plane (detached-tool-calls.md).
                   AND NOT EXISTS (SELECT 1 FROM threads t
                                     JOIN thread_tool_calls c ON c.thread_id = t.id
                                    WHERE t.machine_id = machines.id AND t.state = 'running'
                                      AND c.state = 'running')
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
            // Another instance may be waking it, or sweeping it: leave it.
            let guard = client.transaction().await?;
            let locked: bool = guard
                .query_one(
                    "SELECT pg_try_advisory_xact_lock($1)",
                    &[&machine_lock_key(candidate.id)],
                )
                .await?
                .get(0);
            if !locked {
                continue;
            }
            let still_idle = guard
                .query_opt(&idle("AND id = $1"), &[&candidate.id])
                .await?
                .is_some();
            if !still_idle {
                continue;
            }
            let Some(host) = registry::host_by_id(&guard, candidate.host_id).await? else {
                continue;
            };
            let target = Target {
                team: Some(candidate.team_id),
                machine: Some(candidate.id),
                host: Some(host.id),
            };
            let reply = match self
                .rpc
                .call(
                    &host,
                    &json!({"op": "stop", "name": candidate.host_machine_name}),
                )
                .await
            {
                Ok(reply) => reply,
                Err(error) => {
                    self.audit_in(
                        &guard,
                        &Principal::System,
                        Action::Stop,
                        Outcome::Failed,
                        target,
                        json!({"error": error.message(), "reason": "idle"}),
                    )
                    .await?;
                    guard.commit().await?;
                    continue;
                }
            };
            let view = reply.get("machine").cloned().unwrap_or(Value::Null);
            self.finish_in(
                &guard,
                &Principal::System,
                Action::Stop,
                target,
                candidate.id,
                &view,
                json!({"reason": "idle", "idle_stop_minutes": candidate.idle_stop_minutes}),
            )
            .await?;
            guard.commit().await?;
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
        let mut client = self.pool.get().await?;
        let tx = client.transaction().await?;
        let row = tx
            .query_one(
                &format!("UPDATE machines SET idle_stop_minutes = $2 WHERE id = $1 RETURNING {MACHINE_COLUMNS}"),
                &[&machine.id, &minutes],
            )
            .await?;
        self.audit_in(
            &tx,
            who,
            Action::Configure,
            Outcome::Ok,
            target,
            json!({"idle_stop_minutes": minutes}),
        )
        .await?;
        tx.commit().await?;
        Ok(Machine::from_row(&row))
    }

    /// The caller's login on every machine, assigned on first use.
    pub async fn my_login(&self, who: &Principal) -> Result<Option<String>> {
        let Some(user) = who.user_id() else {
            return Ok(None);
        };
        let client = self.pool.get().await?;
        Ok(Some(people::identity(&*client, user).await?.0))
    }

    /// Everyone with an account on the machine, or who gets one at its next
    /// start (K-D1 B). Needs `machine.view`.
    pub async fn machine_accounts(
        &self,
        who: &Principal,
        team: &str,
        name: &str,
    ) -> Result<Vec<MachineAccount>> {
        let (machine, _, _) = self
            .machine_for(who, team, name, Action::ViewMachine)
            .await?;
        let client = self.pool.get().await?;
        let rows = client
            .query(
                &format!(
                    "WITH allowed AS ({allowed})
                     SELECT u.email, u.display_name, u.unix_name, u.unix_uid, COALESCE(a.reprovision_required, false),
                            a.last_written_at IS NOT NULL, a.locked_at IS NOT NULL,
                            u.id IN (SELECT user_id FROM allowed)
                       FROM users u
                       LEFT JOIN machine_accounts a ON a.machine_id = $2 AND a.user_id = u.id
                      WHERE u.id IN (SELECT user_id FROM allowed) OR a.machine_id IS NOT NULL
                      ORDER BY u.unix_name NULLS LAST, lower(u.email)",
                    allowed = people::PROVISION_SQL
                ),
                &[&machine.team_id, &machine.id],
            )
            .await?;
        Ok(rows
            .iter()
            .map(|r| {
                let (written, locked, allowed): (bool, bool, bool) = (r.get(5), r.get(6), r.get(7));
                MachineAccount {
                    email: r.get(0),
                    display_name: r.get(1),
                    login: r.get(2),
                    uid: r.get(3),
                    status: match (r.get::<_, bool>(4), allowed, written && !locked, locked) {
                        (true, _, _, _) => "reprovision_required",
                        (false, true, true, _) => "active",
                        (false, true, false, _) => "next_start",
                        (false, false, _, true) => "locked",
                        (false, false, _, false) => "locks_at_next_start",
                    }
                    .into(),
                }
            })
            .collect())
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

    /// The caller's grant on each machine. Machines they hold nothing on are
    /// absent, team admins' included: being an admin grants no machine role.
    /// The console uses it to offer only what will be allowed.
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
        let ids: Vec<Uuid> = machines.iter().map(|m| m.id).collect();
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

    /// The teams among `machines`' teams where the caller is an owner or an
    /// admin: those may grant roles on every machine of the team, with or
    /// without a role of their own.
    pub async fn admin_teams(
        &self,
        who: &Principal,
        machines: &[Machine],
    ) -> Result<std::collections::HashSet<Uuid>> {
        let mut teams = std::collections::HashSet::new();
        let Some(user) = who.user_id() else {
            return Ok(teams);
        };
        let client = self.pool.get().await?;
        for team in machines
            .iter()
            .map(|m| m.team_id)
            .collect::<std::collections::HashSet<_>>()
        {
            if registry::team_role(&*client, team, user).await? >= Some(TeamRole::Admin) {
                teams.insert(team);
            }
        }
        Ok(teams)
    }

    /// The public base images machines can be created from by name, for any
    /// signed-in person. A team's templates are listed to its members only.
    pub async fn list_images(&self, who: &Principal) -> Result<Vec<Value>> {
        if who.user_id().is_none() {
            return Err(Error::Denied("only users list images".into()));
        }
        let client = self.pool.get().await?;
        let mut images = Vec::new();
        for host in registry::hosts(&*client).await? {
            let reply = self.rpc.call(&host, &json!({"op": "images"})).await?;
            // An image materialized from an artifact is private: a team's
            // template, listed only to that team (`list_templates`).
            for image in reply
                .as_array()
                .into_iter()
                .flatten()
                .filter(|image| image["artifact"].is_null())
            {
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
    /// who grant roles on them, otherwise those the caller holds a grant on.
    /// Seeing a machine here is not a role on it.
    pub async fn list_machines(&self, who: &Principal, team_slug: &str) -> Result<Vec<Machine>> {
        let team = self.visible_team(who, team_slug).await?;
        let Some(user) = who.user_id() else {
            return Err(Error::Denied("only users list machines".into()));
        };
        let client = self.pool.get().await?;
        let role = registry::team_role(&*client, team.id, user).await?;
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
        who.require_recent_sign_in("Sharing a machine")?;
        let (m, _, target) = self
            .machine_for(who, team_slug, machine, Action::Share)
            .await?;
        let mut client = self.pool.get().await?;
        let tx = client.transaction().await?;
        // A07: hold the membership row until the grant commits. A removal
        // locks it FOR UPDATE, so the two serialize: either the removal sees
        // (and deletes) this grant, or this check sees the person gone.
        let member = tx
            .query_opt(
                "SELECT 1 FROM team_members WHERE team_id = $1 AND user_id = $2 FOR SHARE",
                &[&m.team_id, &user],
            )
            .await?;
        if member.is_none() {
            return Err(Error::Invalid(format!(
                "user {user} is not a member of team {team_slug}; add them to the team first"
            )));
        }
        tx.execute(
            "INSERT INTO machine_grants (machine_id, user_id, role) VALUES ($1, $2, $3)
             ON CONFLICT (machine_id, user_id) DO UPDATE SET role = EXCLUDED.role",
            &[&m.id, &user, &registry::machine_role_str(role)],
        )
        .await?;
        self.audit_in(
            &tx,
            who,
            Action::Share,
            Outcome::Ok,
            target,
            json!({"user": user, "role": registry::machine_role_str(role)}),
        )
        .await?;
        tx.commit().await?;
        Ok(())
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
        let mut client = self.pool.get().await?;
        let tx = client.transaction().await?;
        tx.execute(
            "DELETE FROM machine_grants WHERE machine_id = $1 AND user_id = $2",
            &[&m.id, &user],
        )
        .await?;
        self.audit_in(
            &tx,
            who,
            Action::Share,
            Outcome::Ok,
            target,
            json!({"user": user, "revoked": true}),
        )
        .await?;
        tx.commit().await?;
        Ok(())
    }

    /// Count ledger attempts once, never the ancestor-inclusive thread counters.
    pub async fn usage(
        &self,
        who: &Principal,
        team_slug: Option<&str>,
        team_scope: bool,
        days: i64,
        before: Option<i64>,
    ) -> Result<Value> {
        let user = who
            .user_id()
            .ok_or_else(|| Error::Denied("usage requires a person".into()))?;
        if !(1..=366).contains(&days) || before.is_some_and(|v| v <= 0) {
            return Err(Error::Invalid(
                "usage needs 1–366 days and a positive pagination cursor".into(),
            ));
        }
        let team = match team_slug {
            Some(slug) => Some(self.visible_team(who, slug).await?.id),
            None => None,
        };
        if team_scope {
            let team = team.ok_or_else(|| Error::Invalid("team scope requires a team".into()))?;
            self.require(
                who,
                Action::ViewAudit,
                Target {
                    team: Some(team),
                    machine: None,
                    host: None,
                },
            )
            .await?;
        }
        let mut client = self.pool.get().await?;
        let tx = client
            .build_transaction()
            .isolation_level(tokio_postgres::IsolationLevel::RepeatableRead)
            .read_only(true)
            .start()
            .await?;
        // Keep database precision for filtering: rounding to whole seconds can
        // exclude calls already committed earlier in this request's second.
        let snapshot_micros: i64 = tx
            .query_one(
                "SELECT (extract(epoch FROM transaction_timestamp()) * 1000000)::bigint",
                &[],
            )
            .await?
            .get(0);
        let since_micros = snapshot_micros - days * 86_400_000_000;
        let snapshot = snapshot_micros / 1_000_000;
        let since = since_micros / 1_000_000;
        let filter = "FROM model_calls_accounted AS model_calls WHERE started_at >= to_timestamp($1::bigint::double precision / 1000000.0) AND started_at <= to_timestamp($2::bigint::double precision / 1000000.0) AND ($3::uuid IS NULL OR team_id = $3) AND ($4::boolean OR user_id = $5)";
        // Historical zero prices remain uncertain. Only a gateway's paired,
        // append-only exact finalization proves that zero is a measured charge.
        let known_cost = "input_tokens IS NOT NULL AND output_tokens IS NOT NULL AND
            (cost_micros > 0 OR (cost_micros = 0 AND EXISTS (
                SELECT 1 FROM gateway_reservations r JOIN gateway_finalizations f ON f.reservation_id=r.id
                WHERE r.model_call_id=model_calls.id AND f.kind='exact' AND f.charged_micros=0)))";
        let groups = tx.query(&format!("SELECT to_char(started_at AT TIME ZONE 'UTC', 'YYYY-MM-DD'), model, purpose, count(*)::bigint,
            count(*) FILTER (WHERE outcome IS NULL OR outcome = 'abandoned')::bigint,
            count(*) FILTER (WHERE input_tokens IS NULL OR output_tokens IS NULL)::bigint,
            sum(input_tokens)::bigint, sum(output_tokens)::bigint, sum(cache_read_tokens)::bigint, sum(cache_write_tokens)::bigint,
            sum(cost_micros) FILTER (WHERE {known_cost})::bigint,
            count(*) FILTER (WHERE NOT COALESCE(({known_cost}),false))::bigint,
            count(*) FILTER (WHERE outcome IN ('error','cancelled'))::bigint,
            count(*) FILTER (WHERE outcome IN ('error','cancelled') AND (input_tokens IS NULL OR output_tokens IS NULL))::bigint,
            count(*) FILTER (WHERE input_tokens IS NOT NULL AND output_tokens IS NOT NULL AND NOT COALESCE(({known_cost}),false))::bigint
            {filter} GROUP BY 1, 2, 3 ORDER BY 1, 2, 3"), &[&since_micros, &snapshot_micros, &team, &team_scope, &user]).await?;
        let groups: Vec<Value> = groups.iter().map(|r| json!({
            "day":r.get::<_,String>(0),"model":r.get::<_,String>(1),"purpose":r.get::<_,String>(2),"requests":r.get::<_,i64>(3),
            "unsettled":r.get::<_,i64>(4),"usage_unknown":r.get::<_,i64>(5),"input_tokens":r.get::<_,Option<i64>>(6),
            "output_tokens":r.get::<_,Option<i64>>(7),"cache_read_tokens":r.get::<_,Option<i64>>(8),"cache_write_tokens":r.get::<_,Option<i64>>(9),
            "known_cost_micros":r.get::<_,Option<i64>>(10),"cost_unknown":r.get::<_,i64>(11),
            "failed":r.get::<_,i64>(12),"usage_unknown_failed":r.get::<_,i64>(13),"unpriced_measured":r.get::<_,i64>(14)
        })).collect();
        let rows = tx.query(&format!("SELECT id, thread_id, model, purpose, outcome, input_tokens, output_tokens, cache_read_tokens, cache_write_tokens,
            CASE WHEN {known_cost} THEN cost_micros END,
            extract(epoch FROM started_at)::bigint,
            CASE WHEN outcome='cancelled' THEN 'cancelled'
                 WHEN outcome='error' AND error LIKE '%Subscription Sharing usage limit%' THEN 'plan_limit'
                 WHEN outcome='error' AND error LIKE 'provider accepted the request but the response was unreadable:%' THEN 'invalid_response'
                 WHEN outcome='error' AND error LIKE 'provider accepted the request but the response stream was invalid:%' THEN 'invalid_stream'
                 WHEN outcome='error' THEN 'provider_error' END
            {filter} AND ($6::bigint IS NULL OR id < $6) ORDER BY id DESC LIMIT 51"),
            &[&since_micros, &snapshot_micros, &team, &team_scope, &user, &before]).await?;
        let next_before = if rows.len() > 50 {
            Some(rows[49].get::<_, i64>(0))
        } else {
            None
        };
        let calls: Vec<Value> = rows.iter().take(50).map(|r| json!({"id":r.get::<_,i64>(0),"thread":r.get::<_,Uuid>(1),
            "model":r.get::<_,String>(2),"purpose":r.get::<_,String>(3),"outcome":r.get::<_,Option<String>>(4),
            "input_tokens":r.get::<_,Option<i64>>(5),"output_tokens":r.get::<_,Option<i64>>(6),"cache_read_tokens":r.get::<_,Option<i64>>(7),
            "cache_write_tokens":r.get::<_,Option<i64>>(8),"cost_micros":r.get::<_,Option<i64>>(9),"started_at_unix":r.get::<_,i64>(10),"failure_reason":r.get::<_,Option<String>>(11)})).collect();
        let budgets = tx.query("SELECT id, title, token_budget, tokens_used FROM threads WHERE token_budget IS NOT NULL AND ($1::uuid IS NULL OR team_id = $1) AND ($2::boolean OR started_by = $3) ORDER BY updated_at DESC, id LIMIT 101", &[&team, &team_scope, &user]).await?;
        let budgets_truncated = budgets.len() > 100;
        let budgets: Vec<Value> = budgets.iter().take(100).map(|r| json!({"thread":r.get::<_,Uuid>(0),"title":r.get::<_,String>(1),"limit":r.get::<_,i64>(2),"used":r.get::<_,i64>(3)})).collect();
        tx.commit().await?;
        Ok(
            json!({"scope":if team_scope {"team"} else {"me"},"team":team_slug,"since_unix":since,"as_of_unix":snapshot,
            "groups":groups,"calls":calls,"next_before":next_before,"budgets":budgets,"budgets_truncated":budgets_truncated,
            "quota":null,"team_budget":null,"cost_basis":"Configured ledger pricing; unpriced or historical zero-cost rows are unknown, not free. Not a provider invoice."}),
        )
    }

    // ---- internals -------------------------------------------------------

    async fn subject(
        &self,
        client: &impl GenericClient,
        who: &Principal,
        target: Target,
    ) -> Result<(Subject, bool)> {
        let mut subject = Subject::default();
        let mut quarantined = false;
        match who {
            Principal::LocalAdmin => subject.local_admin = true,
            // No roles at all: authorize() denies System everything.
            Principal::System => {}
            Principal::User {
                id, instance_admin, ..
            } => {
                subject.instance_admin = *instance_admin;
                if let Some(team) = target.team {
                    subject.team_role = registry::team_role(client, team, *id).await?;
                }
            }
        }
        if let Some(machine) = target.machine {
            let row = client.query_one(
                "SELECT (SELECT role FROM machine_grants WHERE machine_id=$1 AND user_id=$2),
                        EXISTS (SELECT 1 FROM machine_accounts WHERE machine_id=$1 AND reprovision_required)",
                &[&machine, &who.user_id()],
            ).await?;
            subject.machine_role = row
                .get::<_, Option<String>>(0)
                .as_deref()
                .map(registry::parse_machine_role);
            quarantined = row.get(1);
        }
        Ok((subject, quarantined))
    }

    /// Authorize, and audit a denial. Nothing past this point runs when it
    /// returns `Err`.
    /// Whether `who` may do `action`, without auditing a denial: for reads
    /// that fall back to a narrower right.
    async fn require_quietly(
        &self,
        who: &Principal,
        action: Action,
        target: Target,
    ) -> Result<bool> {
        let client = self.pool.get().await?;
        let (subject, _) = self.subject(&*client, who, target).await?;
        Ok(authorize(&subject, action) == Decision::Allow)
    }

    async fn require(&self, who: &Principal, action: Action, target: Target) -> Result<()> {
        let client = self.pool.get().await?;
        let (subject, quarantined) = self.subject(&*client, who, target).await?;
        drop(client);
        self.decide(who, action, target, &subject, quarantined)
            .await
    }

    /// [`Self::require`] for a subject already known.
    async fn decide(
        &self,
        who: &Principal,
        action: Action,
        target: Target,
        subject: &Subject,
        quarantined: bool,
    ) -> Result<()> {
        match authorize(subject, action) {
            Decision::Allow => {
                if target.machine.is_some()
                    && !matches!(
                        action,
                        Action::ViewMachine
                            | Action::ViewThread
                            | Action::Stop
                            | Action::Delete
                            | Action::Resize
                            | Action::Share
                            | Action::Configure
                            | Action::CancelThread
                            | Action::DenyTool
                            | Action::RemoveRoutine
                            | Action::RemoveTeammate
                    )
                {
                    people::require_unprivileged(quarantined)?;
                }
                Ok(())
            }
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
        let team = registry::team_by_slug(&*client, slug).await?;
        match (who, team) {
            (Principal::LocalAdmin | Principal::System, Some(team)) => Ok(team),
            (Principal::LocalAdmin | Principal::System, None) => {
                Err(Error::NotFound(format!("no team {slug}")))
            }
            (Principal::User { id, .. }, Some(team)) => {
                if registry::team_role(&*client, team.id, *id).await?.is_some() {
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
            if registry::machine_by_id(&*client, machine).await?.is_none() {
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
        crate::papercuts::list(&*client, team.id, all).await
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
        let mut client = self.pool.get().await?;
        let tx = client.transaction().await?;
        crate::papercuts::resolve(&tx, team.id, id, user, note).await?;
        self.audit_in(
            &tx,
            who,
            Action::ResolvePapercut,
            Outcome::Ok,
            Target {
                team: Some(team.id),
                machine: None,
                host: None,
            },
            json!({"papercut": id}),
        )
        .await?;
        tx.commit().await?;
        Ok(())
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
        crate::tasks::list(&*client, scope, all).await
    }

    pub async fn task(&self, who: &Principal, team: &str, machine: &str, id: i64) -> Result<Value> {
        let scope = self
            .task_scope(who, team, machine, Action::ViewThread)
            .await?;
        let client = self.pool.get().await?;
        let mut task = crate::tasks::show(&*client, scope, id).await?;
        task["review_feedback"] =
            json!(crate::review::task_review_links(&*client, scope, id).await?);
        drop(client);
        task["evidence"] = json!(self.task_evidence(who, scope, id, team).await?);
        Ok(task)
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
        crate::tasks::release(&tx, scope, id, user).await?;
        self.audit_in(
            &tx,
            who,
            Action::ReleaseTask,
            Outcome::Ok,
            Target {
                team: Some(scope.team),
                machine: Some(scope.machine),
                host: None,
            },
            json!({"task": id}),
        )
        .await?;
        tx.commit().await?;
        Ok(())
    }

    /// A person adds a task to a machine's graph (docs/plans/tasks-surface.md
    /// TS-D1), with the checks the agent's `task_add` has.
    pub async fn add_task(
        &self,
        who: &Principal,
        team: &str,
        machine: &str,
        new: crate::tasks::NewTask<'_>,
    ) -> Result<Value> {
        let scope = self.task_scope(who, team, machine, Action::AddTask).await?;
        let user = who
            .user_id()
            .ok_or_else(|| Error::Denied("only people add tasks".into()))?;
        let mut client = self.pool.get().await?;
        let tx = client.transaction().await?;
        let id = crate::tasks::add(&tx, scope, crate::tasks::Actor::Person(user), new).await?;
        let task = crate::tasks::show(&tx, scope, id).await?;
        self.audit_in(
            &tx,
            who,
            Action::AddTask,
            Outcome::Ok,
            Target {
                team: Some(scope.team),
                machine: Some(scope.machine),
                host: None,
            },
            json!({"task": id}),
        )
        .await?;
        tx.commit().await?;
        Ok(task)
    }

    /// A person closes a task as done or dropped, with a note (TS-D1). A task
    /// a working thread holds is refused: release it or cancel the thread.
    pub async fn close_task(
        &self,
        who: &Principal,
        team: &str,
        machine: &str,
        id: i64,
        outcome: &str,
        note: &str,
    ) -> Result<()> {
        let scope = self
            .task_scope(who, team, machine, Action::CloseTask)
            .await?;
        let user = who
            .user_id()
            .ok_or_else(|| Error::Denied("only people close tasks".into()))?;
        let mut client = self.pool.get().await?;
        let tx = client.transaction().await?;
        crate::tasks::close(
            &tx,
            scope,
            crate::tasks::Actor::Person(user),
            id,
            outcome,
            note,
        )
        .await?;
        self.audit_in(
            &tx,
            who,
            Action::CloseTask,
            Outcome::Ok,
            Target {
                team: Some(scope.team),
                machine: Some(scope.machine),
                host: None,
            },
            json!({"task": id, "outcome": outcome}),
        )
        .await?;
        tx.commit().await?;
        Ok(())
    }

    /// Tasks across a team's machines (TS-D6): open ones and those closed in
    /// the last 7 days, optionally of one state or one machine, at most 500.
    pub async fn team_tasks(
        &self,
        who: &Principal,
        team: &str,
        state: Option<&str>,
        machine: Option<&str>,
    ) -> Result<Value> {
        let machines: Vec<Machine> = self
            .machines_with_work(who, team)
            .await?
            .into_iter()
            .filter(|m| machine.is_none_or(|name| m.name == name))
            .collect();
        let ids: Vec<Uuid> = machines.iter().map(|m| m.id).collect();
        let client = self.pool.get().await?;
        let (mut tasks, more) = crate::tasks::across(&*client, &ids, state, 500).await?;
        let names: HashMap<Uuid, &str> = machines.iter().map(|m| (m.id, m.name.as_str())).collect();
        for task in &mut tasks {
            let name = task["machine_id"]
                .as_str()
                .and_then(|id| id.parse::<Uuid>().ok())
                .and_then(|id| names.get(&id).copied());
            task["machine"] = json!(name);
        }
        Ok(json!({"tasks": tasks, "truncated": more}))
    }

    /// A team's machines whose threads and tasks the caller may see: those
    /// they hold a machine role on (explicit grants). A team admin with no
    /// role on a machine sees it in the fleet, but not the work on it.
    pub async fn machines_with_work(
        &self,
        who: &Principal,
        team_slug: &str,
    ) -> Result<Vec<Machine>> {
        let team = self.visible_team(who, team_slug).await?;
        let Some(user) = who.user_id() else {
            return Err(Error::Denied("only users list machines".into()));
        };
        let client = self.pool.get().await?;
        if registry::team_role(&*client, team.id, user)
            .await?
            .is_none()
        {
            return Err(denied_team(team_slug));
        }
        let rows = client
            .query(
                &format!(
                    "SELECT {} FROM machines m JOIN machine_grants g ON g.machine_id = m.id
                     WHERE m.team_id = $1 AND g.user_id = $2 ORDER BY m.name",
                    prefixed_columns("m")
                ),
                &[&team.id, &user],
            )
            .await?;
        Ok(rows.iter().map(Machine::from_row).collect())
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

    /// Resolve a machine and authorize `action` on it: the checks of
    /// [`Self::visible_team`] then [`Self::require`], from one lookup
    /// ([`registry::machine_lookup`]).
    pub(crate) async fn machine_for(
        &self,
        who: &Principal,
        team_slug: &str,
        name: &str,
        action: Action,
    ) -> Result<(Machine, Host, Target)> {
        let client = self.pool.get().await?;
        let found = registry::machine_lookup(&*client, team_slug, name, who.user_id()).await?;
        drop(client);
        // As visible_team: a user who is not a member gets the same denial
        // whether or not the team exists.
        let found = match (who, found) {
            (Principal::User { .. }, Some(found)) if found.team_role.is_some() => found,
            (Principal::User { .. }, _) => return Err(denied_team(team_slug)),
            (Principal::LocalAdmin | Principal::System, Some(found)) => found,
            (Principal::LocalAdmin | Principal::System, None) => {
                return Err(Error::NotFound(format!("no team {team_slug}")));
            }
        };
        let Some(machine) = found.machine else {
            // A member may learn a name is free; everyone else was stopped
            // above.
            return Err(Error::NotFound(format!("no machine {team_slug}/{name}")));
        };
        let target = Target {
            team: Some(found.team.id),
            machine: Some(machine.id),
            host: Some(machine.host_id),
        };
        // As subject(): only a user holds roles.
        let mut subject = Subject::default();
        match who {
            Principal::LocalAdmin => subject.local_admin = true,
            Principal::System => {}
            Principal::User { instance_admin, .. } => {
                subject.instance_admin = *instance_admin;
                subject.team_role = found.team_role;
                subject.machine_role = found.machine_role;
            }
        }
        self.decide(who, action, target, &subject, found.reprovision_required)
            .await?;
        let host = found
            .host
            .ok_or_else(|| Error::Internal(format!("machine {name} points at a missing host")))?;
        Ok((machine, host, target))
    }

    async fn finish(
        &self,
        who: &Principal,
        action: Action,
        target: Target,
        id: Uuid,
        view: &Value,
    ) -> Result<Machine> {
        let mut client = self.pool.get().await?;
        let tx = client.transaction().await?;
        let machine = self
            .finish_in(&tx, who, action, target, id, view, json!({}))
            .await?;
        tx.commit().await?;
        Ok(machine)
    }

    /// Commit a cached host observation with its audit in the caller's transaction.
    /// The RPC already happened: rollback cannot undo it and is no reason to replay it.
    #[allow(clippy::too_many_arguments)]
    pub(crate) async fn finish_in(
        &self,
        client: &deadpool_postgres::Transaction<'_>,
        who: &Principal,
        action: Action,
        target: Target,
        id: Uuid,
        view: &Value,
        mut detail: Value,
    ) -> Result<Machine> {
        let machine = self.write_back(client, id, view).await?;
        detail["state"] = json!(machine.state);
        self.audit_in(client, who, action, Outcome::Ok, target, detail)
            .await?;
        Ok(machine)
    }

    /// A failed RPC remains uncertain. Commit its observation and audit
    /// together, retaining report errors instead of silently discarding them.
    async fn record_uncertain_machine(
        &self,
        client: &mut deadpool_postgres::ClientWrapper,
        who: &Principal,
        action: Action,
        target: Target,
        report: Result<Value>,
        mut detail: Value,
    ) -> Result<()> {
        let id = target
            .machine
            .ok_or_else(|| Error::Internal("machine report has no target".into()))?;
        let tx = client.transaction().await?;
        detail["reconciliation_required"] = json!(true);
        match report {
            Ok(view) => {
                tx.batch_execute("SAVEPOINT machine_observation").await?;
                if let Err(error) = self.write_back(&tx, id, &view).await {
                    tx.batch_execute("ROLLBACK TO SAVEPOINT machine_observation")
                        .await?;
                    detail["observation_error"] = json!(error.message());
                }
            }
            Err(error) => detail["observation_error"] = json!(error.message()),
        }
        self.audit_in(&tx, who, action, Outcome::Failed, target, detail)
            .await?;
        tx.commit().await?;
        Ok(())
    }

    /// A dedicated session keeps the creation lock across the committed
    /// reservation and host RPC. Detaching it ensures cancellation closes the
    /// connection (and releases the session lock) instead of returning a
    /// locked session to the pool.
    async fn creation_client(&self, id: Uuid) -> Result<CreationClient> {
        let client = CreationClient(Some(self.pool.get().await?));
        client
            .execute("SELECT pg_advisory_lock($1)", &[&machine_lock_key(id)])
            .await?;
        Ok(client)
    }

    /// Choose the host (a clone's is its source's), check the team's quota
    /// and the host's capacity, and record the machine, all in one
    /// transaction under the team and host locks ([`placement`]).
    #[allow(clippy::too_many_arguments)]
    async fn place_and_reserve(
        &self,
        client: &mut deadpool_postgres::ClientWrapper,
        who: &Principal,
        id: Uuid,
        team: &Team,
        name: &str,
        host_name: &str,
        spec: &NewMachine,
        clone_of: Option<&Machine>,
        template: Option<&[TemplateHost]>,
        trial_call: Option<&str>,
    ) -> Result<Host> {
        let policy = &self.placement;
        let want = Amount::one(
            i64::from(spec.vcpus),
            i64::from(spec.mem_mib),
            i64::from(spec.disk_gib.unwrap_or(policy.assumed_disk_gib)),
        );
        let tx = client.transaction().await?;
        let (quota, used) = placement::lock_team(&tx, policy, team.id, None).await?;
        placement::check_quota(&team.slug, &quota, &used, &want)?;
        let region = spec.region.as_deref();
        // Host image lists hold only public images; a template is placed
        // only on the hosts where it is ready.
        let image = (clone_of.is_none() && template.is_none()).then_some(spec.image.as_str());
        let mut hosts = placement::lock_hosts(
            &tx,
            policy,
            clone_of.map(|m| m.host_id),
            region,
            image,
            None,
        )
        .await?;
        if let Some(ready) = template {
            hosts.retain(|h| ready.iter().any(|t| t.host_id == h.id));
        }
        let chosen = match clone_of {
            Some(_) => {
                let source = hosts
                    .first()
                    .ok_or_else(|| Error::Internal("the source machine's host vanished".into()))?;
                if !source.schedulable {
                    return Err(Error::Conflict(format!(
                        "host {} is cordoned, and a clone lands on its source's host",
                        source.name
                    )));
                }
                if !source.fits(policy, &want) {
                    return Err(Error::Conflict(placement::explain(policy, &hosts, &want)));
                }
                source
            }
            None => match (placement::choose(policy, &hosts, &want), region) {
                (Some(host), _) => host,
                (None, Some(region)) if hosts.is_empty() => {
                    return Err(Error::Conflict(format!(
                        "no host in region {region} has image {}",
                        spec.image
                    )));
                }
                (None, None) if hosts.is_empty() => {
                    return Err(Error::Conflict(format!("no host has image {}", spec.image)));
                }
                (None, _) => {
                    return Err(Error::Conflict(placement::explain(policy, &hosts, &want)));
                }
            },
        };
        let host = registry::host_by_id(&tx, chosen.id)
            .await?
            .ok_or_else(|| Error::Internal("the chosen host vanished".into()))?;
        self.reserve_machine(
            &tx,
            who,
            id,
            team,
            name,
            &host,
            host_name,
            spec,
            clone_of.map(|m| m.id),
        )
        .await?;
        if let Some(call) = trial_call {
            let source = clone_of.ok_or_else(|| {
                Error::Internal("a trial reservation requires its source machine".into())
            })?;
            // Recovery must be able to find every committed trial reservation,
            // even if the process stops immediately after this transaction.
            tx.execute(
                "UPDATE machines SET trial_of = $2, trial_call = $3 WHERE id = $1",
                &[&id, &source.id, &call],
            )
            .await?;
        }
        tx.commit().await?;
        Ok(host)
    }

    #[allow(clippy::too_many_arguments)]
    async fn reserve_machine(
        &self,
        client: &impl GenericClient,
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
        client: &deadpool_postgres::Transaction<'_>,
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
        let row = GenericClient::query_one(
                client,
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

    pub(crate) async fn audit(
        &self,
        who: &Principal,
        action: Action,
        outcome: Outcome,
        target: Target,
        detail: Value,
    ) -> Result<()> {
        let client = self.pool.get().await?;
        self.audit_in(&*client, who, action, outcome, target, detail)
            .await
    }

    /// [`Self::audit`] in the caller's transaction: a database-only change
    /// and its audit row commit together or not at all.
    pub(crate) async fn audit_in(
        &self,
        client: &impl GenericClient,
        who: &Principal,
        action: Action,
        outcome: Outcome,
        target: Target,
        detail: Value,
    ) -> Result<()> {
        audit::record(
            client,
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

/// What a stolen token can spend on machine starts (docs/decisions/decisions-need-a-browser.md).
const TOKEN_STARTS_PER_HOUR: i64 = 30;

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

fn validate_accounts_receipt(owners: &[(Uuid, String)], reply: &Value) -> Result<()> {
    let active = reply
        .pointer("/accounts/active")
        .and_then(Value::as_array)
        .ok_or_else(|| Error::Host("missing unprivileged account receipt".into()))?;
    if reply.pointer("/accounts/policy").and_then(Value::as_str) != Some("unprivileged-v1")
        || active.len() != owners.len()
        || active.iter().any(|name| name.as_str().is_none())
        || owners.iter().any(|(_, name)| {
            active
                .iter()
                .filter(|value| value.as_str() == Some(name.as_str()))
                .count()
                != 1
        })
    {
        return Err(Error::Host(
            "account receipt does not prove the exact unprivileged roster".into(),
        ));
    }
    Ok(())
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

/// Operations probes (C14): whether this control plane can serve, and a few
/// counts an operator alerts on. Neither names a person, team or machine.
impl<R: HostRpc> Control<R> {
    /// The database answers and its schema is the one this binary expects.
    pub async fn ready(&self) -> Result<()> {
        let client = self.pool.get().await?;
        crate::db::check_current(&client).await
    }

    /// Prometheus text exposition of the control plane's state.
    pub async fn metrics_text(&self) -> Result<String> {
        let client = self.pool.get().await?;
        let mut out = String::new();
        let mut gauge = |name: &str, help: &str, rows: Vec<(Option<String>, f64)>, label: &str| {
            out.push_str(&format!("# HELP {name} {help}\n# TYPE {name} gauge\n"));
            for (key, value) in rows {
                match key {
                    Some(key) => out.push_str(&format!("{name}{{{label}=\"{key}\"}} {value}\n")),
                    None => out.push_str(&format!("{name} {value}\n")),
                }
            }
        };
        let grouped = |rows: Vec<tokio_postgres::Row>| {
            rows.iter()
                .map(|r| (Some(r.get::<_, String>(0)), r.get::<_, i64>(1) as f64))
                .collect::<Vec<_>>()
        };
        gauge(
            "hearth_control_instances",
            "Control-plane instances that refreshed within the last minute.",
            vec![(None, crate::instances::live(&*client).await? as f64)],
            "",
        );
        gauge(
            "hearth_threads",
            "Threads by state.",
            grouped(
                client
                    .query(
                        "SELECT state, count(*) FROM threads GROUP BY state ORDER BY state",
                        &[],
                    )
                    .await?,
            ),
            "state",
        );
        gauge(
            "hearth_machines",
            "Machines by state.",
            grouped(
                client
                    .query(
                        "SELECT state, count(*) FROM machines GROUP BY state ORDER BY state",
                        &[],
                    )
                    .await?,
            ),
            "state",
        );
        let row = client
            .query_one(
                "SELECT
                   (SELECT count(*) FROM threads
                     WHERE state = 'running' AND lease_expires_at < clock_timestamp()),
                   (SELECT count(*) FROM thread_tool_calls WHERE state = 'pending_approval'),
                   (SELECT coalesce(extract(epoch FROM clock_timestamp() - min(created_at)), 0)::float8
                      FROM thread_tool_calls WHERE state = 'pending_approval'),
                   (SELECT count(*) FROM model_calls WHERE finished_at IS NULL),
                   (SELECT coalesce(max(version), 0)::bigint FROM schema_migrations)",
                &[],
            )
            .await?;
        gauge(
            "hearth_thread_leases_expired",
            "Running threads whose lease expired: recovery has not picked them up yet.",
            vec![(None, row.get::<_, i64>(0) as f64)],
            "",
        );
        gauge(
            "hearth_tool_calls_waiting_approval",
            "Tool calls waiting for a person's decision.",
            vec![(None, row.get::<_, i64>(1) as f64)],
            "",
        );
        gauge(
            "hearth_oldest_waiting_approval_seconds",
            "Age of the oldest tool call waiting for a decision.",
            vec![(None, row.get::<_, f64>(2))],
            "",
        );
        gauge(
            "hearth_model_calls_open",
            "Model calls started and not finished.",
            vec![(None, row.get::<_, i64>(3) as f64)],
            "",
        );
        gauge(
            "hearth_schema_version",
            "Applied database schema version.",
            vec![(None, row.get::<_, i64>(4) as f64)],
            "",
        );
        gauge(
            "hearth_model_calls",
            "Model calls by outcome since the database was created.",
            grouped(
                client
                    .query(
                        "SELECT coalesce(outcome, 'open'), count(*) FROM model_calls GROUP BY 1 ORDER BY 1",
                        &[],
                    )
                    .await?,
            ),
            "outcome",
        );
        gauge(
            "hearth_redaction_runs",
            "Historical redaction runs by state.",
            grouped(
                client
                    .query(
                        "SELECT state, count(*) FROM redaction_runs GROUP BY state ORDER BY state",
                        &[],
                    )
                    .await?,
            ),
            "state",
        );
        let waiting: i64 = client
            .query_one(
                "SELECT count(*) FROM redaction_deferred WHERE swept_at IS NULL",
                &[],
            )
            .await?
            .get(0);
        gauge(
            "hearth_redaction_threads_waiting",
            "Threads a redaction run left for later, not yet swept.",
            vec![(None, waiting as f64)],
            "",
        );
        Ok(out)
    }
}
