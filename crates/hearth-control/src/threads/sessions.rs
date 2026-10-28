//! Hearth-owned external session epochs and normalized durable observations.
//! This store records lifecycle and human native permission authority; it never executes ACP effects.
//! The Threads factory publishes committed events; the standalone component
//! constructor deliberately provides persistence only.
use super::*;
mod checkpoints;
mod lifecycle;
mod permissions;
pub(in crate::threads) use checkpoints::CheckpointFailure;
pub(in crate::threads) use checkpoints::HostRestored;
pub use checkpoints::{
    CheckpointConsistency, CheckpointTurn, HostCheckpoint, Pruned, PublishedCheckpoint,
};
use hearth_provider_registry::{
    Architecture, Capability, Deployment, OperatingSystem, ProviderBinding, ProviderId,
    ProviderRegistry,
};
pub use lifecycle::{FencedSession, RecordedNativeLaunch, SessionReconciliation};
pub(in crate::threads) use lifecycle::{HostStop, fence_machine};
pub use permissions::{NativePermissionOption, NativePermissionReply, NativePermissionRequest};

#[derive(Clone, Debug, Serialize, PartialEq, Eq)]
pub struct SessionScope {
    pub thread: Uuid,
    pub team: Uuid,
    pub machine: Uuid,
    pub person: Uuid,
    pub login: String,
    pub uid: i32,
    pub workspace: String,
    pub provider: String,
    pub model_route: String,
    pub binding_digest: String,
    pub session: Uuid,
    pub run: Uuid,
    pub run_seq: i64,
    pub epoch: i64,
}

#[derive(Clone, Debug)]
pub struct SessionLease {
    scope: SessionScope,
    owner: String,
}
impl SessionLease {
    pub fn scope(&self) -> &SessionScope {
        &self.scope
    }
    pub(crate) fn owner(&self) -> &str {
        &self.owner
    }
}

#[derive(Clone, Debug, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ProviderObservation {
    AssistantMessage {
        text: String,
    },
    ToolUpdate {
        call_id: String,
        title: String,
        status: String,
    },
    AttemptEnded {
        reason: String,
    },
}

#[derive(Clone)]
pub struct ProviderSessions {
    pool: deadpool_postgres::Pool,
    owner: String,
    registry: ProviderRegistry,
    lease: Duration,
    // A weak service reference avoids an ownership cycle; operations hold an
    // upgraded service until commit and publication finish.
    publisher: Option<Weak<Inner>>,
}

struct Derived {
    team: Uuid,
    machine: Uuid,
    person: Uuid,
    login: String,
    uid: i32,
    workspace: String,
    provider: String,
    model_route: String,
    binding: Value,
    binding_digest: String,
    run_seq: i64,
}

impl Threads {
    /// A service-owned store that publishes committed journal changes.
    pub fn provider_sessions(&self) -> Result<ProviderSessions> {
        let mut store = ProviderSessions::new(
            self.inner.pool.clone(),
            &self.run_owner(),
            self.inner.providers.clone(),
            self.inner.lease,
        )?;
        store.publisher = Some(Arc::downgrade(&self.inner));
        Ok(store)
    }
}

impl ProviderSessions {
    /// A persistence-only component store. Use `Threads::provider_sessions`
    /// when committed events must also wake live thread subscribers.
    pub fn new(
        pool: deadpool_postgres::Pool,
        owner: &str,
        registry: ProviderRegistry,
        lease: Duration,
    ) -> Result<Self> {
        if !printable(owner, 128)
            || lease < Duration::from_millis(1)
            || lease > Duration::from_secs(300)
        {
            return Err(Error::Invalid(
                "invalid provider session owner or lease".into(),
            ));
        }
        Ok(Self {
            pool,
            owner: owner.into(),
            registry,
            lease,
            publisher: None,
        })
    }

