//! Proven cleanup retires an epoch; reconciliation never resumes a native effect.
use super::*;
use crate::native_transport::VerifiedCleanup;
use hearth_guest_session::LaunchBinding;
use hearth_provider_registry::ArtifactReference;

#[derive(Clone, Debug, Serialize)]
pub struct RecordedNativeLaunch {
    pub binding: LaunchBinding,
    pub machine_boot_id: Uuid,
    pub root_key_sha256: String,
}
#[derive(Clone, Debug, Serialize)]
pub struct SessionReconciliation {
    pub scope: SessionScope,
    pub state: String,
    pub launch: Option<RecordedNativeLaunch>,
}
impl ProviderSessions {
    /// The composition root supplies enrolled boot/key identity, never a guest reply.
    pub async fn record_launch(
        &self,
        lease: &SessionLease,
        binding: &LaunchBinding,
        boot: Uuid,
        key_sha256: &str,
    ) -> Result<()> {
        let publisher = self.live_publisher()?;
        if boot.is_nil() || !hex_digest(key_sha256) {
            return Err(Error::Invalid(
                "native launch requires enrolled boot and root key identity".into(),
            ));
        }
        let mut c = self.pool.get().await?;
        let tx = c.transaction().await?;
        self.recheck(&tx, lease).await?;
        let row = self.session_row(&tx, lease).await?;
        let snapshot =
            ProviderBinding::decode(&row.get::<_, Value>("binding_snapshot").to_string())
                .map_err(|_| Error::Conflict("native binding snapshot is invalid".into()))?;
        let artifact_matches = match snapshot.descriptor().artifact() {
            ArtifactReference::NativeBundle {
                name,
                manifest_sha256,
            } => binding.artifact.name == *name && binding.artifact.sha256 == *manifest_sha256,
            _ => false,
        };
        let s = &lease.scope;
        if !artifact_matches
            || binding.team != s.team
            || binding.machine != s.machine
            || binding.person != s.person
            || binding.thread != s.thread
            || binding.run != s.run
            || binding.epoch != s.epoch as u64
            || binding.uid.get() as i32 != s.uid
            || binding.login != s.login
            || binding.workspace != s.workspace
            || binding.model_route != s.model_route
            || binding.state_directory != format!("/home/{}/.local/state/hearth/{}", s.login, s.run)
            || format!("sha256:{}", binding.policy_sha256) != snapshot.policy().digest()
        {
            return Err(Error::Conflict("native launch does not exactly match Hearth's immutable scope, artifact and policy".into()));
        }
        let value = serde_json::to_value(binding)?;
        if let Some(previous)=tx.query_opt("SELECT guest_binding,machine_boot_id,root_key_sha256,binding_digest FROM provider_runtime_launches WHERE session_id=$1",&[&s.session]).await? {
            if previous.get::<_,Value>(0)!=value || previous.get::<_,Uuid>(1)!=boot || previous.get::<_,String>(2)!=key_sha256 || previous.get::<_,String>(3)!=s.binding_digest {return Err(Error::Conflict("the native launch identity is already pinned".into()));}
            return Ok(());
        }
        tx.execute("INSERT INTO provider_runtime_launches(session_id,machine_boot_id,root_key_sha256,binding_digest,guest_binding) VALUES($1,$2,$3,$4,$5)",&[&s.session,&boot,&key_sha256,&s.binding_digest,&value]).await?;
        let event=insert_event(&tx,s.thread,&Principal::System,"provider.session.launch_recorded",json!({"session":s.session,"run":s.run,"epoch":s.epoch,"boot_id":boot,"binding_digest":s.binding_digest,"artifact":binding.artifact})).await?;
        tx.commit().await?;
        if let Some(p) = publisher {
            p.publish(s.thread, Live::Event(event));
        }
        Ok(())
    }

    /// Current parent ownership authorizes only reducing the old session's authority.
    /// Access revocation cannot prevent a trusted controller from cleaning old processes.
    pub async fn reconcile(&self, thread: Uuid, reason: &str) -> Result<SessionReconciliation> {
        let publisher = self.live_publisher()?;
        if !printable(reason, 2000) {
            return Err(Error::Invalid(
                "reconciliation requires a bounded reason".into(),
            ));
        }
        let mut c = self.pool.get().await?;
        let tx = c.transaction().await?;
        lock(&tx, thread).await?;
        let row=tx.query_opt("SELECT * FROM provider_runtime_sessions WHERE thread_id=$1 ORDER BY epoch DESC LIMIT 1 FOR UPDATE",&[&thread]).await?.ok_or_else(||Error::NotFound("provider session is not recorded".into()))?;
        let scope = scope_from_row(&row);
        self.require_reconciliation_owner(&tx, &scope).await?;
        let mut state: String = row.get("state");
        let launch = recorded_launch(&tx, scope.session).await?;
        let mut events = Vec::new();
        if state == "active" {
            tx.execute("UPDATE provider_runtime_sessions SET state='cleanup_uncertain',interrupted_reason=$2,updated_at=clock_timestamp() WHERE id=$1",&[&scope.session,&reason]).await?;
            state = "cleanup_uncertain".into();
            events.push(insert_event(&tx,thread,&Principal::System,"provider.session.recovery_requested",json!({"session":scope.session,"run":scope.run,"epoch":scope.epoch,"reason":reason,"cleanup":"uncertain"})).await?);
        }
        if state != "stopped" {
            events.extend(super::permissions::invalidate_permissions(&tx, &scope, reason).await?);
        }
        tx.commit().await?;
        if let Some(p) = publisher {
            for event in events {
                p.publish(thread, Live::Event(event));
            }
        }
        Ok(SessionReconciliation {
            scope,
            state,
            launch,
        })
    }

