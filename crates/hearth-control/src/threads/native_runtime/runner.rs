//! Native runs retain machine activity until root cleanup and gateway settlement join.
use super::*;
use hearth_guest_session::{
    Artifact, GuestUid, LaunchBinding, LeaseClaims, SignedLease, StopReason,
};
use hearth_provider_registry::{ArtifactReference, ProviderBinding};
use transport::RunningTransport;

impl Threads {
    pub(in crate::threads) async fn drive_native(
        &self,
        thread: &Thread,
        cancelled: &mut watch::Receiver<Option<Principal>>,
    ) -> Result<Ending> {
        // These prerequisites precede persistence, ingress and any remote effect.
        if self.inner.agent_key.is_none() {
            return Err(Error::Conflict(
                "native execution requires the configured person agent key".into(),
            ));
        }
        if self.inner.ssh_override.is_some() {
            return Err(Error::Conflict(
                "native execution refuses an SSH identity override".into(),
            ));
        }
        let native = self
            .inner
            .native
            .as_ref()
            .ok_or_else(|| Error::Conflict("native execution is not composed".into()))?;
        let services = native
            .services
            .as_ref()
            .ok_or_else(|| Error::Conflict("native execution services are not composed".into()))?;
        let trust = native.machine(thread.machine_id)?;
        let store = self.provider_sessions()?;
        let run = self.open_run(thread.id).await?;
        // Cleanup old effects before applying live execution/cancellation gates.
        // Neither a missing model nor a cancellation may cause a prompt replay.
        let previous = self.inner.pool.get().await?.query_opt(
            "SELECT run_seq,state FROM provider_runtime_sessions WHERE thread_id=$1 ORDER BY epoch DESC LIMIT 1", &[&thread.id]
        ).await?;
        if let Some(row) = previous
            && (row.get::<_, String>("state") != "stopped"
                || run
                    .as_ref()
                    .and_then(|run| run.started_seq)
                    .is_some_and(|seq| seq <= row.get::<_, i64>("run_seq")))
        {
            return self
                .reconcile_native(thread, &store, trust, cancelled)
                .await;
        }
        if let Some(reason) = thread.execution_block_reason() {
            return Ok(Ending::ExecutionBlocked(reason));
        }
        if let Some(ending) = self.native_gate(thread, cancelled).await? {
            return Ok(ending);
        }
        let Some(run) = run else {
            return Ok(Ending::Nothing);
        };
        let model = self
            .inner
            .models
            .get(&thread.model)
            .ok_or_else(|| Error::Conflict("native model route disappeared".into()))?;
        if model.config.model.is_empty()
            || model.config.model.len() > 256
            || !model.config.model.bytes().all(|b| (33..=126).contains(&b))
        {
            return Err(Error::Invalid(
                "native upstream model identifier is invalid".into(),
            ));
        }
        // Existing Hearth memory supplies continuity; native checkpoints and
        // adapter-specific load remain unsupported in this bounded profile.
        let view_budget = prompt::view_budget(&run.text)?.ok_or_else(|| {
            Error::Invalid("native human request leaves no room for bounded thread context".into())
        })?;
        let mut tree = {
            let mut client = self.inner.pool.get().await?;
            let tx = client.transaction().await?;
            lock(&tx, thread.id).await?;
            telemetry::require_lease(&tx, thread.id, &self.run_owner()).await?;
            let mut tree = memory::load(&tx, thread.id, self.inner.limits).await?;
            if tree.constrain_view(view_budget) {
                memory::save_view(&tx, thread.id, &tree).await?;
            }
            tx.commit().await?;
            tree
        };
        if let Some(ending) = self
            .summarize(thread, thread.started_by, &mut tree, cancelled)
            .await?
        {
            return Ok(ending);
        }
        let view = crate::threads::run::render(&tree)?;
        let prompt = prompt::render(&view, &run.text);
        if !prompt::fits(&prompt)? {
            return Err(Error::Invalid(
                "native first-profile prompt exceeds its bounded ACP frame".into(),
            ));
        }
        if run.started_seq.is_none() {
            self.append(thread.id,&Principal::System,"turn.started",json!({"provider":thread.provider,"model":thread.model,"context":"hearth_durable_memory","checkpoint_recovery":"unsupported"})).await?;
        }
        let snapshot = ProviderBinding::decode(&thread.provider_binding.to_string())
            .map_err(|_| Error::Conflict("native immutable binding is invalid".into()))?;
        let mut machine = match self
            .reach_as(
                thread,
                &thread.starter(),
                &format!("native-{}", Uuid::new_v4().simple()),
                cancelled,
            )
            .await?
        {
            Reach::Ready(machine) => machine,
            Reach::AccessLost(why) => {
                return Ok(Ending::AccessLost(why));
            }
            Reach::Unreachable(_) => {
                return Ok(Ending::Failed(
                    "native person transport is unavailable".into(),
                ));
            }
        };
        // Keep certificate validity for the bounded drain and separate cleanup
        // login; extending a DB lease never extends SSH authentication validity.
        if machine.certificate_expires_at <= (unix()? as i64).saturating_add(100) {
            machine.close().await;
            return Err(Error::Conflict(
                "native certificate has no bounded cleanup horizon".into(),
            ));
        }
        let lease = match store.begin(thread.id).await {
            Ok(lease) => lease,
            Err(error) => {
                machine.close().await;
                return Err(error);
            }
        };
        let binding = match launch_binding(&lease, &snapshot) {
            Ok(binding) => binding,
            Err(error) => {
                machine.close().await;
                return Err(error);
            }
        };
        if machine.target.user != lease.scope().login {
            machine.close().await;
            store
                .interrupt(
                    &lease,
                    "native certificate login differs from the admitted person",
                )
                .await?;
            return Err(Error::Conflict(
                "native certificate login differs from the admitted person".into(),
            ));
        }
        let recorded = store
            .record_launch(&lease, &binding, trust.boot(), &trust.key_sha256())
            .await;
        if let Err(error) = recorded {
            machine.close().await;
            return Err(error);
        }
        // Before any provider effect: a restore to it returns the disk to the
        // start of this turn. Without one the turn goes on.
        self.checkpoint_turn(CheckpointTurn::Native(&lease)).await;
        let opened = services.gateway.open(&lease, &binding, trust).await;
        let gateway = match opened {
            Ok(gateway) => gateway,
            Err(error) => {
                let _ = store
                    .interrupt(&lease, "native ingress failed before launch")
                    .await;
                machine.close().await;
                return Err(error);
            }
        };
        let deadline = gateway
            .expires_at_unix()
            .min(machine.certificate_expires_at.saturating_sub(100));
        let token = gateway.token().to_owned();
        let launch = async {
            if deadline <= unix()? as i64
                || token.is_empty()
                || token.len() > 8192
                || !token.bytes().all(|b| (33..=126).contains(&b))
            {
                return Err(Error::Conflict(
                    "native gateway credential has no valid bounded lifetime".into(),
                ));
            }
            machine.ticket.require_activity().await?;
            store.renew(&lease).await?;
            let document = launch_document(thread, &binding, &model.config.model, &token);
            let signed = signed_lease(&binding, &services.issuer, 1)?;
            RunningTransport::launch(
                &machine.key,
                &machine.target,
                trust,
                &binding,
                signed,
                document,
            )
            .await
        }
        .await;
        let mut transport = match launch {
            Ok(transport) => Some(transport),
            Err(error) => {
                let cleanup = self
                    .finish_native(
                        &store,
                        &lease,
                        &binding,
                        trust,
                        &mut machine,
                        None,
                        gateway,
                        StopReason::TransportLost,
                    )
                    .await;
                machine.close().await;
                cleanup?;
                return Err(error);
            }
        };
        let result = {
            let live = transport.as_mut().expect("admitted transport retained");
            let mut attempt = Attempt {
                threads: self,
                thread,
                store: &store,
                lease: &lease,
                binding: &binding,
                machine: &machine,
                services,
                deadline,
                sequence: 1,
                renewed: tokio::time::Instant::now(),
                observations: observations::Observations::default(),
                event: 0,
            };
            attempt.run(live, &prompt, cancelled).await
        };
        // No prompt future or extra Client clone survives Attempt::run.
        let reason = match &result {
            Ok(AttemptEnd::Candidate) => StopReason::Completed,
            Ok(AttemptEnd::Ending(Ending::Cancelled(_))) => StopReason::Cancelled,
            Ok(AttemptEnd::Ending(Ending::AccessLost(_))) => StopReason::Revoked,
            _ => StopReason::TransportLost,
        };
        let cleanup = self
            .finish_native(
                &store,
                &lease,
                &binding,
                trust,
                &mut machine,
                transport.take(),
                gateway,
                reason,
            )
            .await;
        machine.close().await;
        cleanup?;
        match result? {
            AttemptEnd::Ending(ending) => Ok(ending),
            AttemptEnd::Candidate => self.finish_native_candidate(thread, cancelled).await,
        }
    }