    /// Mint a scope from locked Hearth records. A successor needs verified cleanup
    /// and a newer explicit human message followed by a fresh started turn.
    pub async fn begin(&self, thread: Uuid) -> Result<SessionLease> {
        let publisher = self.live_publisher()?;
        let mut client = self.pool.get().await?;
        let tx = client.transaction().await?;
        let derived = self.derive(&tx, thread).await?;
        let previous = tx.query_opt(
            "SELECT state,epoch,run_seq FROM provider_runtime_sessions WHERE thread_id=$1 ORDER BY epoch DESC LIMIT 1 FOR UPDATE",
            &[&thread],
        ).await?;
        let epoch = if let Some(previous) = previous {
            if previous.get::<_, String>("state") != "stopped" {
                return Err(Error::Conflict("the existing provider session has no proven cleanup; replacement is unavailable".into()));
            }
            let previous_run: i64 = previous.get("run_seq");
            let fresh_human: bool = tx.query_one(
                "SELECT EXISTS(SELECT 1 FROM thread_events WHERE thread_id=$1 AND kind='user.message' AND actor_kind='user' AND actor_user=$2 AND seq>$3 AND seq<$4)",
                &[&thread, &derived.person, &previous_run, &derived.run_seq],
            ).await?.get(0);
            if derived.run_seq <= previous_run || !fresh_human {
                return Err(Error::Conflict("verified cleanup requires a fresh explicit human turn before a new provider epoch".into()));
            }
            previous
                .get::<_, i64>("epoch")
                .checked_add(1)
                .ok_or_else(|| Error::Conflict("provider epoch limit reached".into()))?
        } else {
            1
        };
        let scope = SessionScope {
            thread,
            team: derived.team,
            machine: derived.machine,
            person: derived.person,
            login: derived.login,
            uid: derived.uid,
            workspace: derived.workspace,
            provider: derived.provider,
            model_route: derived.model_route,
            binding_digest: derived.binding_digest,
            session: Uuid::new_v4(),
            run: Uuid::new_v4(),
            run_seq: derived.run_seq,
            epoch,
        };
        tx.execute(
            "INSERT INTO provider_runtime_sessions
                (id, thread_id, team_id, machine_id, person_id, login, uid, workspace,
                 provider, model_route, binding_digest, binding_snapshot, run_id, run_seq,
                 epoch, owner, expires_at)
             VALUES ($1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11,$12,$13,$14,$15,$16,
                     LEAST((SELECT lease_expires_at FROM threads WHERE id=$2),
                           clock_timestamp()+make_interval(secs=>$17)))",
            &[
                &scope.session,
                &thread,
                &scope.team,
                &scope.machine,
                &scope.person,
                &scope.login,
                &scope.uid,
                &scope.workspace,
                &scope.provider,
                &scope.model_route,
                &scope.binding_digest,
                &derived.binding,
                &scope.run,
                &scope.run_seq,
                &scope.epoch,
                &self.owner,
                &self.lease.as_secs_f64(),
            ],
        )
        .await?;
        let event = insert_event(
            &tx,
            thread,
            &Principal::System,
            "provider.session.started",
            json!({"scope": scope}),
        )
        .await?;
        tx.commit().await?;
        if let Some(publisher) = publisher {
            publisher.publish(thread, Live::Event(event));
        }
        Ok(SessionLease {
            scope,
            owner: self.owner.clone(),
        })
    }

    /// Renewal never revives an expired process grant or a superseded parent.
    pub async fn renew(&self, lease: &SessionLease) -> Result<()> {
        let _publisher = self.live_publisher()?;
        let mut client = self.pool.get().await?;
        let tx = client.transaction().await?;
        self.recheck(&tx, lease).await?;
        tx.execute(
            "UPDATE provider_runtime_sessions SET
                 expires_at=LEAST((SELECT lease_expires_at FROM threads WHERE id=$2),
                                  clock_timestamp()+make_interval(secs=>$3)),
                 updated_at=clock_timestamp() WHERE id=$1",
            &[
                &lease.scope.session,
                &lease.scope.thread,
                &self.lease.as_secs_f64(),
            ],
        )
        .await?;
        tx.commit().await?;
        Ok(())
    }