    /// Only a fresh challenge-verified root signature can retire a recorded launch.
    pub async fn record_cleanup(&self, verified: &VerifiedCleanup) -> Result<()> {
        let publisher = self.live_publisher()?;
        let binding = verified.binding();
        let report = verified.report();
        if report.status != hearth_guest_session::Status::Stopped
            || !report.cleanup.cgroup_empty
            || !report.cleanup.leader_reaped
            || !report.cleanup.ipc_closed
            || report.handle.thread() != binding.thread
            || report.handle.run() != binding.run
            || report.handle.epoch() != binding.epoch
            || !hex_digest(verified.receipt_digest())
            || verified.receipt_bytes().len() > 131072
        {
            return Err(Error::Conflict(
                "root cleanup is incomplete or mismatched".into(),
            ));
        }
        let mut c = self.pool.get().await?;
        let tx = c.transaction().await?;
        lock(&tx, binding.thread).await?;
        let row=tx.query_opt("SELECT * FROM provider_runtime_sessions WHERE thread_id=$1 AND run_id=$2 AND epoch=$3 FOR UPDATE",&[&binding.thread,&binding.run,&(binding.epoch as i64)]).await?.ok_or_else(||Error::Conflict("root cleanup has no matching recorded session".into()))?;
        let scope = scope_from_row(&row);
        self.require_reconciliation_owner(&tx, &scope).await?;
        let launch = recorded_launch(&tx, scope.session)
            .await?
            .ok_or_else(|| Error::Conflict("root cleanup has no pinned launch identity".into()))?;
        if launch.binding != *binding
            || launch.machine_boot_id != verified.machine_boot_id()
            || launch.root_key_sha256 != verified.signing_key_sha256()
        {
            return Err(Error::Conflict(
                "root cleanup differs from enrolled boot, key or exact launch binding".into(),
            ));
        }
        if let Some(existing)=tx.query_opt("SELECT receipt_digest,receipt FROM provider_runtime_cleanup_receipts WHERE session_id=$1",&[&scope.session]).await? {
            if existing.get::<_,String>(0)!=verified.receipt_digest() || existing.get::<_,Vec<u8>>(1)!=verified.receipt_bytes() {return Err(Error::Conflict("cleanup receipt was replaced with different evidence".into()));}
            return Ok(());
        }
        tx.execute("INSERT INTO provider_runtime_cleanup_receipts(session_id,machine_boot_id,receipt_digest,receipt,report) VALUES($1,$2,$3,$4,$5)",&[&scope.session,&verified.machine_boot_id(),&verified.receipt_digest(),&verified.receipt_bytes(),&serde_json::to_value(report)?]).await?;
        let mut events =
            super::permissions::invalidate_permissions(&tx, &scope, "root cleanup verified")
                .await?;
        tx.execute("UPDATE provider_runtime_sessions SET state='stopped',interrupted_reason=coalesce(interrupted_reason,'root cleanup verified'),updated_at=clock_timestamp() WHERE id=$1",&[&scope.session]).await?;
        events.push(insert_event(&tx,scope.thread,&Principal::System,"provider.session.stopped",json!({"session":scope.session,"run":scope.run,"epoch":scope.epoch,"cleanup":"verified","receipt_digest":verified.receipt_digest(),"boot_id":verified.machine_boot_id()})).await?);
        tx.commit().await?;
        if let Some(p) = publisher {
            for event in events {
                p.publish(scope.thread, Live::Event(event));
            }
        }
        Ok(())
    }