    async fn reconcile_native(
        &self,
        thread: &Thread,
        store: &ProviderSessions,
        trust: &NativeMachineTrust,
        cancelled: &watch::Receiver<Option<Principal>>,
    ) -> Result<Ending> {
        let fenced = store
            .reconcile(
                thread.id,
                "control restarted or native attempt has no terminal cleanup",
            )
            .await?;
        if fenced.state == "stopped" {
            return self
                .native_recovered_ending(
                    thread,
                    cancelled,
                    "native cleanup was already verified; interrupted completion was not replayed",
                )
                .await;
        }
        let Some(recorded) = fenced.launch else {
            return Ok(Ending::Failed(RECONCILIATION.into()));
        };
        if recorded.machine_boot_id != trust.boot()
            || recorded.root_key_sha256 != trust.key_sha256()
        {
            return Ok(Ending::Failed("native machine incarnation differs from the recorded launch; cleanup remains uncertain".into()));
        }
        let machine = self.reach_native_cleanup(thread, &fenced.scope).await?;
        let stopped = transport::stop(
            &machine.key,
            &machine.target,
            trust,
            &recorded.binding,
            StopReason::Shutdown,
        )
        .await;
        let recorded = match stopped {
            Ok(receipt) => store.record_cleanup(&receipt).await,
            Err(error) => Err(error),
        };
        // Transport lifetime is not cleanup authority: unresolved durable
        // provider sessions keep every idle sweeper away even after close.
        machine.ticket.close().await;
        recorded?;
        self.native_recovered_ending(
            thread,
            cancelled,
            "native attempt was reconciled without replay; send a new human turn to continue",
        )
        .await
    }

