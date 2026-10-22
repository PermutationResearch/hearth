//! External-runtime dispatch. The only executable driver in this slice is an
//! explicitly installed synthetic fixture, never enabled by HTTP configuration.
use super::*;

#[cfg(feature = "synthetic-provider")]
#[derive(Clone, Debug)]
pub enum SyntheticStep {
    Text(String),
    /// A request for Hearth's own executor, not a native permission callback.
    HearthCallback {
        tool: String,
        arguments: Value,
    },
    Delay(Duration),
    Fail(String),
}

#[cfg(feature = "synthetic-provider")]
#[derive(Clone, Debug)]
pub struct SyntheticProgram {
    steps: Vec<SyntheticStep>,
    digest: String,
}

#[cfg(feature = "synthetic-provider")]
impl SyntheticProgram {
    pub fn new(steps: Vec<SyntheticStep>) -> Result<Self> {
        if steps.is_empty() || steps.len() > 32 {
            return Err(Error::Invalid(
                "synthetic program requires 1..32 steps".into(),
            ));
        }
        let mut bytes = 0usize;
        let mut delay = Duration::ZERO;
        let mut identity = Vec::new();
        for step in &steps {
            let value = match step {
                SyntheticStep::Text(text) => json!({"text": text}),
                SyntheticStep::HearthCallback { tool, arguments } => {
                    json!({"hearth_callback": tool, "arguments": arguments})
                }
                SyntheticStep::Delay(duration) => {
                    if *duration > Duration::from_secs(30) {
                        return Err(Error::Invalid("synthetic delay exceeds 30 seconds".into()));
                    }
                    delay += *duration;
                    json!({"delay_ns": duration.as_nanos()})
                }
                SyntheticStep::Fail(error) => json!({"fail": error}),
            };
            bytes += value.to_string().len();
            identity.push(value);
        }
        if bytes > 65_536 || delay > Duration::from_secs(30) {
            return Err(Error::Invalid(
                "synthetic program exceeds its byte or delay limit".into(),
            ));
        }
        let digest = format!(
            "sha256:{}",
            hex(&Sha256::digest(serde_json::to_vec(&identity)?))
        );
        Ok(Self { steps, digest })
    }
    pub fn digest(&self) -> &str {
        &self.digest
    }
}

impl Threads {
    #[cfg(feature = "synthetic-provider")]
    pub fn with_synthetic_driver(self, program: SyntheticProgram) -> Self {
        self.configure(|inner| {
            inner.providers = hearth_provider_registry::ProviderRegistry::synthetic_fixture();
            inner.synthetic = Some(program);
        })
    }

    #[cfg(not(feature = "synthetic-provider"))]
    pub(super) async fn drive_external(
        &self,
        _thread: &Thread,
        _cancelled: &mut watch::Receiver<Option<Principal>>,
    ) -> Result<Ending> {
        Err(Error::Conflict(
            "external provider runtime is not qualified on this installation".into(),
        ))
    }
}

#[cfg(feature = "synthetic-provider")]
trait SyntheticDriver {
    fn next_step(&self, cursor: usize) -> Option<SyntheticStep>;
}

#[cfg(feature = "synthetic-provider")]
impl SyntheticDriver for SyntheticProgram {
    fn next_step(&self, cursor: usize) -> Option<SyntheticStep> {
        self.steps.get(cursor).cloned()
    }
}

#[cfg(feature = "synthetic-provider")]
struct CallbackProposal {
    run_seq: i64,
    call_id: String,
    tool: String,
    arguments: Value,
    class: String,
}

