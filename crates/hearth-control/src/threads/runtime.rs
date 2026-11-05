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
    /// Experimental script exercised through the real Hearth tool lifecycle.
    Script {
        source: String,
        fuel: u64,
    },
    /// A script modeled as an exec parent with journaled child calls.
    NestedScript {
        source: String,
        fuel: u64,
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
                SyntheticStep::Script { source, fuel } => {
                    hearth_script_experiment::parse(source)
                        .map_err(|error| Error::Invalid(format!("script: {error}")))?;
                    if *fuel == 0 || *fuel > 1_000_000 {
                        return Err(Error::Invalid("script fuel must be 1..=1000000".into()));
                    }
                    json!({"script": source, "fuel": fuel})
                }
                SyntheticStep::NestedScript { source, fuel } => {
                    hearth_script_experiment::parse(source)
                        .map_err(|error| Error::Invalid(format!("script: {error}")))?;
                    if *fuel == 0 || *fuel > 1_000_000 {
                        return Err(Error::Invalid("script fuel must be 1..=1000000".into()));
                    }
                    json!({"nested_script": source, "fuel": fuel})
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

    /// Store used only by the synthetic script fixture, not production guests.
    #[cfg(feature = "synthetic-provider")]
    pub fn with_synthetic_script_store(
        self,
        store: hearth_script_experiment::store::Store,
    ) -> Self {
        self.configure(|inner| {
            inner.synthetic_script_store = Some(store);
            inner.synthetic_host_script_store = false;
        })
    }

    /// Exercise the host-backed store only through the synthetic fixture.
    #[cfg(feature = "synthetic-provider")]
    pub fn with_synthetic_host_script_store(self) -> Self {
        self.configure(|inner| {
            inner.synthetic_script_store = None;
            inner.synthetic_host_script_store = true;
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
    kind: ProposalKind,
}

#[cfg(feature = "synthetic-provider")]
enum ProposalKind {
    Callback,
    Parent,
}

#[cfg(feature = "synthetic-provider")]
struct ScriptStep<'a> {
    run_seq: i64,
    cursor: usize,
    marker: &'a Value,
    started: bool,
    source: &'a str,
    fuel: u64,
    parent: Option<&'a str>,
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
                SyntheticStep::Script { source, fuel } => {
                    let script = ScriptStep {
                        run_seq: started_seq,
                        cursor,
                        marker: &marker,
                        started,
                        source: &source,
                        fuel,
                        parent: None,
                    };
                    if let Some(ending) = self
                        .drive_script_fixture(thread, script, &specs, cancelled)
                        .await?
                    {
                        return Ok(ending);
                    }
                }
                SyntheticStep::NestedScript { source, fuel } => {
                    let parent = format!("script-parent-{started_seq}-{cursor}");
                    if !started {
                        let arguments = json!({"source": source, "fuel": fuel});
                        self.runtime_record(thread, vec![
                            ("provider.step.started", marker.clone()),
                            ("assistant.message", json!({"text":"", "provider":"synthetic", "truncated":false,
                                "tool_calls":[{"id":parent, "name":"exec", "arguments":arguments.to_string()}]})),
                            ("tool.started", json!({"call_id":parent, "tool":"exec", "arguments":arguments, "replay":"never"})),
                        ], Some(CallbackProposal { run_seq: started_seq, call_id: parent.clone(),
                            tool: "exec".into(), arguments, class: "inside".into(), kind: ProposalKind::Parent })).await?;
                    }
                    let script = ScriptStep {
                        run_seq: started_seq,
                        cursor,
                        marker: &marker,
                        started: true,
                        source: &source,
                        fuel,
                        parent: Some(&parent),
                    };
                    let driven = match self
                        .drive_script_fixture(thread, script, &specs, cancelled)
                        .await
                    {
                        Ok(ending) => ending,
                        Err(error) => Some(
                            self.runtime_script_error(thread, &parent, started_seq, error)
                                .await?,
                        ),
                    };
                    if let Some(ending) = driven {
                        if !matches!(ending, Ending::WaitingApproval) {
                            let (state, message) = match &ending {
                                Ending::Cancelled(_) | Ending::CancelledWaiting(_) => {
                                    ("cancelled", "script was cancelled".to_owned())
                                }
                                Ending::Failed(reason) if reason == RECONCILIATION => {
                                    ("uncertain", reason.clone())
                                }
                                Ending::Failed(reason) | Ending::AccessLost(reason) => {
                                    ("failed", reason.clone())
                                }
                                _ => ("failed", format!("script stopped: {}", ending.label())),
                            };
                            self.runtime_end_script_parent(
                                thread,
                                &parent,
                                started_seq,
                                state,
                                &message,
                                None,
                            )
                            .await?;
                        }
                        return Ok(ending);
                    }
                }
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
                            arguments, class: class.as_str().into(), kind: ProposalKind::Callback,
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

    /// Fixture-only adapter: resume a journal-referenced snapshot after an
    /// approval or restart. The production guest runner remains separate.
    async fn drive_script_fixture(
        &self,
        thread: &Thread,
        step: ScriptStep<'_>,
        specs: &[Spec],
        cancelled: &mut watch::Receiver<Option<Principal>>,
    ) -> Result<Option<Ending>> {
        use hearth_script_experiment::{
            Machine, Stop, parse,
            protocol::{decode_digest, hex},
        };

        let store = self.inner.synthetic_script_store.clone();
        let host = if self.inner.synthetic_host_script_store {
            let access = self
                .inner
                .access
                .get()
                .and_then(Weak::upgrade)
                .ok_or_else(|| {
                    Error::Internal("the thread service has no machine access".into())
                })?;
            let (team, machine) = self.names(thread).await?;
            Some((access, team, machine))
        } else {
            None
        };
        if store.is_none() && host.is_none() {
            return Err(Error::Conflict(
                "synthetic script snapshot store is not configured".into(),
            ));
        }
        if let Some(parent) = step.parent {
            let state = self.inner.pool.get().await?.query_opt(
                "SELECT state FROM thread_tool_calls WHERE thread_id=$1 AND call_id=$2 AND run_seq=$3 AND tool='exec'",
                &[&thread.id, &parent, &step.run_seq],
            ).await?.map(|row| row.get::<_, String>(0));
            if state.as_deref() != Some("running") {
                return Ok(Some(Ending::Failed("script parent is not running".into())));
            }
        }
        let recovered = if let Some(parent) = step.parent {
            Some((
                parent,
                self.recover_script_child(thread, parent, step.run_seq)
                    .await?,
            ))
        } else {
            None
        };
        let recorded = if step.parent.is_none() {
            self.inner.pool.get().await?.query_opt(
                "SELECT payload FROM thread_events WHERE thread_id=$1 AND kind='script.snapshot.published'
                  AND payload->>'run_seq'=$2 AND payload->>'index'=$3 ORDER BY seq DESC LIMIT 1",
                &[&thread.id, &step.run_seq.to_string(), &step.cursor.to_string()],
            ).await?.map(|row| row.get::<_, Value>(0))
        } else {
            None
        };
        let (mut machine, mut expected_call, mut committed_result) =
            if let Some((parent, recovered)) = recovered {
                match recovered {
                    Some(child) => {
                        let machine = Machine::restore(&child.snapshot, &child.sha256)
                            .map_err(|error| Error::Invalid(format!("script snapshot: {error}")))?;
                        let result = match child.state {
                            super::script_journal::ScriptChildState::Done(result) => Some(result),
                            _ => None,
                        };
                        (machine, Some((child.call_id, Some(child.call.id))), result)
                    }
                    None => {
                        let program = parse(step.source)
                            .map_err(|error| Error::Invalid(format!("script: {error}")))?;
                        let mut machine = Machine::new(program, step.fuel);
                        machine
                            .bind_cell(super::script_journal::cell_id(thread.id, parent))
                            .map_err(|error| Error::Invalid(format!("script cell: {error}")))?;
                        (machine, None, None)
                    }
                }
            } else if let Some(recorded) = recorded {
                if !step.started {
                    return Ok(Some(Ending::Failed(
                        "script snapshot has no started step".into(),
                    )));
                }
                let Some(hash) = recorded["sha256"].as_str() else {
                    return Ok(Some(Ending::Failed(
                        "script snapshot digest is missing".into(),
                    )));
                };
                if recorded["store_key"].as_str() != Some(hash) {
                    return Ok(Some(Ending::Failed(
                        "script snapshot key does not match its digest".into(),
                    )));
                }
                let Some(call_id) = recorded["call_id"].as_str() else {
                    return Ok(Some(Ending::Failed(
                        "script snapshot call identity is missing".into(),
                    )));
                };
                let digest = decode_digest(hash).map_err(Error::Invalid)?;
                let loaded = if let Some((access, team, machine)) = &host {
                    let host_id = recorded["host"]
                        .as_str()
                        .and_then(|id| Uuid::parse_str(id).ok());
                    let size = recorded["bytes"].as_u64();
                    let (Some(host_id), Some(size)) = (host_id, size) else {
                        return Ok(Some(Ending::Failed(
                            "script snapshot host reference is invalid".into(),
                        )));
                    };
                    let reference = crate::hostrpc::script_snapshot::SnapshotReference {
                        host: host_id,
                        sha256: hash.to_owned(),
                        bytes: size,
                    };
                    access
                        .load_script_snapshot(&thread.starter(), team, machine, &reference)
                        .await
                } else {
                    let reader = store.clone().expect("configured local store");
                    tokio::task::spawn_blocking(move || reader.read(&digest))
                        .await
                        .map_err(|error| Error::Internal(format!("snapshot reader: {error}")))?
                        .map_err(|error| Error::Internal(error.to_string()))
                };
                let bytes = match loaded {
                    Ok(bytes) => bytes,
                    Err(error) => {
                        return Ok(Some(Ending::Failed(format!(
                            "script snapshot unavailable: {error}"
                        ))));
                    }
                };
                let machine = Machine::restore(&bytes, &digest)
                    .map_err(|error| Error::Invalid(format!("script snapshot: {error}")))?;
                (
                    machine,
                    Some((call_id.to_owned(), recorded["invocation"].as_u64())),
                    None,
                )
            } else {
                let program = parse(step.source)
                    .map_err(|error| Error::Invalid(format!("script: {error}")))?;
                (Machine::new(program, step.fuel), None, None)
            };
        if !step.started {
            self.runtime_record(
                thread,
                vec![("provider.step.started", step.marker.clone())],
                None,
            )
            .await?;
        }
        loop {
            if let Some(ending) = self.runtime_gate(thread, cancelled).await? {
                return Ok(Some(ending));
            }
            match machine.run() {
                Ok(Stop::Call(call)) => {
                    if step.parent.is_some() && call.name == "exec" {
                        return Ok(Some(Ending::Failed("nested exec is not supported".into())));
                    }
                    let Some(spec) = specs.iter().find(|spec| spec.name == call.name) else {
                        return Ok(Some(Ending::Failed(format!(
                            "script requested unknown tool {}",
                            call.name
                        ))));
                    };
                    let [arguments] = call.arguments.as_slice() else {
                        return Ok(Some(Ending::Failed(
                            "script tool calls require one object argument".into(),
                        )));
                    };
                    if !arguments.is_object() {
                        return Ok(Some(Ending::Failed(
                            "script tool calls require one object argument".into(),
                        )));
                    }
                    let call_id = match step.parent {
                        Some(parent) => super::script_journal::child_id(parent, call.id),
                        None => format!("script-{}-{}-{}", step.run_seq, step.cursor, call.id),
                    };
                    let restored_call = expected_call.take();
                    if let Some((expected, invocation)) = &restored_call
                        && (expected != &call_id
                            || (step.parent.is_some() && *invocation != Some(call.id)))
                    {
                        return Ok(Some(Ending::Failed(
                            "script snapshot does not match its journaled call".into(),
                        )));
                    }
                    let existing = self.inner.pool.get().await?.query_opt(
                        "SELECT tool, arguments FROM thread_tool_calls WHERE thread_id = $1 AND call_id = $2",
                        &[&thread.id, &call_id],
                    ).await?;
                    if let Some(row) = existing {
                        if restored_call.is_none() {
                            return Ok(Some(Ending::Failed(
                                "journaled script call has no snapshot".into(),
                            )));
                        }
                        if row.get::<_, String>(0) != call.name
                            || row.get::<_, Value>(1) != *arguments
                        {
                            return Ok(Some(Ending::Failed(
                                "script call differs from its journaled proposal".into(),
                            )));
                        }
                    } else {
                        if restored_call.is_some() {
                            return Ok(Some(Ending::Failed(
                                "script snapshot has no journaled call".into(),
                            )));
                        }
                        let snapshot = machine.snapshot().map_err(|error| {
                            Error::Internal(format!("script snapshot: {error}"))
                        })?;
                        if let Some(parent) = step.parent {
                            let id = self
                                .journal_script_child(
                                    thread,
                                    super::script_journal::ScriptChild {
                                        parent,
                                        run_seq: step.run_seq,
                                        step_index: Some(step.cursor as u64),
                                        call: &call,
                                        snapshot: &snapshot.bytes,
                                    },
                                )
                                .await?;
                            if id != call_id {
                                return Err(Error::Internal(
                                    "script child identity changed".into(),
                                ));
                            }
                        } else {
                            let hash = hex(&snapshot.sha256);
                            let bytes = snapshot.bytes.len();
                            let reservation = if host.is_some() {
                                let label = format!("synthetic-step-{}", step.cursor);
                                Some(
                                    self.reserve_script_publication(
                                        thread,
                                        super::script_journal::PublicationOrigin::Synthetic(&label),
                                        step.run_seq,
                                        call.id,
                                        &hash,
                                    )
                                    .await?,
                                )
                            } else {
                                None
                            };
                            let stored = if let Some((access, team, machine)) = &host {
                                access
                                    .publish_script_snapshot(
                                        &thread.starter(),
                                        team,
                                        machine,
                                        &snapshot.bytes,
                                    )
                                    .await
                                    .map(Some)
                            } else {
                                let writer = store.clone().expect("configured local store");
                                tokio::task::spawn_blocking(move || writer.put(&snapshot))
                                    .await
                                    .map_err(|error| {
                                        Error::Internal(format!("snapshot writer: {error}"))
                                    })?
                                    .map(|()| None)
                                    .map_err(|error| Error::Internal(error.to_string()))
                            };
                            let reference = match stored {
                                Ok(reference) => reference,
                                Err(error) => {
                                    if let Some(reservation) = &reservation {
                                        self.discard_script_publication(reservation.id).await;
                                    }
                                    return Ok(Some(Ending::Failed(format!(
                                        "script snapshot could not be saved: {error}"
                                    ))));
                                }
                            };
                            if reference.as_ref().is_some_and(|reference| {
                                reference.sha256 != hash
                                    || reference.bytes != bytes as u64
                                    || reservation
                                        .as_ref()
                                        .is_none_or(|reserved| reference.host != reserved.host)
                            }) {
                                if let Some(reservation) = &reservation {
                                    self.discard_script_publication(reservation.id).await;
                                }
                                return Ok(Some(Ending::Failed(
                                    "script snapshot publication differs from its bytes".into(),
                                )));
                            }
                            let recorded = self.runtime_record_reserved(thread, vec![("script.snapshot.published", json!({
                            "run_seq": step.run_seq, "index": step.cursor, "call_id": call_id,
                            "store_key": hash, "sha256": hash, "bytes": bytes,
                            "host": reference.map(|reference| reference.host),
                            "parent_call_id": step.parent, "invocation":call.id,
                            "snapshot_version":hearth_script_experiment::SNAPSHOT_VERSION,
                            "machine_id":thread.machine_id,
                        })), ("assistant.message", json!({"text":"", "provider":"synthetic", "truncated":false,
                            "tool_calls":[{"id":call_id, "name":call.name, "arguments":arguments.to_string()}], "execution":"script_fixture"}))], Some(CallbackProposal {
                            run_seq: step.run_seq, call_id: call_id.clone(), tool: call.name.clone(),
                            arguments: arguments.clone(), class: spec.class.as_str().into(), kind: ProposalKind::Callback,
                        }), reservation.as_ref().map(|reservation| reservation.id)).await;
                            if let Err(error) = recorded {
                                if let Some(reservation) = &reservation {
                                    self.discard_script_publication(reservation.id).await;
                                }
                                return Err(error);
                            }
                        }
                    }
                    if let Some(ending) = self
                        .resolve_child_call(thread, step.run_seq, &call_id, specs, cancelled)
                        .await?
                    {
                        return Ok(Some(ending));
                    }
                    if let Some(result) = committed_result.take() {
                        machine
                            .resolve(call.id, result)
                            .map_err(|error| Error::Internal(format!("script resume: {error}")))?;
                        continue;
                    }
                    let row = self
                        .inner
                        .pool
                        .get()
                        .await?
                        .query_one(
                            "SELECT c.state, e.payload FROM thread_tool_calls c LEFT JOIN LATERAL
                         (SELECT payload FROM thread_events WHERE thread_id = c.thread_id
                           AND kind = 'tool.result' AND payload->>'call_id' = c.call_id
                          ORDER BY seq DESC LIMIT 1) e ON true
                         WHERE c.thread_id = $1 AND c.call_id = $2",
                            &[&thread.id, &call_id],
                        )
                        .await?;
                    let state: String = row.get(0);
                    let payload: Option<Value> = row.get(1);
                    if state != "done" {
                        return Ok(Some(Ending::Failed(format!(
                            "script tool call ended as {state}; it was not replayed"
                        ))));
                    }
                    let Some(payload) = payload else {
                        return Ok(Some(Ending::Failed(
                            "script tool result is missing from the journal".into(),
                        )));
                    };
                    if payload["is_error"].as_bool() != Some(false)
                        || payload["reconciliation_required"].as_bool() == Some(true)
                    {
                        return Ok(Some(Ending::Failed(
                            "script tool result requires attention".into(),
                        )));
                    }
                    let Some(output) = payload["output"].as_str() else {
                        return Ok(Some(Ending::Failed(
                            "script tool result has no output".into(),
                        )));
                    };
                    let result = serde_json::from_str(output)
                        .unwrap_or_else(|_| Value::String(output.into()));
                    machine
                        .resolve(call.id, result)
                        .map_err(|error| Error::Internal(format!("script resume: {error}")))?;
                }
                Ok(Stop::Done(value)) => {
                    if let Some(parent) = step.parent {
                        self.runtime_end_script_parent(
                            thread,
                            parent,
                            step.run_seq,
                            "done",
                            &value.to_string(),
                            Some(step.marker),
                        )
                        .await?;
                        return Ok(None);
                    }
                    self.runtime_record(thread, vec![
                        ("assistant.message", json!({"provider": "synthetic", "text": value.to_string(), "truncated": false, "tool_calls": []})),
                        ("provider.step.completed", step.marker.clone()),
                    ], None).await?;
                    return Ok(None);
                }
                Ok(Stop::FuelExhausted) => {
                    return Ok(Some(Ending::Failed("script fuel exhausted".into())));
                }
                Err(error) => return Ok(Some(Ending::Failed(format!("script: {error}")))),
            }
        }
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
        self.runtime_lease(&*client, thread.id).await?;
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
        self.runtime_record_reserved(thread, events, callback, None)
            .await
    }

    async fn runtime_record_reserved(
        &self,
        thread: &Thread,
        events: Vec<(&str, Value)>,
        callback: Option<CallbackProposal>,
        reservation: Option<Uuid>,
    ) -> Result<Vec<StoredEvent>> {
        let mut client = self.inner.pool.get().await?;
        let tx = client.transaction().await?;
        lock(&tx, thread.id).await?;
        self.runtime_lease(&tx, thread.id).await?;
        let mut published = Vec::new();
        for (kind, payload) in events {
            published.push(insert_event(&tx, thread.id, &Principal::System, kind, payload).await?);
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
            if matches!(callback.kind, ProposalKind::Parent) {
                tx.execute("UPDATE thread_tool_calls SET state='running', started_at=clock_timestamp() WHERE thread_id=$1 AND call_id=$2",
                    &[&thread.id, &callback.call_id]).await?;
            }
        }
        if let Some(id) = reservation {
            let removed = tx
                .execute(
                    "DELETE FROM script_snapshot_publications WHERE id=$1 AND thread_id=$2",
                    &[&id, &thread.id],
                )
                .await?;
            if removed != 1 {
                return Err(Error::Conflict(
                    "script snapshot publication reservation is missing".into(),
                ));
            }
        }
        tx.commit().await?;
        for event in &published {
            self.publish(thread.id, Live::Event(event.clone()));
        }
        Ok(published)
    }

    /// End the parent and publish its result and completed cursor together.
    async fn runtime_end_script_parent(
        &self,
        thread: &Thread,
        parent: &str,
        run_seq: i64,
        state: &str,
        output: &str,
        completed: Option<&Value>,
    ) -> Result<()> {
        let mut client = self.inner.pool.get().await?;
        let tx = client.transaction().await?;
        lock(&tx, thread.id).await?;
        self.runtime_lease(&tx, thread.id).await?;
        let changed = tx
            .execute(
                "UPDATE thread_tool_calls SET state=$4, finished_at=clock_timestamp()
            WHERE thread_id=$1 AND call_id=$2 AND run_seq=$3 AND tool='exec' AND state='running'",
                &[&thread.id, &parent, &run_seq, &state],
            )
            .await?;
        if changed != 1 {
            return Err(Error::Conflict("script parent is no longer running".into()));
        }
        let mut events = vec![
            insert_event(
                &tx,
                thread.id,
                &Principal::System,
                "tool.result",
                json!({
                    "call_id":parent, "tool":"exec", "state":state, "is_error":state != "done",
                    "output":output, "reconciliation_required":state == "uncertain",
                }),
            )
            .await?,
        ];
        if let Some(marker) = completed {
            events.push(insert_event(&tx, thread.id, &Principal::System, "assistant.message",
                json!({"provider":"synthetic", "text":output, "truncated":false, "tool_calls":[]})).await?);
            events.push(
                insert_event(
                    &tx,
                    thread.id,
                    &Principal::System,
                    "provider.step.completed",
                    marker.clone(),
                )
                .await?,
            );
        }
        tx.commit().await?;
        for event in events {
            self.publish(thread.id, Live::Event(event));
        }
        Ok(())
    }

    /// An error after dispatch may have followed an external effect.
    async fn runtime_script_error(
        &self,
        thread: &Thread,
        parent: &str,
        run_seq: i64,
        error: Error,
    ) -> Result<Ending> {
        let child = self.inner.pool.get().await?.query_opt(
            "SELECT c.call_id, c.tool FROM thread_events e JOIN thread_tool_calls c
               ON c.thread_id=e.thread_id AND c.call_id=e.payload->>'call_id'
              WHERE e.thread_id=$1 AND e.kind='script.child.proposed' AND e.payload->>'parent_call_id'=$2
                AND c.run_seq=$3 AND c.state='running' ORDER BY e.seq DESC LIMIT 1",
            &[&thread.id, &parent, &run_seq],
        ).await?;
        if let Some(child) = child {
            let call: String = child.get(0);
            let tool: String = child.get(1);
            self.call_result(
                thread,
                &call,
                &tool,
                "uncertain",
                &Outcome::uncertain(
                    "The script child was interrupted; its effect requires reconciliation.",
                ),
            )
            .await?;
            Ok(Ending::Failed(RECONCILIATION.into()))
        } else {
            Ok(Ending::Failed(format!("script supervisor failed: {error}")))
        }
    }
}