    async fn require_reconciliation_owner(
        &self,
        tx: &impl GenericClient,
        scope: &SessionScope,
    ) -> Result<()> {
        let row=tx.query_one("SELECT team_id,machine_id,started_by,coalesce(state='running' AND lease_owner=$2 AND lease_expires_at>clock_timestamp(),false) AS owns FROM threads WHERE id=$1",&[&scope.thread,&self.owner]).await?;
        if !row.get::<_, bool>("owns")
            || row.get::<_, Uuid>("team_id") != scope.team
            || row.get::<_, Uuid>("machine_id") != scope.machine
            || row.get::<_, Uuid>("started_by") != scope.person
        {
            return Err(Error::Conflict(
                "only the current live parent owner may reconcile this exact session".into(),
            ));
        }
        Ok(())
    }
}
/// The authenticated host's reply to a machine stop, accepted only when its
/// machine view says `stopped`: then no process of any earlier guest boot is
/// left, whatever the guest could or could not sign.
pub(in crate::threads) struct HostStop {
    outcome: &'static str,
    report: Value,
}

impl HostStop {
    pub(in crate::threads) fn confirmed(reply: Value) -> Result<Self> {
        if reply
            .pointer("/machine/power/state")
            .and_then(Value::as_str)
            != Some("stopped")
        {
            return Err(Error::Conflict(
                "the host did not confirm the machine stopped; nothing was fenced".into(),
            ));
        }
        let outcome = match reply.get("outcome").and_then(Value::as_str) {
            Some("clean") => "clean",
            Some("forced") => "forced",
            Some("already_stopped") => "already_stopped",
            _ => {
                return Err(Error::Host(
                    "the host reported no known stop outcome".into(),
                ));
            }
        };
        Ok(Self {
            outcome,
            report: reply,
        })
    }

    pub(in crate::threads) fn outcome(&self) -> &'static str {
        self.outcome
    }
}

/// A provider session a host-confirmed stop retired.
#[derive(Clone, Debug, Serialize)]
pub struct FencedSession {
    pub thread: Uuid,
    pub session: Uuid,
    pub run: Uuid,
    pub epoch: i64,
}

/// Retire every unresolved provider session on `machine` after the host
/// confirmed it stopped. Each fence keeps the host's evidence and the launch
/// incarnation it retired. The caller holds the lock of every thread on the
/// machine, and publishes the returned events after commit.
pub(in crate::threads) async fn fence_machine(
    tx: &impl GenericClient,
    machine: Uuid,
    stop: &HostStop,
    who: &Principal,
) -> Result<(Vec<FencedSession>, Vec<(Uuid, StoredEvent)>)> {
    const REASON: &str = "the host confirmed the machine stopped";
    let rows = tx
        .query(
            "SELECT * FROM provider_runtime_sessions
              WHERE machine_id=$1 AND state IN ('active','cleanup_uncertain')
              ORDER BY thread_id FOR UPDATE",
            &[&machine],
        )
        .await?;
    let mut fenced = Vec::new();
    let mut events = Vec::new();
    for row in rows {
        let scope = scope_from_row(&row);
        let (boot, key): (Option<Uuid>, Option<String>) = recorded_launch(tx, scope.session)
            .await?
            .map(|launch| (launch.machine_boot_id, launch.root_key_sha256))
            .unzip();
        tx.execute(
            "INSERT INTO provider_runtime_fences
                 (session_id,machine_id,machine_boot_id,root_key_sha256,stop_outcome,host_report)
             VALUES($1,$2,$3,$4,$5,$6)",
            &[
                &scope.session,
                &machine,
                &boot,
                &key,
                &stop.outcome,
                &stop.report,
            ],
        )
        .await?;
        for event in super::permissions::invalidate_permissions(tx, &scope, REASON).await? {
            events.push((scope.thread, event));
        }
        tx.execute(
            "UPDATE provider_runtime_sessions SET state='stopped',
                    interrupted_reason=coalesce(interrupted_reason,$2), updated_at=clock_timestamp()
              WHERE id=$1",
            &[&scope.session, &REASON],
        )
        .await?;
        let event = insert_event(
            tx,
            scope.thread,
            who,
            "provider.session.fenced",
            json!({
                "session": scope.session, "run": scope.run, "epoch": scope.epoch,
                "cleanup": "fenced", "stop_outcome": stop.outcome, "boot_id": boot,
            }),
        )
        .await?;
        events.push((scope.thread, event));
        fenced.push(FencedSession {
            thread: scope.thread,
            session: scope.session,
            run: scope.run,
            epoch: scope.epoch,
        });
    }
    Ok((fenced, events))
}

async fn recorded_launch(
    tx: &impl GenericClient,
    session: Uuid,
) -> Result<Option<RecordedNativeLaunch>> {
    tx.query_opt("SELECT guest_binding,machine_boot_id,root_key_sha256 FROM provider_runtime_launches WHERE session_id=$1",&[&session]).await?.map(|row|Ok(RecordedNativeLaunch{binding:serde_json::from_value(row.get(0))?,machine_boot_id:row.get(1),root_key_sha256:row.get(2)})).transpose()
}
fn hex_digest(value: &str) -> bool {
    value.len() == 64
        && value
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}