#[cfg(feature = "synthetic-provider")]
impl Threads {
    pub(super) async fn drive_external(
        &self,
        thread: &Thread,
        cancelled: &mut watch::Receiver<Option<Principal>>,
    ) -> Result<Ending> {
        if thread.provider != "synthetic" {
            return Err(Error::Conflict(
                "no qualified driver for this provider".into(),
            ));
        }
        if let Some(reason) = thread.execution_block_reason() {
            return Ok(Ending::ExecutionBlocked(reason));
        }
        let program = self
            .inner
            .synthetic
            .as_ref()
            .ok_or_else(|| Error::Conflict("synthetic fixture is not installed".into()))?;
        let Some(run) = self.open_run(thread.id).await? else {
            return Ok(Ending::Nothing);
        };
        if let Some(ending) = self.runtime_gate(thread, cancelled).await? {
            return Ok(ending);
        }
        let started_seq = match run.started_seq {
            Some(seq) => seq,
            None => {
                self.runtime_record(
                    thread,
                    vec![(
                        "turn.started",
                        json!({
                            "provider": "synthetic", "model": thread.model,
                            "context": "synthetic fixture; no model request or measured usage",
                        }),
                    )],
                    None,
                )
                .await?[0]
                    .seq
            }
        };
        // Pin the fixture to the whole thread, including later user turns.
        // A changed installation cannot silently replace its bound program.
        let anchor = self.inner.pool.get().await?.query_opt(
            "SELECT payload FROM thread_events WHERE thread_id = $1 AND kind = 'provider.runtime.started'
              ORDER BY seq LIMIT 1", &[&thread.id],
        ).await?.map(|row| row.get::<_, Value>(0));
        match anchor {
            Some(event) if event["program"].as_str() != Some(program.digest()) => {
                return Ok(Ending::Failed(
                    "synthetic program changed; this run cannot resume".into(),
                ));
            }
            Some(_) => {}
            None => {
                self.runtime_record(thread, vec![("provider.runtime.started", json!({
                    "provider": "synthetic", "program": program.digest(), "run_seq": started_seq,
                }))], None).await?;
            }
        }
        let specs = self.specs_for(thread);
        let mut cursor = 0;
        while let Some(step) = program.next_step(cursor) {
            if let Some(ending) = self.runtime_gate(thread, cancelled).await? {
                return Ok(ending);
            }
            let run = self.runtime_run(thread.id).await?;
            let completed: Vec<_> = run
                .events
                .iter()
                .filter(|e| e.kind == "provider.step.completed")
                .collect();
            if completed.iter().enumerate().any(|(index, event)| {
                event.payload["index"].as_u64() != Some(index as u64)
                    || event.payload["program"].as_str() != Some(program.digest())
                    || event.payload["run_seq"].as_i64() != Some(started_seq)
            }) || completed.len() > program.steps.len()
            {
                return Ok(Ending::Failed("invalid synthetic cursor history".into()));
            }
            if cursor < completed.len() {
                // A crash after committing a failed step must not turn its
                // processed cursor into a successful candidate on recovery.
                if let SyntheticStep::Fail(error) = step {
                    return Ok(Ending::Failed(error));
                }
                cursor += 1;
                continue;
            }
            let started = run.events.iter().any(|event| {
                event.kind == "provider.step.started"
                    && event.payload["index"].as_u64() == Some(cursor as u64)
            });
            let marker =
                json!({"program": program.digest(), "run_seq": started_seq, "index": cursor});
            match step {
                SyntheticStep::HearthCallback { tool, arguments } => {
                    let call_id = format!("synthetic-{started_seq}-{cursor}");
                    if !started {
                        let class = specs
                            .iter()
                            .find(|spec| spec.name == tool)
                            .map_or(tools::Class::Inside, |spec| spec.class);
                        self.runtime_record(thread, vec![
                            ("provider.step.started", marker.clone()),
                            ("assistant.message", json!({
                                "text": "", "provider": "synthetic", "truncated": false,
                                "tool_calls": [{"id": call_id, "name": tool, "arguments": arguments.to_string()}],
                                "execution": "hearth_callback",
                            })),
                        ], Some(CallbackProposal {
                            run_seq: started_seq, call_id: call_id.clone(), tool,
                            arguments, class: class.as_str().into(),
                        })).await?;
                    }
                    if let Some(ending) = self.runtime_gate(thread, cancelled).await? {
                        return Ok(ending);
                    }
                    if let Some(ending) = self
                        .resolve_calls(thread, started_seq, &specs, cancelled)
                        .await?
                    {
                        return Ok(ending);
                    }
                    let state: String = self.inner.pool.get().await?.query_one(
                        "SELECT state FROM thread_tool_calls WHERE thread_id = $1 AND call_id = $2",
                        &[&thread.id, &call_id],
                    ).await?.get(0);
                    if !matches!(state.as_str(), "done" | "failed" | "denied" | "uncertain") {
                        return Ok(Ending::Failed(format!(
                            "Hearth callback did not settle: {state}"
                        )));
                    }
                    // Uncertain is a terminal tool state, but it may not
                    // advance the provider cursor or imply task completion.
                    if state == "uncertain" {
                        return Ok(Ending::Failed("a Hearth callback was interrupted; inspect its effects before continuing".into()));
                    }
                    self.runtime_record(thread, vec![("provider.step.completed", marker)], None)
                        .await?;
                }
                SyntheticStep::Text(text) => {
                    if started {
                        return Ok(Ending::Failed("interrupted synthetic text step".into()));
                    }
                    // The same ephemeral policy as built-in model streaming:
                    // emit before commit, then the committed message replaces
                    // it. A reconnect cannot read a committed message and then
                    // receive a late delta for that same message.
                    self.publish(
                        thread.id,
                        Live::Delta {
                            text: text.clone(),
                            owner: self.run_owner(),
                            after: None,
                        },
                    );
                    self.runtime_record(thread, vec![
                        ("provider.step.started", marker.clone()),
                        ("assistant.message", json!({"provider": "synthetic", "text": text, "truncated": false, "tool_calls": []})),
                        ("provider.step.completed", marker),
                    ], None).await?;
                }
                SyntheticStep::Delay(duration) => {
                    if started {
                        return Ok(Ending::Failed(
                            "synthetic delay was interrupted; it was not replayed".into(),
                        ));
                    }
                    self.runtime_record(
                        thread,
                        vec![("provider.step.started", marker.clone())],
                        None,
                    )
                    .await?;
                    tokio::select! {
                        () = tokio::time::sleep(duration) => {}
                        by = wait_cancelled(cancelled) => return Ok(Ending::Cancelled(by)),
                    }
                    if let Some(ending) = self.runtime_gate(thread, cancelled).await? {
                        return Ok(ending);
                    }
                    self.runtime_record(thread, vec![("provider.step.completed", marker)], None)
                        .await?;
                }
                SyntheticStep::Fail(error) => {
                    self.runtime_record(
                        thread,
                        vec![
                            ("provider.step.started", marker.clone()),
                            ("provider.step.completed", marker),
                        ],
                        None,
                    )
                    .await?;
                    return Ok(Ending::Failed(error));
                }
            }
            cursor += 1;
        }
        if let Some(ending) = self.runtime_gate(thread, cancelled).await? {
            return Ok(ending);
        }
        let run = self.runtime_run(thread.id).await?;
        let verified = if let Some(command) = &thread.verify {
            if run
                .events
                .iter()
                .any(|event| event.kind == "provider.verify.started")
            {
                return Ok(Ending::Failed(
                    "Hearth verification was interrupted; it was not replayed".into(),
                ));
            }
            self.runtime_record(
                thread,
                vec![("provider.verify.started", json!({"command": command}))],
                None,
            )
            .await?;
            match self.verify(thread, command, cancelled).await? {
                Verified::Passed(output) => Some((command.clone(), output)),
                Verified::Failed(exit, output) => {
                    self.runtime_record(
                        thread,
                        vec![(
                            "verify.failed",
                            json!({"command": command, "exit": exit, "output": output}),
                        )],
                        None,
                    )
                    .await?;
                    return Ok(Ending::Failed(
                        "the synthetic candidate failed Hearth verification".into(),
                    ));
                }
                Verified::Drifted(why) => return Ok(Ending::Failed(why)),
                Verified::ReconciliationRequired(output) => {
                    self.runtime_record(
                        thread,
                        vec![(
                            "verify.failed",
                            json!({
                                "command": command, "exit": null, "output": output,
                                "reconciliation_required": true,
                            }),
                        )],
                        None,
                    )
                    .await?;
                    return Ok(Ending::Failed(RECONCILIATION.into()));
                }
                Verified::Cancelled(by) => return Ok(Ending::Cancelled(by)),
                Verified::AccessLost(why) => return Ok(Ending::AccessLost(why)),
            }
        } else {
            None
        };
        if let Some(ending) = self.runtime_gate(thread, cancelled).await? {
            return Ok(ending);
        }
        self.snapshot_after_run(thread, started_seq, cancelled)
            .await;
        self.complete(thread, &run, None, verified).await
    }