    /// Idempotency identifies an observation, never permission to execute it.
    /// A replay after expiry/revocation is rejected even if its ID was known.
    pub async fn observe(
        &self,
        lease: &SessionLease,
        id: &str,
        event: ProviderObservation,
    ) -> Result<i64> {
        let publisher = self.live_publisher()?;
        if !printable(id, 200) {
            return Err(Error::Invalid(
                "provider event ID requires 1..200 printable bytes".into(),
            ));
        }
        event.validate()?;
        let payload = serde_json::to_value(&event)?;
        let bytes = serde_json::to_vec(&payload)?;
        if bytes.len() > 65_536 {
            return Err(Error::Invalid(
                "provider observation exceeds 65536 bytes".into(),
            ));
        }
        let digest = format!("sha256:{}", hex(&Sha256::digest(&bytes)));
        let mut client = self.pool.get().await?;
        let tx = client.transaction().await?;
        self.recheck(&tx, lease).await?;
        if let Some(row) = tx
            .query_opt(
                "SELECT payload_digest, payload, journal_seq FROM provider_runtime_observations
              WHERE session_id=$1 AND event_id=$2",
                &[&lease.scope.session, &id],
            )
            .await?
        {
            if row.get::<_, String>(0) != digest || row.get::<_, Value>(1) != payload {
                return Err(Error::Conflict(
                    "provider event ID was reused with different content".into(),
                ));
            }
            return Ok(row.get(2));
        }
        let (kind, mut normalized) = event.normalized();
        normalized
            .as_object_mut()
            .expect("normalized provider observation is an object")
            .insert(
                "provider_event".into(),
                json!({
                    "id": id, "session": lease.scope.session, "run": lease.scope.run,
                    "epoch": lease.scope.epoch, "provider": lease.scope.provider,
                    "binding_digest": lease.scope.binding_digest,
                }),
            );
        let stored = insert_event(
            &tx,
            lease.scope.thread,
            &Principal::System,
            kind,
            normalized,
        )
        .await?;
        tx.execute(
            "INSERT INTO provider_runtime_observations
                 (session_id, thread_id, epoch, event_id, payload_digest, payload, journal_seq)
             VALUES ($1,$2,$3,$4,$5,$6,$7)",
            &[
                &lease.scope.session,
                &lease.scope.thread,
                &lease.scope.epoch,
                &id,
                &digest,
                &payload,
                &stored.seq,
            ],
        )
        .await?;
        tx.commit().await?;
        if let Some(publisher) = publisher {
            publisher.publish(lease.scope.thread, Live::Event(stored.clone()));
        }
        Ok(stored.seq)
    }

    /// Loss of transport/authority can always reduce a matching session to
    /// cleanup_uncertain. This does not attest that a process stopped.
    pub async fn interrupt(&self, lease: &SessionLease, reason: &str) -> Result<()> {
        let publisher = self.live_publisher()?;
        if self.owner != lease.owner || !printable(reason, 2000) {
            return Err(Error::Invalid(
                "invalid provider interruption owner or reason".into(),
            ));
        }
        let mut client = self.pool.get().await?;
        let tx = client.transaction().await?;
        lock(&tx, lease.scope.thread).await?;
        let row = self.session_row(&tx, lease).await?;
        if row.get::<_, String>("state") == "cleanup_uncertain" {
            return Ok(());
        }
        tx.execute(
            "UPDATE provider_runtime_sessions SET state='cleanup_uncertain',
                    interrupted_reason=$2, updated_at=clock_timestamp() WHERE id=$1",
            &[&lease.scope.session, &reason],
        )
        .await?;
        let invalidated = permissions::invalidate_permissions(&tx, &lease.scope, reason).await?;
        let event = insert_event(
            &tx,
            lease.scope.thread,
            &Principal::System,
            "provider.session.interrupted",
            json!({
                "session": lease.scope.session, "run": lease.scope.run, "epoch": lease.scope.epoch,
                "reason": reason, "cleanup": "uncertain",
            }),
        )
        .await?;
        tx.commit().await?;
        if let Some(publisher) = publisher {
            for invalidated in invalidated {
                publisher.publish(lease.scope.thread, Live::Event(invalidated));
            }
            publisher.publish(lease.scope.thread, Live::Event(event));
        }
        Ok(())
    }

    fn live_publisher(&self) -> Result<Option<Threads>> {
        self.publisher
            .as_ref()
            .map(|publisher| {
                publisher
                    .upgrade()
                    .map(|inner| Threads { inner })
                    .ok_or_else(|| {
                        Error::Conflict(
                            "the provider session's thread service is no longer available".into(),
                        )
                    })
            })
            .transpose()
    }

    async fn recheck(&self, client: &impl GenericClient, lease: &SessionLease) -> Result<()> {
        if self.owner != lease.owner {
            return Err(Error::Conflict(
                "provider lease belongs to a different control process".into(),
            ));
        }
        let derived = self.derive(client, lease.scope.thread).await?;
        let row = self.session_row(client, lease).await?;
        if row.get::<_, String>("state") != "active" || !row.get::<_, bool>("live") {
            return Err(Error::Conflict(
                "provider session is interrupted or expired".into(),
            ));
        }
        let scope = &lease.scope;
        if (
            scope.team,
            scope.machine,
            scope.person,
            scope.uid,
            scope.run_seq,
        ) != (
            derived.team,
            derived.machine,
            derived.person,
            derived.uid,
            derived.run_seq,
        ) || scope.login != derived.login
            || scope.workspace != derived.workspace
            || scope.provider != derived.provider
            || scope.model_route != derived.model_route
            || scope.binding_digest != derived.binding_digest
            || row.get::<_, Value>("binding_snapshot") != derived.binding
        {
            return Err(Error::Conflict(
                "provider session scope no longer matches Hearth records".into(),
            ));
        }
        Ok(())
    }