    async fn native_recovered_ending(
        &self,
        thread: &Thread,
        cancelled: &watch::Receiver<Option<Principal>>,
        reason: &str,
    ) -> Result<Ending> {
        let by = requested_cancel(&*self.inner.pool.get().await?, thread.id)
            .await?
            .or_else(|| cancelled.borrow().clone());
        Ok(if by.is_some() {
            Ending::Cancelled(by)
        } else {
            Ending::Failed(reason.into())
        })
    }

    /// Fixed authority-reducing management only. Cancellation blocks normal
    /// reach_as but cannot suppress cleanup. SSH authorization remains the
    /// original person's, with no root identity or caller-selected executable.
    async fn reach_native_cleanup(
        &self,
        thread: &Thread,
        scope: &SessionScope,
    ) -> Result<CleanupAccess> {
        let access = self
            .inner
            .access
            .get()
            .and_then(Weak::upgrade)
            .ok_or_else(|| {
                Error::Internal("native cleanup has no machine authority service".into())
            })?;
        let key =
            self.inner.agent_key.clone().ok_or_else(|| {
                Error::Conflict("native cleanup has no configured person key".into())
            })?;
        let public_key = key.public_key()?;
        let (team, machine) = self.names(thread).await?;
        {
            let mut c = self.inner.pool.get().await?;
            let tx = c.transaction().await?;
            lock(&tx, thread.id).await?;
            tx.commit().await?;
        }
        let ticket = access.open(&thread.starter(), &team, &machine).await?;
        let target = async {
            let certificate = access
                .certificate(
                    &thread.starter(),
                    &team,
                    &machine,
                    &public_key,
                    thread.id,
                    "native-reconcile",
                )
                .await?;
            if certificate.login != scope.login {
                return Err(Error::Conflict(
                    "native cleanup certificate differs from the recorded person".into(),
                ));
            }
            let mut c = self.inner.pool.get().await?;
            let tx = c.transaction().await?;
            lock(&tx, thread.id).await?;
            tx.commit().await?;
            Ok(SshTarget {
                addr: ticket.guest_addr,
                user: certificate.login,
                host_key: certificate.host_key.unwrap_or_default(),
                certificate: certificate.certificate,
            })
        }
        .await;
        match target {
            Ok(target) => Ok(CleanupAccess {
                key,
                target,
                ticket,
            }),
            Err(error) => {
                ticket.close().await;
                Err(error)
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    async fn finish_native(
        &self,
        store: &ProviderSessions,
        lease: &SessionLease,
        binding: &LaunchBinding,
        trust: &NativeMachineTrust,
        machine: &mut Session,
        transport: Option<RunningTransport>,
        gateway: Box<dyn NativeGatewaySession>,
        reason: StopReason,
    ) -> Result<()> {
        let had_transport = transport.is_some();
        let local = if let Some(transport) = transport {
            transport.shutdown().await
        } else {
            Ok(())
        };
        let stopped = if had_transport && local.is_ok() {
            transport::wait(&machine.key, &machine.target, trust, binding).await
        } else {
            transport::stop(&machine.key, &machine.target, trust, binding, reason).await
        };
        // Even uncertain root cleanup cannot skip joining gateway accounting.
        let ingress = gateway.shutdown().await;
        let cleanup = match stopped {
            Ok(receipt) => store.record_cleanup(&receipt).await,
            Err(error) => {
                let _ = store
                    .interrupt(lease, "authenticated native root cleanup is uncertain")
                    .await;
                Err(error)
            }
        };
        // Failure leaves the session active/cleanup_uncertain. Closing its
        // local ticket cannot release that database-backed machine hold.
        cleanup?;
        ingress?;
        local?;
        Ok(())
    }

    async fn native_gate(
        &self,
        thread: &Thread,
        cancelled: &watch::Receiver<Option<Principal>>,
    ) -> Result<Option<Ending>> {
        if let Some(by) = cancelled.borrow().clone() {
            return Ok(Some(Ending::Cancelled(Some(by))));
        }
        if self.budget_spent(thread.id).await? {
            return Ok(Some(Ending::BudgetStopped));
        }
        let mut client = self.inner.pool.get().await?;
        let tx = client.transaction().await?;
        lock(&tx, thread.id).await?;
        let requested = requested_cancel(&tx, thread.id).await?;
        tx.commit().await?;
        if requested.is_some() {
            return Ok(Some(Ending::Cancelled(requested)));
        }
        let access = self
            .inner
            .access
            .get()
            .and_then(Weak::upgrade)
            .ok_or_else(|| {
                Error::Internal("native runtime has no machine authority service".into())
            })?;
        let (team, machine) = self.names(thread).await?;
        match access
            .allowed(&thread.starter(), &team, &machine, Action::CreateThread)
            .await
        {
            Ok(()) => Ok(None),
            Err(Error::Denied(why) | Error::NotFound(why)) => Ok(Some(Ending::AccessLost(why))),
            Err(error) => Err(error),
        }
    }
    async fn finish_native_candidate(
        &self,
        thread: &Thread,
        cancelled: &mut watch::Receiver<Option<Principal>>,
    ) -> Result<Ending> {
        if let Some(ending) = self.native_gate(thread, cancelled).await? {
            return Ok(ending);
        }
        let verified = if let Some(command) = &thread.verify {
            let access = self
                .inner
                .access
                .get()
                .and_then(Weak::upgrade)
                .ok_or_else(|| {
                    Error::Internal("native verification has no authority service".into())
                })?;
            let (team, machine) = self.names(thread).await?;
            access
                .allowed(&thread.starter(), &team, &machine, Action::Configure)
                .await?;
            // `verify` records its durable started intent after the final
            // native-only Configure/cancel/lease recheck, immediately before
            // AgentKey.run. Recording it here would race owner revocation.
            match self.verify(thread, command, cancelled).await? {
                Verified::Passed(output) => Some((command.clone(), output)),
                Verified::Failed(exit, output) => {
                    self.append(
                        thread.id,
                        &Principal::System,
                        "verify.failed",
                        json!({"command":command,"exit":exit,"output":output}),
                    )
                    .await?;
                    return Ok(Ending::Failed(
                        "native candidate failed Hearth verification".into(),
                    ));
                }
                Verified::Drifted(why) => return Ok(Ending::Failed(why)),
                Verified::ReconciliationRequired(output) => {
                    self.append(thread.id,&Principal::System,"verify.failed",json!({"command":command,"exit":null,"output":output,"reconciliation_required":true})).await?;
                    return Ok(Ending::Failed(RECONCILIATION.into()));
                }
                Verified::Cancelled(by) => return Ok(Ending::Cancelled(by)),
                Verified::AccessLost(why) => return Ok(Ending::AccessLost(why)),
            }
        } else {
            None
        };
        if let Some(ending) = self.native_gate(thread, cancelled).await? {
            return Ok(ending);
        }
        let run = self
            .open_run(thread.id)
            .await?
            .ok_or_else(|| Error::Conflict("native candidate no longer has a human turn".into()))?;
        self.complete(thread, &run, None, verified).await
    }
}

fn launch_binding(lease: &SessionLease, snapshot: &ProviderBinding) -> Result<LaunchBinding> {
    let scope = lease.scope();
    let ArtifactReference::NativeBundle {
        name,
        manifest_sha256,
    } = snapshot.descriptor().artifact()
    else {
        return Err(Error::Conflict(
            "native provider has no immutable bundle".into(),
        ));
    };
    if snapshot.digest() != scope.binding_digest
        || snapshot.provider().as_str() != scope.provider
        || snapshot.model_route() != scope.model_route
    {
        return Err(Error::Conflict(
            "native scope differs from the immutable provider binding".into(),
        ));
    }
    let uid = u32::try_from(scope.uid)
        .ok()
        .and_then(|uid| GuestUid::new(uid).ok())
        .ok_or_else(|| Error::Conflict("native person UID is invalid".into()))?;
    let epoch = u64::try_from(scope.epoch)
        .map_err(|_| Error::Conflict("native epoch is invalid".into()))?;
    let policy = snapshot
        .policy()
        .digest()
        .strip_prefix("sha256:")
        .ok_or_else(|| Error::Conflict("native policy digest is invalid".into()))?
        .to_owned();
    Ok(LaunchBinding {
        team: scope.team,
        person: scope.person,
        machine: scope.machine,
        thread: scope.thread,
        run: scope.run,
        epoch,
        uid,
        login: scope.login.clone(),
        workspace: scope.workspace.clone(),
        state_directory: format!("/home/{}/.local/state/hearth/{}", scope.login, scope.run),
        artifact: Artifact {
            name: name.clone(),
            sha256: manifest_sha256.clone(),
        },
        policy_sha256: policy,
        model_route: scope.model_route.clone(),
    })
}
fn signed_lease(
    binding: &LaunchBinding,
    key: &ed25519_dalek::SigningKey,
    sequence: u64,
) -> Result<SignedLease> {
    let issued_at = unix()?;
    SignedLease::sign(
        LeaseClaims {
            version: 1,
            binding: binding.clone(),
            issued_at,
            expires_at: issued_at
                .checked_add(45)
                .ok_or_else(|| Error::Internal("native lease clock overflow".into()))?,
            sequence,
        },
        key,
    )
    .map_err(|_| Error::Invalid("native root lease could not be signed".into()))
}
fn launch_document(thread: &Thread, binding: &LaunchBinding, model: &str, token: &str) -> Value {
    json!({"version":1,"provider":thread.provider,"binding":{"person":binding.person,"machine":binding.machine,"thread":binding.thread,"run":binding.run,"modelRoute":binding.model_route,"epoch":binding.epoch,"policyDigest":format!("sha256:{}",binding.policy_sha256)},"workspace":binding.workspace,"stateDirectory":binding.state_directory,"model":model,"gateway":{"url":"http://127.0.0.1/","token":token}})
}
fn unix() -> Result<u64> {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|time| time.as_secs())
        .map_err(|_| Error::Internal("native clock predates epoch".into()))
}

enum AttemptEnd {
    Candidate,
    Ending(Ending),
}
struct Attempt<'a> {
    threads: &'a Threads,
    thread: &'a Thread,
    store: &'a ProviderSessions,
    lease: &'a SessionLease,
    binding: &'a LaunchBinding,
    machine: &'a Session,
    services: &'a NativeServices,
    deadline: i64,
    sequence: u64,
    renewed: tokio::time::Instant,
    observations: observations::Observations,
    event: usize,
}
impl Attempt<'_> {
    async fn heartbeat(
        &mut self,
        cancelled: &watch::Receiver<Option<Principal>>,
    ) -> Result<Option<Ending>> {
        if unix()? as i64 >= self.deadline {
            return Ok(Some(Ending::Failed(
                "native gateway credential expired; no automatic replay is permitted".into(),
            )));
        }
        if let Some(ending) = self.threads.native_gate(self.thread, cancelled).await? {
            return Ok(Some(ending));
        }
        // Do not issue a new root lease after losing the machine hold.
        self.machine.ticket.require_activity().await?;
        self.store.renew(self.lease).await?;
        if self.renewed.elapsed() >= Duration::from_secs(10) {
            self.sequence = self
                .sequence
                .checked_add(1)
                .ok_or_else(|| Error::Conflict("native lease sequence overflow".into()))?;
            transport::renew(
                &self.machine.key,
                &self.machine.target,
                self.binding,
                signed_lease(self.binding, &self.services.issuer, self.sequence)?,
            )
            .await?;
            self.renewed = tokio::time::Instant::now();
        }
        Ok(None)
    }
    async fn run(
        &mut self,
        live: &mut RunningTransport,
        prompt: &str,
        cancelled: &mut watch::Receiver<Option<Principal>>,
    ) -> Result<AttemptEnd> {
        self.threads.append(self.thread.id, &Principal::System, "provider.session.admitted", json!({
            "session":self.lease.scope().session,"run":self.binding.run,"epoch":self.binding.epoch,
            "receipt_digest":live.admission.receipt_digest(),"boot_id":live.admission.machine_boot_id(),
            "payload_pid":live.admission.ready().payload_pid,"payload_start_time":live.admission.ready().payload_start_time,
            "reported_progress":"not_verified",
        })).await?;
        let client = live.client.clone();
        let workspace = self.lease.scope().workspace.clone();
        let setup = async {
            let initialized = client.initialize().await.map_err(acp_error)?;
            if initialized.agent_capabilities != json!({"loadSession":false}) {
                return Err(Error::Conflict(
                    "native ACP capabilities differ from the qualified first profile".into(),
                ));
            }
            client.new_session(&workspace).await.map_err(acp_error)
        };
        let period = (self.threads.inner.lease / 3)
            .min(Duration::from_secs(1))
            .max(Duration::from_millis(100));
        let mut tick = tokio::time::interval(period);
        let session = {
            tokio::pin!(setup);
            loop {
                tokio::select! {
                    result=&mut setup=>break result?,
                    event=live.events.recv()=>{let _=event;return Err(Error::Conflict("native emitted an event before session establishment".into()));},
                    by=wait_cancelled(cancelled)=>return Ok(AttemptEnd::Ending(Ending::Cancelled(by))),
                    _=tick.tick()=>if let Some(ending)=self.heartbeat(cancelled).await?{return Ok(AttemptEnd::Ending(ending));},
                }
            }
        };
        let operation = client.prompt(&session, prompt);
        let mut pending = Vec::<Uuid>::new();
        let outcome = {
            tokio::pin!(operation);
            loop {
                tokio::select! {
                    result=&mut operation=>break result.map_err(acp_error)?,
                    event=live.events.recv()=>{let event=event.ok_or_else(||Error::Conflict("native ACP event stream ended".into()))?;self.event(event,&session,&mut pending).await?;},
                    by=wait_cancelled(cancelled)=>{let _=client.cancel(&session).await;return Ok(AttemptEnd::Ending(Ending::Cancelled(by)));},
                    _=tick.tick()=>{
                        if let Some(ending)=self.heartbeat(cancelled).await?{let _=client.cancel(&session).await;return Ok(AttemptEnd::Ending(ending));}
                        let mut remaining=Vec::new();
                        for permission in pending.drain(..){
                            match self.store.permission_reply_if_decided(self.lease,permission).await?{
                                None=>remaining.push(permission),
                                Some(reply)=>client.answer_permission(reply.request_id,hearth_acp_client::PermissionOutcome::Selected(reply.option_id)).await.map_err(acp_error)?,
                            }
                        }
                        pending=remaining;
                    },
                }
            }
        };
        // Updates enqueued before the prompt reply are already in the bounded
        // receiver. Drain them before publishing the candidate observation.
        for event in transport::queued_updates(&mut live.events)? {
            self.event(event, &session, &mut pending).await?;
        }
        if !pending.is_empty() {
            return Err(Error::Conflict(
                "native prompt ended with a durable permission pending".into(),
            ));
        }
        if let Some(ending) = self.heartbeat(cancelled).await? {
            return Ok(AttemptEnd::Ending(ending));
        }
        self.event += 1;
        self.store
            .observe(
                self.lease,
                &format!("native-{}", self.event),
                ProviderObservation::AttemptEnded {
                    reason: if outcome.stop_reason == "end_turn" {
                        "end_turn"
                    } else {
                        "failed"
                    }
                    .into(),
                },
            )
            .await?;
        if outcome.stop_reason == "end_turn" {
            Ok(AttemptEnd::Candidate)
        } else {
            Ok(AttemptEnd::Ending(Ending::Failed(format!(
                "native attempt stopped: {}",
                outcome.stop_reason
            ))))
        }
    }
    async fn event(
        &mut self,
        event: hearth_acp_client::Event,
        session: &hearth_acp_client::SessionId,
        pending: &mut Vec<Uuid>,
    ) -> Result<()> {
        self.event = self.event.saturating_add(1);
        if self.event > 4096 {
            return Err(Error::Conflict(
                "native event lifetime limit reached".into(),
            ));
        }
        match event {
            hearth_acp_client::Event::HistoryUpdate { .. } => Err(Error::Conflict(
                "native history replay is unsupported".into(),
            )),
            hearth_acp_client::Event::Update { session_id, update } => {
                if &session_id != session {
                    return Err(Error::Conflict("native observation session differs".into()));
                }
                if let Some(observation) = self.observations.update(update)? {
                    self.store
                        .observe(self.lease, &format!("native-{}", self.event), observation)
                        .await?;
                }
                Ok(())
            }
            hearth_acp_client::Event::Permission {
                id,
                session_id,
                tool_call,
                options,
            } => {
                if &session_id != session || pending.len() >= 8 {
                    return Err(Error::Conflict(
                        "native permission scope or pending bound is invalid".into(),
                    ));
                }
                let text = |name: &str| {
                    tool_call[name].as_str().map(str::to_owned).ok_or_else(|| {
                        Error::Conflict(format!("native permission {name} is missing"))
                    })
                };
                let permission = self
                    .store
                    .request_permission(
                        self.lease,
                        NativePermissionRequest {
                            request_id: id,
                            call_id: text("toolCallId")?,
                            title: text("title")?,
                            tool_kind: text("kind")?,
                            tool_input: tool_call.get("rawInput").cloned().ok_or_else(|| {
                                Error::Conflict("native permission input is missing".into())
                            })?,
                            options: options
                                .into_iter()
                                .map(|option| NativePermissionOption {
                                    option_id: option.option_id,
                                    name: option.name,
                                    kind: option.kind,
                                })
                                .collect(),
                            deadline_unix: (unix()? as i64).saturating_add(25).min(self.deadline),
                        },
                    )
                    .await?;
                pending.push(permission);
                Ok(())
            }
        }
    }
}
fn acp_error(error: hearth_acp_client::Error) -> Error {
    // Vendor/guest error strings can echo credentials or prompt contents. Keep
    // only bounded protocol metadata in the durable thread failure.
    let kind = match error {
        hearth_acp_client::Error::Closed => "closed".to_owned(),
        hearth_acp_client::Error::Protocol(_) => "protocol".to_owned(),
        hearth_acp_client::Error::Limit(limit) => format!("limit: {limit}"),
        hearth_acp_client::Error::Timeout => "timeout".to_owned(),
        hearth_acp_client::Error::Io(_) => "I/O".to_owned(),
        hearth_acp_client::Error::Remote { code, .. } => format!("remote code {code}"),
    };
    Error::Conflict(format!("native ACP failed ({kind})"))
}

struct CleanupAccess {
    key: AgentKey,
    target: SshTarget,
    ticket: TunnelTicket,
}