    async fn runtime_run(&self, id: Uuid) -> Result<OpenRun> {
        self.open_run(id)
            .await?
            .ok_or_else(|| Error::Conflict("the external run ended".into()))
    }

    /// Fail closed between every bounded fixture step. Real guest processes need
    /// the separate supervised lease/epoch contract before they can be enabled.
    async fn runtime_gate(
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
        let client = self.inner.pool.get().await?;
        self.runtime_lease(&**client, thread.id).await?;
        drop(client);
        let access = self
            .inner
            .access
            .get()
            .and_then(Weak::upgrade)
            .ok_or_else(|| Error::Internal("the thread service has no machine access".into()))?;
        let (team, machine) = match self.names(thread).await {
            Ok(names) => names,
            Err(Error::NotFound(why)) => return Ok(Some(Ending::AccessLost(why))),
            Err(error) => return Err(error),
        };
        match access
            .allowed(&thread.starter(), &team, &machine, Action::CreateThread)
            .await
        {
            Ok(()) => {}
            Err(Error::Denied(why) | Error::NotFound(why)) => {
                return Ok(Some(Ending::AccessLost(why)));
            }
            Err(error) => return Err(error),
        }
        if let Some(by) = cancelled.borrow().clone() {
            return Ok(Some(Ending::Cancelled(Some(by))));
        }
        Ok(None)
    }

