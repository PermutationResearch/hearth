//! Disposable-worker routing. A durable fleet binding can never fall back to
//! the canonical machine, including after expiry or missing runtime composition.
use super::*;
use crate::fleet::store::{Attempt, FleetStore};

pub struct BoundFleetCommand {
    pub command: Arc<dyn tools::MachineCommand>,
    pub target: SshTarget,
}

#[async_trait::async_trait]
pub trait FleetTools: Send + Sync {
    /// None means an ordinary persistent-machine thread. Missing/expired
    /// authority for a managed worker is an error, never None.
    async fn command_for(&self, thread: Uuid) -> Result<Option<BoundFleetCommand>>;

    /// Recheck that a repository remains configured for Fleet observation.
    /// Providers that cannot establish this must reject the observation.
    fn authorize_observation(&self, _machine: Uuid, _repository: &str) -> Result<()> {
        Err(Error::Conflict(
            "fleet observation is not configured".into(),
        ))
    }
}

impl Threads {
    pub fn with_fleet_tools(self, provider: Arc<dyn FleetTools>) -> Self {
        self.configure(|inner| inner.fleet_tools = Some(provider))
    }

    pub(super) async fn fleet_command(&self, id: Uuid) -> Result<Option<BoundFleetCommand>> {
        if let Some(provider) = &self.inner.fleet_tools
            && let Some(bound) = provider.command_for(id).await?
        {
            return Ok(Some(bound));
        }
        let client = self.inner.pool.get().await?;
        let managed: bool = client
            .query_one(
                "SELECT EXISTS(SELECT 1 FROM fleet_attempts WHERE worker_thread=$1 OR id=$1)",
                &[&id],
            )
            .await?
            .get(0);
        if managed {
            return Err(Error::Conflict("fleet worker has no current execution binding; canonical-machine fallback is forbidden".into()));
        }
        Ok(None)
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) async fn run_fleet_machine_tool(
        &self,
        permit: &tools::Permit,
        bound: BoundFleetCommand,
        thread: &Thread,
        tool: &str,
        arguments: &Value,
        pinned: bool,
        cancelled: &mut watch::Receiver<Option<Principal>>,
    ) -> Outcome {
        let (signal, mut flag) = watch::channel(cancelled.borrow().is_some());
        let run = async {
            let mut outcome = if tool == tools::machine_status::NAME {
                self.machine_status(
                    thread,
                    arguments,
                    bound.command.as_ref(),
                    &bound.target,
                    &mut flag,
                )
                .await
            } else if pinned {
                tools::run_pinned_bash(
                    permit,
                    bound.command.as_ref(),
                    &bound.target,
                    &thread.workdir,
                    arguments,
                    &mut flag,
                )
                .await
            } else {
                tools::run_machine_tool_with(
                    permit,
                    &self.inner.tool_setup,
                    bound.command.as_ref(),
                    &bound.target,
                    &thread.workdir,
                    tool,
                    arguments,
                    &mut flag,
                )
                .await
            };
            self.nudge_on_disk_trouble(
                thread,
                tool,
                &mut outcome,
                bound.command.as_ref(),
                &bound.target,
                &mut flag,
            )
            .await;
            outcome
        };
        tokio::pin!(run);
        let mut outcome = tokio::select! {
            outcome = &mut run => outcome,
            _ = async {
                loop {
                    let already_cancelled = cancelled.borrow().is_some();
                    if already_cancelled || cancelled.changed().await.is_err() { break; }
                }
            } => {
                let _ = signal.send(true);
                // The command future owns remote transport cleanup. Await it;
                // forwarding cancellation never detaches a helper task.
                run.await
            }
        };
        // An environment may lose its attempt lease while a call is in flight,
        // or its transport may reject a dispatch after the first binding read.
        // A generic runner error alone would let the model continue. Recheck
        // authority before admitting any result as success or asking it again.
        let binding = self.fleet_command(thread.id).await;
        if !matches!(binding, Ok(Some(_))) {
            let why = match binding {
                Err(error) => error.to_string(),
                Ok(None) => "worker execution binding disappeared".into(),
                Ok(Some(_)) => unreachable!("checked above"),
            };
            outcome.is_error = true;
            outcome.reconciliation_required = true;
            outcome.text = format!(
                "reconciliation required: fleet execution authority was lost during the call ({why}).\n{}",
                outcome.text,
            );
        }
        outcome
    }