    async fn session_row(
        &self,
        client: &impl GenericClient,
        lease: &SessionLease,
    ) -> Result<tokio_postgres::Row> {
        let row = client
            .query_opt(
                "SELECT *, expires_at>clock_timestamp() AS live FROM provider_runtime_sessions
              WHERE id=$1 AND thread_id=$2 FOR UPDATE",
                &[&lease.scope.session, &lease.scope.thread],
            )
            .await?
            .ok_or_else(|| Error::Conflict("provider session is not recorded".into()))?;
        if row.get::<_, String>("owner") != self.owner || scope_from_row(&row) != lease.scope {
            return Err(Error::Conflict(
                "provider lease scope or owner does not match".into(),
            ));
        }
        Ok(row)
    }

    async fn derive(&self, client: &impl GenericClient, thread: Uuid) -> Result<Derived> {
        lock(client, thread).await?;
        let row = client
            .query_one(
                "SELECT t.team_id, t.machine_id, t.started_by, t.workdir, t.provider, t.model,
                    t.provider_binding, u.unix_name, u.unix_uid,
                    coalesce(t.state='running' AND t.lease_owner=$2
                             AND t.lease_expires_at>clock_timestamp(),false) AS parent_live,
                    t.requires_workspace_migration OR t.requires_verify_review AS blocked,
                    m.team_id=t.team_id AS same_team, h.arch AS host_arch
               FROM threads t JOIN users u ON u.id=t.started_by
               JOIN machines m ON m.id=t.machine_id
               JOIN hosts h ON h.id=m.host_id WHERE t.id=$1",
                &[&thread, &self.owner],
            )
            .await?;
        if !row.get::<_, bool>("parent_live")
            || row.get::<_, bool>("blocked")
            || !row.get::<_, bool>("same_team")
        {
            return Err(Error::Conflict(
                "the parent thread has no eligible live lease owned by this process".into(),
            ));
        }
        let team: Uuid = row.get("team_id");
        let machine: Uuid = row.get("machine_id");
        let person: Uuid = row.get("started_by");
        // Share-lock the authority rows, then evaluate the established SQL.
        // Revocation commits before this check or waits until this append ends.
        client
            .query_opt(
                "SELECT role FROM team_members WHERE team_id=$1 AND user_id=$2 FOR SHARE",
                &[&team, &person],
            )
            .await?
            .ok_or_else(|| Error::Denied("provider starter is no longer a team member".into()))?;
        client
            .query_opt(
                "SELECT role FROM machine_grants WHERE machine_id=$1 AND user_id=$2 FOR SHARE",
                &[&machine, &person],
            )
            .await?
            .ok_or_else(|| Error::Denied("provider starter has no machine grant".into()))?;
        let allowed = client
            .query_opt(
                &format!(
                    "SELECT 1 FROM ({}) allowed WHERE user_id=$3",
                    crate::people::ALLOWED_SQL
                ),
                &[&team, &machine, &person],
            )
            .await?;
        if allowed.is_none() {
            return Err(Error::Denied(
                "provider starter may no longer execute on this machine".into(),
            ));
        }
        if let Some(account) = client.query_opt(
            "SELECT locked_at IS NOT NULL FROM machine_accounts WHERE machine_id=$1 AND user_id=$2 FOR SHARE",
            &[&machine, &person],
        ).await? && account.get::<_, bool>(0) {
            return Err(Error::Denied("provider guest account is locked".into()));
        }
        let login: String = row.get::<_, Option<String>>("unix_name").ok_or_else(|| {
            Error::Conflict("provider starter has no assigned guest login".into())
        })?;
        let uid: i32 = row
            .get::<_, Option<i32>>("unix_uid")
            .ok_or_else(|| Error::Conflict("provider starter has no assigned guest uid".into()))?;
        let workspace: String = row.get("workdir");
        if !workspace.starts_with('/') || workspace.len() > 1024 || workspace.contains('\0') {
            return Err(Error::Conflict(
                "provider workspace must be an already resolved guest path".into(),
            ));
        }
        let provider: String = row.get("provider");
        let model_route: String = row.get("model");
        let binding: Value = row.get("provider_binding");
        let snapshot = ProviderBinding::decode(&binding.to_string())
            .map_err(|e| Error::Conflict(format!("invalid provider binding: {e}")))?;
        if snapshot.provider() == ProviderId::Builtin
            || snapshot.provider().as_str() != provider
            || snapshot.model_route() != model_route
        {
            return Err(Error::Conflict(
                "external provider binding does not match this thread".into(),
            ));
        }
        let descriptor = self
            .registry
            .descriptor(snapshot.provider())
            .ok_or_else(|| Error::Conflict("provider is no longer registered".into()))?;
        if descriptor.deployment() != &Deployment::Available
            || snapshot.platform().os != OperatingSystem::Linux
            || !snapshot.capabilities().contains(Capability::TextPrompt)
        {
            return Err(Error::Conflict(
                "provider deployment or required prompt capability is unavailable".into(),
            ));
        }
        if descriptor.digest() != snapshot.descriptor().digest() {
            return Err(Error::Conflict(
                "provider descriptor changed; the existing session cannot resume".into(),
            ));
        }
        let architecture = match row.get::<_, String>("host_arch").as_str() {
            "aarch64" | "arm64" => Architecture::Aarch64,
            "x86_64" | "amd64" => Architecture::X86_64,
            _ => {
                return Err(Error::Conflict(
                    "provider host architecture is unqualified".into(),
                ));
            }
        };
        if snapshot.platform().architecture != architecture {
            return Err(Error::Conflict(
                "provider binding no longer matches the machine architecture".into(),
            ));
        }
        let run_seq: Option<i64> = client.query_one(
            "SELECT max(seq) FROM thread_events WHERE thread_id=$1 AND kind='turn.started'
                AND seq>(SELECT max(seq) FROM thread_events WHERE thread_id=$1
                           AND kind='user.message' AND seq>coalesce((SELECT max(seq) FROM thread_events
                              WHERE thread_id=$1 AND kind=ANY($2)),0))",
            &[&thread, &TERMINAL.as_slice()],
        ).await?.get(0);
        let run_seq =
            run_seq.ok_or_else(|| Error::Conflict("the thread has no started open turn".into()))?;
        Ok(Derived {
            team,
            machine,
            person,
            login,
            uid,
            workspace,
            provider,
            model_route,
            binding,
            binding_digest: snapshot.digest().into(),
            run_seq,
        })
    }
}