    async fn runtime_lease(&self, client: &impl GenericClient, id: Uuid) -> Result<()> {
        let owns: bool = client.query_one(
            "SELECT coalesce(state = 'running' AND lease_owner = $2 AND lease_expires_at > clock_timestamp(), false)
               FROM threads WHERE id = $1", &[&id, &self.run_owner()],
        ).await?.get(0);
        if !owns {
            return Err(Error::Conflict("this external run lost its lease".into()));
        }
        Ok(())
    }

    /// Cursor advancement and its corresponding durable output/proposal commit
    /// together. Durable event publication follows commit; replay reads this journal.
    async fn runtime_record(
        &self,
        thread: &Thread,
        events: Vec<(&str, Value)>,
        callback: Option<CallbackProposal>,
    ) -> Result<Vec<StoredEvent>> {
        let mut client = self.inner.pool.get().await?;
        let tx = client.transaction().await?;
        lock(&*tx, thread.id).await?;
        self.runtime_lease(&*tx, thread.id).await?;
        let mut published = Vec::new();
        for (kind, payload) in events {
            published.push(insert_event(&*tx, thread.id, &Principal::System, kind, payload).await?);
        }
        if let Some(callback) = callback {
            let reply_seq = published
                .iter()
                .find(|event| event.kind == "assistant.message")
                .ok_or_else(|| Error::Internal("callback proposal has no assistant event".into()))?
                .seq;
            tx.execute(
                "INSERT INTO thread_tool_calls (thread_id, call_id, run_seq, reply_seq, position, tool, arguments, class)
                 VALUES ($1, $2, $3, $4, 0, $5, $6, $7)",
                &[&thread.id, &callback.call_id, &callback.run_seq, &reply_seq, &callback.tool, &callback.arguments, &callback.class],
            ).await?;
        }
        tx.commit().await?;
        for event in &published {
            self.publish(thread.id, Live::Event(event.clone()));
        }
        Ok(published)
    }
}