    /// A deterministic worker identity is inserted and bound in the same
    /// transaction. Existing identities require reconciliation, never replay.
    pub async fn start_fleet_worker(
        &self,
        attempt: &Attempt,
        workdir: &str,
        task: &str,
    ) -> Result<Uuid> {
        FleetStore::new(self.inner.pool.clone())
            .ensure_current(attempt)
            .await?;
        if self.inner.fleet_tools.is_none() {
            return Err(Error::Conflict(
                "fleet execution provider is not composed".into(),
            ));
        }
        check_message(task)?;
        if !workdir.starts_with('/')
            || workdir == "/root"
            || workdir.starts_with("/root/")
            || workdir.len() > 4096
            || workdir.chars().any(char::is_control)
        {
            return Err(Error::Invalid(
                "fleet worker requires an absolute unprivileged workspace".into(),
            ));
        }
        let client = self.inner.pool.get().await?;
        if client
            .query_opt("SELECT 1 FROM threads WHERE id=$1", &[&attempt.id])
            .await?
            .is_some()
        {
            return Err(Error::Conflict(
                "fleet worker already exists; reconcile its recorded run instead of restarting"
                    .into(),
            ));
        }
        let parent: Uuid = client
            .query_one(
                "SELECT coordinator FROM fleet_runs WHERE id=$1",
                &[&attempt.run],
            )
            .await?
            .get(0);
        drop(client);
        let parent = self.thread(parent).await?;
        if parent.provider != "builtin" || parent.depth + 1 > agents::MAX_DEPTH {
            return Err(Error::Conflict(
                "fleet workers require a built-in coordinator within the child-depth limit".into(),
            ));
        }
        let starter = parent.starter();
        let (team, machine) = self.names(&parent).await?;
        let access = self.access()?;
        access
            .allowed(&starter, &team, &machine, Action::CreateThread)
            .await?;
        let owner = self
            .insert_thread(
                &starter,
                ThreadRow {
                    id: attempt.id,
                    team: parent.team_id,
                    machine: parent.machine_id,
                    started_by: parent.started_by,
                    title: format!("Fleet task #{}", attempt.task),
                    model: parent.model.clone(),
                    provider_binding: None,
                    token_budget: None,
                    mode: parent.mode.clone(),
                    workdir: workdir.into(),
                    verify: None,
                    parent: Some(parent.id),
                    depth: parent.depth + 1,
                    origin: Origin::default(),
                },
                task,
                None,
                json!({"thread":attempt.id,"parent":parent.id,"fleet":attempt.run,"attempt":attempt.id,"epoch":attempt.epoch}),
            )
            .await?;
        // spawn_run rechecks the binding before any model work begins.
        self.spawn_run(attempt.id, owner).await?;
        Ok(attempt.id)
    }

    /// Scheduler-only observation of the worker run, not conversation readiness.
    /// `finish` makes a failed conversation idle too, so success must come from
    /// the authoritative terminal journal event of this particular run.
    pub async fn fleet_worker_state(&self, id: Uuid) -> Result<String> {
        let client = self.inner.pool.get().await?;
        let row = client.query_opt(
            "SELECT t.state,(SELECT e.kind FROM thread_events e WHERE e.thread_id=t.id AND e.kind IN ('turn.completed','turn.failed','turn.cancelled','turn.stopped') AND e.seq>coalesce((SELECT max(m.seq) FROM thread_events m WHERE m.thread_id=t.id AND m.kind='user.message'),0) ORDER BY e.seq DESC LIMIT 1) FROM threads t JOIN fleet_attempts a ON a.worker_thread=t.id WHERE t.id=$1 AND a.id=$1",
            &[&id],
        ).await?.ok_or_else(|| Error::NotFound("fleet worker is not durably bound".into()))?;
        let state: String = row.get(0);
        if state != "idle" {
            return Ok(state);
        }
        let terminal: Option<String> = row.get(1);
        Ok(match terminal.as_deref() {
            Some("turn.completed") => "idle",
            Some("turn.failed") => "failed",
            Some("turn.cancelled") => "cancelled",
            Some("turn.stopped") => "stopped",
            // Absence of an outcome is never completion evidence.
            _ => "uncertain",
        }
        .into())
    }
}