impl ProviderObservation {
    fn validate(&self) -> Result<()> {
        let valid = match self {
            Self::AssistantMessage { text } => !text.is_empty() && text.len() <= 65_536,
            Self::ToolUpdate {
                call_id,
                title,
                status,
            } => {
                printable(call_id, 200)
                    && printable(title, 512)
                    && matches!(
                        status.as_str(),
                        "pending" | "running" | "completed" | "failed" | "cancelled"
                    )
            }
            Self::AttemptEnded { reason } => matches!(
                reason.as_str(),
                "end_turn" | "cancelled" | "failed" | "interrupted" | "budget_exhausted"
            ),
        };
        if !valid {
            return Err(Error::Invalid(
                "malformed or unsupported provider observation".into(),
            ));
        }
        Ok(())
    }
    fn normalized(self) -> (&'static str, Value) {
        match self {
            Self::AssistantMessage { text } => (
                "assistant.message",
                json!({"text":text,"truncated":false,"tool_calls":[]}),
            ),
            Self::ToolUpdate {
                call_id,
                title,
                status,
            } => (
                "provider.tool.update",
                json!({"call_id":call_id,"title":title,"reported_status":status,"verification":"not_verified"}),
            ),
            Self::AttemptEnded { reason } => (
                "provider.attempt.ended",
                json!({"reason":reason,"reported":true}),
            ),
        }
    }
}

fn printable(value: &str, limit: usize) -> bool {
    !value.is_empty() && value.len() <= limit && !value.chars().any(char::is_control)
}
fn scope_from_row(row: &tokio_postgres::Row) -> SessionScope {
    SessionScope {
        thread: row.get("thread_id"),
        team: row.get("team_id"),
        machine: row.get("machine_id"),
        person: row.get("person_id"),
        login: row.get("login"),
        uid: row.get("uid"),
        workspace: row.get("workspace"),
        provider: row.get("provider"),
        model_route: row.get("model_route"),
        binding_digest: row.get("binding_digest"),
        session: row.get("id"),
        run: row.get("run_id"),
        run_seq: row.get("run_seq"),
        epoch: row.get("epoch"),
    }
}