/// Called from insert_thread after insertion, before its transaction commits.
/// A public request choosing an attempt UUID cannot hijack it: parent, person,
/// canonical scope, attempt state and live authority all have to agree.
pub(super) async fn bind_fleet_insert(tx: &impl GenericClient, row: &ThreadRow) -> Result<()> {
    let Some(found) = tx.query_opt("SELECT i.run_id FROM fleet_attempts a JOIN fleet_items i ON i.id=a.item_id WHERE a.id=$1", &[&row.id]).await? else { return Ok(()); };
    let run: Uuid = found.get(0);
    let scope = tx.query_one("SELECT coordinator,team_id,machine_id,started_by,state FROM fleet_runs WHERE id=$1 FOR UPDATE", &[&run]).await?;
    if row.parent != Some(scope.get(0))
        || row.team != scope.get::<_, Uuid>(1)
        || row.machine != scope.get::<_, Uuid>(2)
        || row.started_by != scope.get::<_, Uuid>(3)
        || scope.get::<_, String>(4) != "active"
    {
        return Err(Error::Conflict(
            "fleet worker identity does not match its coordinator scope".into(),
        ));
    }
    let n = tx.execute("UPDATE fleet_attempts a SET worker_thread=$1 FROM fleet_items i WHERE a.id=$1 AND a.item_id=i.id AND i.active_attempt=a.id AND i.run_id=$2 AND a.worker_thread IS NULL AND a.state='executing' AND a.lease_expires_at>clock_timestamp()", &[&row.id,&run]).await?;
    if n != 1 {
        return Err(Error::Conflict(
            "fleet worker binding is stale or already exists".into(),
        ));
    }
    Ok(())
}

/// Execute integration scripts through the canonical coordinator's ordinary
/// person-bound machine transport. No local production shell is launched.
#[derive(Clone)]
pub struct HomeIntegrationExecutor {
    threads: Threads,
    coordinator: Uuid,
}

impl HomeIntegrationExecutor {
    pub fn new(threads: Threads, coordinator: Uuid) -> Self {
        Self {
            threads,
            coordinator,
        }
    }

    /// Carry binary bundle bytes on stdin, never in command arguments.
    pub async fn execute_with_input(
        &self,
        script: &str,
        input: Vec<u8>,
        timeout: Duration,
    ) -> Result<crate::fleet::integration::CommandResult> {
        // Hold the sender through completion; a closed scheduler channel is
        // cancellation, whereas this ordinary caller has no scheduler.
        let (_held, cancel) = watch::channel(false);
        self.execute_with_cancellation(script, input, timeout, cancel)
            .await
    }

    /// Carry binary input and forward fleet or session cancellation without
    /// detaching the admitted command: its transport cleanup is always awaited.
    pub async fn execute_with_cancellation(
        &self,
        script: &str,
        input: Vec<u8>,
        timeout: Duration,
        mut cancel: watch::Receiver<bool>,
    ) -> Result<crate::fleet::integration::CommandResult> {
        if script.is_empty()
            || script.len() > 65_536
            || script.contains('\0')
            || input.len() > 64 * 1024 * 1024
            || timeout.is_zero()
            || timeout > Duration::from_secs(3610)
        {
            return Err(Error::Invalid(
                "home integration requires bounded script, input and deadline".into(),
            ));
        }
        let thread = self.threads.thread(self.coordinator).await?;
        if self.threads.fleet_command(thread.id).await?.is_some() {
            return Err(Error::Conflict(
                "a disposable worker cannot be a home integration coordinator".into(),
            ));
        }
        let (_signal, cancelled) = watch::channel(None);
        let call = format!("fleet-integration-{}", Uuid::new_v4().simple());
        let session = match self
            .threads
            .reach_as(&thread, &thread.starter(), &call, &cancelled)
            .await?
        {
            Reach::Ready(session) => session,
            Reach::Unreachable(outcome) => return Err(Error::Host(outcome.text)),
            Reach::AccessLost(why) => return Err(Error::Denied(why)),
        };
        if *cancel.borrow()
            || cancel.has_changed().is_err()
            || *session.flag.borrow()
            || session.flag.has_changed().is_err()
        {
            session.close().await;
            return Err(Error::Conflict(
                "home integration cancelled before remote execution".into(),
            ));
        }
        let command = format!(
            "exec bash --noprofile --norc -c {}",
            crate::sshexec::quote(script),
        );
        let grouped = group_script(&thread.workdir, &command);
        let (signal, mut flag) = watch::channel(false);
        let mut session_cancel = session.flag.clone();
        let (result, stopped) = {
            let run = session
                .key
                .run(&session.target, &grouped, Some(input), timeout, &mut flag);
            tokio::pin!(run);
            tokio::select! {
                biased;
                _ = async {
                    tokio::select! {
                        _ = cancel.wait_for(|value| *value) => {},
                        _ = session_cancel.wait_for(|value| *value) => {},
                    }
                } => {
                    let _ = signal.send(true);
                    (run.await, true)
                },
                output = &mut run => (output, false),
            }
        };
        let activity = session.ticket.require_activity().await;
        let stopped = stopped
            || *cancel.borrow()
            || cancel.has_changed().is_err()
            || *session.flag.borrow()
            || session.flag.has_changed().is_err();
        session.close().await;
        let output = result.map_err(|error| {
            Error::Host(format!(
                "home integration transport failed; effects uncertain: {error}",
            ))
        })?;
        if stopped
            || *cancel.borrow()
            || cancel.has_changed().is_err()
            || activity.is_err()
            || output.completion_uncertain()
        {
            return Err(Error::Host(
                "home integration completion is uncertain; inspect effects before retrying".into(),
            ));
        }
        if output.dropped > 0 {
            return Err(Error::Host(
                "home integration output exceeded its transport bound; inspect retained evidence"
                    .into(),
            ));
        }
        Ok(crate::fleet::integration::CommandResult {
            status: output.status,
            stdout: output.stdout,
            stderr: output.stderr,
        })
    }
}

#[async_trait::async_trait]
impl crate::fleet::integration::IntegrationExecutor for HomeIntegrationExecutor {
    async fn execute(
        &self,
        script: &str,
        timeout: Duration,
    ) -> Result<crate::fleet::integration::CommandResult> {
        self.execute_with_input(script, Vec::new(), timeout).await
    }
}

impl Threads {
    /// Internal durable cancellation for a bound worker. Expired authority
    /// does not prevent stopping admitted work. This is not remote join proof.
    pub async fn stop_fleet_worker(&self, id: Uuid) -> Result<()> {
        let thread = self.thread(id).await?;
        let mut client = self.inner.pool.get().await?;
        let tx = client.transaction().await?;
        lock(&tx, id).await?;
        let row = tx
            .query_opt(
                "SELECT t.state,t.lease_owner FROM threads t JOIN fleet_attempts a ON a.worker_thread=t.id WHERE t.id=$1 AND a.id=$1",
                &[&id],
            )
            .await?
            .ok_or_else(|| {
                Error::Denied("only a durably bound fleet worker can be stopped here".into())
            })?;
        let state: String = row.get(0);
        if !matches!(state.as_str(), "running" | "waiting_approval") {
            tx.commit().await?;
            return Ok(());
        }
        let owner: Option<String> = row.get(1);
        let event = if requested_cancel(&tx, id).await?.is_none() {
            Some(
                insert_event(
                    &tx,
                    id,
                    &Principal::System,
                    "turn.cancel_requested",
                    json!({"reason": "fleet scheduler stop"}),
                )
                .await?,
            )
        } else {
            None
        };
        // Match the durable generation while its thread lock is held.
        let _ = self
            .inner
            .runs
            .lock()
            .unwrap()
            .get(&id)
            .filter(|run| Some(run.owner.as_str()) == owner.as_deref())
            .is_some_and(|run| run.cancel.send(Some(Principal::System)).is_ok());
        tx.commit().await?;
        if let Some(event) = event {
            self.publish(id, Live::Event(event));
        }
        if state == "waiting_approval" {
            match self.end_waiting(&thread, &Principal::System).await {
                Ok(()) | Err(Error::Conflict(_)) => {}
                Err(error) => return Err(error),
            }
        }
        Ok(())
    }
}
