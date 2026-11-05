//! A run: the loop of model calls and tool calls until an answer, and how
//! it ends (answer, memory and release in one transaction).

use std::collections::HashSet;

use hearth_agent_transport::{FILTERED_RESPONSE_MARKER, OutputStop};

use super::*;

impl Threads {
    pub(super) async fn drive(
        &self,
        id: Uuid,
        cancelled: &mut watch::Receiver<Option<Principal>>,
    ) -> Result<Ending> {
        if !self.inner.models.evaluation_grants_required() {
            return self.drive_scoped(id, cancelled).await;
        }
        // Task-local funding is explicit: spawned background jobs establish
        // their own scope rather than inheriting another person's authority.
        let thread = self.thread(id).await?;
        if self.inner.models.evaluation_grants_required() && thread.provider != "builtin" {
            return Err(Error::Denied(
                "evaluation-only execution requires the funded built-in provider".into(),
            ));
        }
        crate::models::with_evaluation_scope(
            self.evaluation_scope(&thread, crate::evaluation_funding::Purpose::Turn),
            self.drive_scoped(id, cancelled),
        )
        .await
    }

    async fn drive_scoped(
        &self,
        id: Uuid,
        cancelled: &mut watch::Receiver<Option<Principal>>,
    ) -> Result<Ending> {
        let thread = self.thread(id).await?;
        self.checked_binding(&thread)?;
        // A person's command runs the same way whatever the provider.
        if let Some(run) = self.open_run(id).await?
            && run.kind == "user.command"
        {
            return self.drive_command(&thread, &run, cancelled).await;
        }
        if matches!(thread.provider.as_str(), "codex" | "claude_agent") {
            return self.drive_native(&thread, cancelled).await;
        }
        if thread.provider != "builtin" {
            return self.drive_external(&thread, cancelled).await;
        }
        if let Some(reason) = thread.execution_block_reason() {
            return Ok(Ending::ExecutionBlocked(reason));
        }
        let Some(mut run) = self.open_run(id).await? else {
            return Ok(Ending::Nothing);
        };
        // A summary cut short before the turn started leaves its uncertainty
        // after the person's message, outside the run's own events.
        let uncertain = match run.started_seq {
            Some(_) => run
                .events
                .iter()
                .any(|event| event.payload["reconciliation_required"] == true),
            None => self
                .inner
                .pool
                .get()
                .await?
                .query_one(
                    "SELECT EXISTS (SELECT 1 FROM thread_events WHERE thread_id=$1 AND seq>$2 AND payload->>'reconciliation_required'='true')",
                    &[&id, &run.message_seq],
                )
                .await?
                .get(0),
        };
        if uncertain {
            return Ok(Ending::Failed(RECONCILIATION.into()));
        }
        let user = thread.started_by;
        let model = self.inner.models.get(&thread.model).ok_or_else(|| {
            Error::Invalid(format!("model {} is no longer configured", thread.model))
        })?;
        let mut tree = {
            let client = self.inner.pool.get().await?;
            memory::load(&*client, id, self.inner.limits).await?
        };
        let started_seq = match run.started_seq {
            Some(seq) => seq,
            None => {
                if self.budget_spent(id).await? {
                    return Ok(Ending::BudgetStopped);
                }
                if let Some(ending) = self.summarize(&thread, user, &mut tree, cancelled).await? {
                    return Ok(ending);
                }
                // A23: private provider state only matters inside its run.
                self.clear_provider_state(id).await?;
                let view = render(&tree)?;
                self.append(
                    id,
                    &Principal::System,
                    "turn.started",
                    json!({
                        "model": thread.model,
                        "memory_messages": tree.len(),
                        "view_lines": tree.view().len(),
                        "view_bytes": view.len(),
                        "view_sha256": hex(&Sha256::digest(view.as_bytes())),
                        "view_parts": memory::parts_to_json(tree.view()),
                    }),
                )
                .await?
                .seq
            }
        };
        // Before the first model call, so a restore returns the disk to the
        // start of this turn. A subagent's disk is its parent's, checkpointed
        // at the parent's turn; a fleet worker runs elsewhere.
        if run.started_seq.is_none()
            && self.keeps_checkpoints()
            && thread.parent_thread_id.is_none()
            && self.fleet_command(id).await?.is_none()
        {
            self.checkpoint_turn(CheckpointTurn::Builtin {
                thread: id,
                turn: started_seq,
            })
            .await;
        }
        // Each step below reads only the events written since the step
        // before it (`catch_up`).
        run.started_seq = Some(started_seq);
        // The memory does not change during a run, so this is the view the
        // run started with, byte for byte.
        let (view, view_blocks) = render_blocks(&tree)?;
        let specs = self.specs_for(&thread);
        let definitions = tools::definitions(&specs);
        // Failed model calls in a row that were safe to retry.
        let mut retries = 0u32;
        loop {
            let client = self.inner.pool.get().await?;
            if let Some(by) = requested_cancel(&*client, id)
                .await?
                .or_else(|| cancelled.borrow().clone())
            {
                return Ok(Ending::Cancelled(Some(by)));
            }
            drop(client);
            if let Some(ending) = self
                .resolve_calls(&thread, started_seq, &specs, cancelled)
                .await?
            {
                return Ok(ending);
            }
            self.catch_up(id, &mut run).await?;
            let last = run.events.iter().rev().find(|e| {
                matches!(
                    e.kind.as_str(),
                    "assistant.message" | "verify.failed" | "tool.result"
                )
            });
            if let Some(last) = last
                && last.kind == "assistant.message"
                && reply_calls(&last.payload).is_empty()
            {
                // Recovered after journaling an empty cut-off or filtered reply.
                let empty = last.payload["text"]
                    .as_str()
                    .is_none_or(|t| t.trim().is_empty());
                if empty && last.payload["truncated"] == true {
                    return Ok(Ending::Failed(CUT_OFF_EMPTY.into()));
                }
                if empty && last.payload["filtered"] == true {
                    return Ok(Ending::Failed(FILTERED_EMPTY.into()));
                }
                // The model answered; the thread's verify command decides.
                let Some(command) = thread.verify.clone() else {
                    self.snapshot_after_run(&thread, started_seq, cancelled)
                        .await;
                    return self.complete(&thread, &run, None, None).await;
                };
                let outcome = self.verify(&thread, &command, cancelled).await?;
                match outcome {
                    Verified::Passed(output) => {
                        self.snapshot_after_run(&thread, started_seq, cancelled)
                            .await;
                        return self
                            .complete(&thread, &run, None, Some((command, output)))
                            .await;
                    }
                    Verified::Failed(exit, output) => {
                        let failures = run
                            .events
                            .iter()
                            .filter(|e| e.kind == "verify.failed")
                            .count();
                        self.append(
                            id,
                            &Principal::System,
                            "verify.failed",
                            json!({"command": command, "exit": exit, "output": output}),
                        )
                        .await?;
                        if failures + 1 >= VERIFY_ATTEMPTS {
                            return Ok(Ending::Failed(format!(
                                "`{command}` still failed after {VERIFY_ATTEMPTS} tries"
                            )));
                        }
                        continue;
                    }
                    Verified::Drifted(why) => return Ok(Ending::Failed(why)),
                    Verified::ReconciliationRequired(output) => {
                        self.append(
                            id,
                            &Principal::System,
                            "verify.failed",
                            json!({
                                "command": command, "exit": null, "output": output,
                                "reconciliation_required": true,
                            }),
                        )
                        .await?;
                        return Ok(Ending::Failed(RECONCILIATION.into()));
                    }
                    Verified::Cancelled(by) => return Ok(Ending::Cancelled(by)),
                    Verified::AccessLost(why) => return Ok(Ending::AccessLost(why)),
                }
            }
            let steps = run
                .events
                .iter()
                .filter(|e| e.kind == "assistant.message")
                .count();
            if steps >= MAX_STEPS {
                return Ok(Ending::Failed(format!(
                    "the run used its {MAX_STEPS} model calls"
                )));
            }
            if self.budget_spent(id).await? {
                return Ok(Ending::BudgetStopped);
            }
            let state = self.provider_state(id, started_seq).await?;
            let progress = self.progress_context(id, None).await?;
            let messages = request_messages(
                &thread,
                &view,
                view_blocks.clone(),
                &run.text,
                &run.events,
                &state,
                progress,
            );
            // Admission: the request must fit the model's window, and its
            // likely size the budget.
            let estimate = telemetry::request_estimate(&messages, &definitions)?;
            if let Some(why) = window_refusal(&model, estimate).await {
                self.friction_now(
                    &thread,
                    None,
                    &Friction {
                        kind: "context_window",
                        category: "model",
                        summary: "a request did not fit the model's context window".into(),
                        detail: why.clone(),
                    },
                )
                .await;
                return Ok(Ending::Failed(why));
            }
            let next = self.likely_prompt(id, estimate).await?;
            if self.budget_refuses(id, next).await? {
                return Ok(Ending::BudgetStopped);
            }
            let call = self
                .ledger_start(&thread, user, "turn", &thread.model)
                .await?;
            let publisher = self.clone();
            let delta_owner = self.run_owner();
            let mut on_delta = move |delta: &str| {
                publisher.publish(
                    id,
                    Live::Delta {
                        text: delta.to_owned(),
                        owner: delta_owner.clone(),
                        after: None,
                    },
                );
            };
            let key = format!("thread-{id}:{call}");
            self.record_context(&thread, call, &model, &messages, &definitions, view.len())
                .await?;
            let reply = tokio::select! {
                reply = model.converse(messages, definitions.clone(), &key, &mut on_delta) => reply,
                by = wait_cancelled(cancelled) => {
                    self.ledger_finish(call, ledger::Outcome::Cancelled, None, None).await?;
                    return Ok(Ending::Cancelled(by));
                }
            };
            let reply = match reply {
                Ok(reply) => {
                    retries = 0;
                    reply
                }
                Err(error) => {
                    self.ledger_finish(call, ledger::Outcome::Error, None, Some(&error.message))
                        .await?;
                    // Nothing it returned was used, so a failure the provider
                    // may get past is asked again, after a pause.
                    if error.retryable && retries < MODEL_RETRIES {
                        retries += 1;
                        let wait = error
                            .server_delay
                            .unwrap_or(RETRY_BASE * 2u32.pow(retries - 1))
                            .min(RETRY_LONGEST);
                        self.append_run_event(
                            id,
                            "model.retry",
                            json!({
                                "model_call": call, "retry": retries,
                                "error": tools::cut(&error.message, 1500),
                                "wait_ms": wait.as_millis() as u64,
                            }),
                        )
                        .await?;
                        tokio::select! {
                            _ = tokio::time::sleep(wait) => continue,
                            by = wait_cancelled(cancelled) => return Ok(Ending::Cancelled(by)),
                        }
                    }
                    self.friction_now(
                        &thread,
                        None,
                        &Friction {
                            kind: "model_error",
                            category: "model",
                            summary: "a model call failed".into(),
                            detail: tools::cut(&error.message, 1500),
                        },
                    )
                    .await;
                    let tries = if retries > 0 {
                        format!(" after {} tries", retries + 1)
                    } else {
                        String::new()
                    };
                    return Ok(Ending::Failed(format!(
                        "the model call failed{tries}: {}",
                        error.message
                    )));
                }
            };
            let mut reply = reply;
            if let Some(OutputStop::Interrupted(reason)) = &reply.stop {
                // The provider interrupted the call: nothing it returned is a
                // reply, so nothing is journaled and none of its calls runs.
                // What it used is still billed.
                let error = format!("the provider interrupted the model call ({reason})");
                self.ledger_finish(
                    call,
                    ledger::Outcome::Error,
                    Some(&reply.usage),
                    Some(&error),
                )
                .await?;
                self.friction_now(
                    &thread,
                    None,
                    &Friction {
                        kind: "model_interrupted",
                        category: "model",
                        summary: "the provider interrupted a model call".into(),
                        detail: reason.clone(),
                    },
                )
                .await;
                return Ok(Ending::Failed(format!(
                    "{error}; nothing it returned was used"
                )));
            }
            let filtered = reply.stop == Some(OutputStop::Filtered);
            if filtered && reply.tool_calls.is_empty() {
                // Like a cut-off answer: shown as partial, never as whole.
                if reply.text.trim().is_empty() {
                    self.record_reply(&thread, started_seq, call, reply).await?;
                    return Ok(Ending::Failed(FILTERED_EMPTY.into()));
                }
                reply.text.push_str(FILTERED_RESPONSE_MARKER);
            }
            if reply.truncated && reply.tool_calls.is_empty() {
                // A25: a cut-off answer must not pass as a complete one. The
                // reply is still journaled, so its usage is billed.
                if reply.text.trim().is_empty() {
                    self.record_reply(&thread, started_seq, call, reply).await?;
                    return Ok(Ending::Failed(CUT_OFF_EMPTY.into()));
                }
                reply.text.push_str(TRUNCATED_MARKER);
            }
            if reply.tool_calls.is_empty() && thread.verify.is_none() {
                // Done: answer, memory and end in one transaction.
                self.snapshot_after_run(&thread, started_seq, cancelled)
                    .await;
                return self
                    .complete(&thread, &run, Some((call, reply)), None)
                    .await;
            }
            self.record_reply(&thread, started_seq, call, reply).await?;
        }
    }

    /// Publish a reply atomically; retain observed usage even if publication fails.
    pub(super) async fn record_reply(
        &self,
        thread: &Thread,
        started_seq: i64,
        call: i64,
        reply: crate::models::Reply,
    ) -> Result<()> {
        let mut client = self.inner.pool.get().await?;
        let tx = client.transaction().await?;
        lock_ancestry(&tx, thread.id).await?;
        tx.batch_execute("SAVEPOINT publication").await?;
        let published = self
            .publish_reply(&tx, thread, started_seq, call, &reply)
            .await;
        settle_publication(
            &tx,
            thread.id,
            call,
            &self.run_owner(),
            &reply.usage,
            &published,
            ledger::Outcome::Ok,
        )
        .await?;
        tx.commit().await?;
        self.publish(thread.id, Live::Event(published?));
        Ok(())
    }

    async fn publish_reply(
        &self,
        tx: &impl GenericClient,
        thread: &Thread,
        started_seq: i64,
        call: i64,
        reply: &crate::models::Reply,
    ) -> Result<StoredEvent> {
        lock(tx, thread.id).await?;
        // Refuse malformed proposals before admitting any tool effects.
        let mut ids = HashSet::new();
        for proposal in &reply.tool_calls {
            if !(1..=200).contains(&proposal.id.chars().count()) || !ids.insert(&proposal.id) {
                return Err(Error::Invalid(
                    "the provider returned invalid or duplicate tool call IDs".into(),
                ));
            }
        }
        let ids: Vec<&str> = ids.into_iter().map(String::as_str).collect();
        if !ids.is_empty() && tx.query_one(
            "SELECT EXISTS(SELECT 1 FROM thread_tool_calls WHERE thread_id = $1 AND call_id = ANY($2))",
            &[&thread.id, &ids],
        ).await?.get::<_, bool>(0) {
            return Err(Error::Invalid("the provider reused a tool call ID".into()));
        }
        let specs = self.specs_for(thread);
        let event = insert_event(
            tx,
            thread.id,
            &Principal::System,
            "assistant.message",
            json!({
                "text": reply.text,
                "truncated": reply.truncated,
                "filtered": reply.stop == Some(OutputStop::Filtered),
                "tool_calls": reply.tool_calls.iter().map(|c| json!({
                    "id": c.id, "name": c.name, "arguments": c.arguments,
                })).collect::<Vec<_>>(),
                "usage": usage_json(&reply.usage),
                "model_call": call,
            }),
        )
        .await?;
        // A23: the reasoning items go beside the journal, never into it.
        if !reply.reasoning.is_empty() {
            let items = serde_json::to_value(&reply.reasoning)
                .map_err(|e| Error::Internal(format!("provider state: {e}")))?;
            // Over the bound, the run continues without replay, as before A23.
            if items.to_string().len() <= PROVIDER_STATE_BYTES {
                tx.execute(
                    "INSERT INTO thread_provider_state (thread_id, seq, items) VALUES ($1, $2, $3)",
                    &[&thread.id, &event.seq, &items],
                )
                .await?;
            }
        }
        for (position, c) in reply.tool_calls.iter().enumerate() {
            let class = specs
                .iter()
                .find(|s| s.name == c.name)
                .map_or(tools::Class::Inside, |s| s.class);
            let arguments: Value = serde_json::from_str(&c.arguments)
                .unwrap_or_else(|_| json!({"_unparsed": c.arguments}));
            tx.execute(
                "INSERT INTO thread_tool_calls
                    (thread_id, call_id, run_seq, reply_seq, position, tool, arguments, class)
                 VALUES ($1, $2, $3, $4, $5, $6, $7, $8)",
                &[
                    &thread.id,
                    &c.id,
                    &started_seq,
                    &event.seq,
                    &(position as i32),
                    &c.name,
                    &arguments,
                    &class.as_str(),
                ],
            )
            .await?;
        }
        Ok(event)
    }

    /// Answer, memory and end in one transaction. `reply` is the final model
    /// reply when it is not journaled yet; `verified` the passed check.
    pub(super) async fn complete(
        &self,
        thread: &Thread,
        run: &OpenRun,
        reply: Option<(i64, crate::models::Reply)>,
        verified: Option<(String, String)>,
    ) -> Result<Ending> {
        let id = thread.id;
        let mut client = self.inner.pool.get().await?;
        let tx = client.transaction().await?;
        lock_ancestry(&tx, id).await?;
        tx.batch_execute("SAVEPOINT publication").await?;
        let published: Result<(Ending, Vec<StoredEvent>)> = async {
        thread.require_workspace()?;
        lock(&tx, id).await?;
        if let Some(by) = requested_cancel(&tx, id).await? {
            return Ok((Ending::Cancelled(Some(by)), Vec::new()));
        }
        let mut published = Vec::new();
        let mut final_text = None;
        if let Some((call, reply)) = &reply {
            published.push(
                insert_event(
                    &tx,
                    id,
                    &Principal::System,
                    "assistant.message",
                    json!({
                        "text": reply.text,
                        "truncated": reply.truncated,
                        "filtered": reply.stop == Some(OutputStop::Filtered),
                        "tool_calls": [],
                        "usage": usage_json(&reply.usage),
                        "model_call": call,
                    }),
                )
                .await?,
            );
            final_text = Some(reply.text.clone());
        }
        if let Some((command, output)) = &verified {
            published.push(
                insert_event(
                    &tx,
                    id,
                    &Principal::System,
                    "verify.passed",
                    json!({"command": command, "output": output}),
                )
                .await?,
            );
        }
        // From the journal alone, including the answer just written above, so
        // the log can always be rebuilt from the journal (`rebuild_log`).
        let mut tree = memory::load(&tx, id, self.inner.limits).await?;
        let turn = events_after(&tx, id, run.turn_from()).await?;
        memory::append(&tx, id, &mut tree, turn_entries(&run.text, run.at, &turn)).await?;
        published
            .push(insert_event(&tx, id, &Principal::System, "turn.completed", json!({})).await?);
        // A teammate finished what a person asked of it (TM-D10); an agent's
        // ask gets its answer through the tool instead.
        if let Some(row) = tx
            .query_opt(
                "SELECT m.handle FROM teammate_asks a JOIN teammates m ON m.id = a.teammate_id
                  WHERE a.id = (SELECT teammate_ask_id FROM threads WHERE id = $1) AND a.via <> 'agent'",
                &[&id],
            )
            .await?
        {
            let handle: String = row.get(0);
            notifications::notify(
                &tx,
                notifications::Note {
                    user: thread.started_by,
                    team: Some(thread.team_id),
                    kind: "done",
                    title: format!("@{handle} finished \"{}\"", thread.title),
                    body: final_text.unwrap_or_default(),
                    thread: Some(id),
                    teammate: thread.teammate_id,
                    routine: None,
                },
            )
            .await?;
        }
        let released = tx
            .execute(
                "UPDATE threads SET state = 'idle', lease_owner = NULL, lease_expires_at = NULL,
                        updated_at = clock_timestamp()
                  WHERE id = $1 AND lease_owner = $2",
                &[&id, &self.run_owner()],
            )
            .await?;
        if released != 1 {
            // Another control plane took the thread over; its run wins.
            return Err(Error::Conflict("this run lost its lease".into()));
        }
        Ok((Ending::Completed, published))
        }.await;
        if let Some((call, reply)) = &reply {
            let outcome = if matches!(&published, Ok((Ending::Cancelled(_), _))) {
                ledger::Outcome::Cancelled
            } else {
                ledger::Outcome::Ok
            };
            settle_publication(
                &tx,
                id,
                *call,
                &self.run_owner(),
                &reply.usage,
                &published,
                outcome,
            )
            .await?;
        } else if published.is_err() {
            return published.map(|(ending, _)| ending);
        }
        tx.commit().await?;
        let (ending, events) = published?;
        for event in events {
            self.publish(id, Live::Event(event));
        }
        Ok(ending)
    }

    /// A failed compressor request still owns its measured usage. Record its
    /// uncertainty before recovery can mistake the failure for a retry boundary.
    pub(super) async fn compressor_failed(
        &self,
        id: Uuid,
        call: i64,
        owner: &str,
        error: &crate::models::ModelError,
        background: bool,
    ) -> Result<()> {
        let mut client = self.inner.pool.get().await?;
        let tx = client.transaction().await?;
        lock_ancestry(&tx, id).await?;
        let row = tx.query_opt(
            "SELECT outcome FROM model_calls WHERE id = $1 AND thread_id = $2 AND owner = $3 AND purpose = 'compress' FOR UPDATE",
            &[&call, &id, &owner],
        ).await?.ok_or_else(|| Error::Conflict("the compressor call belongs to another run".into()))?;
        let outcome: Option<String> = row.get(0);
        tx.batch_execute("SAVEPOINT publication").await?;
        let published: Result<StoredEvent> = async {
            if !background {
                // Failure evidence admits no effects. While this generation
                // still owns the row, persist uncertainty even if its lease
                // expired, before recovery can see a terminal but unflagged call.
                let owns: bool = tx.query_one(
                    "SELECT coalesce(lease_owner = $2, false) FROM threads WHERE id = $1",
                    &[&id, &owner],
                ).await?.get(0);
                if !owns {
                    return Err(Error::Conflict("the compressor run lost ownership".into()));
                }
            }
            insert_event(&tx, id, &Principal::System, "context.compaction", json!({
                "state": "failed", "model_call": call, "scope": "memory_part",
                "background": background, "error": tools::cut(&error.message, 1500),
                "reconciliation_required": error.boundary == hearth_agent_transport::BoundaryOutcome::Ambiguous,
            })).await
        }.await;
        if let Some(usage) = &error.usage {
            if published.is_err() {
                settle_publication(
                    &tx,
                    id,
                    call,
                    owner,
                    usage,
                    &published,
                    ledger::Outcome::Error,
                )
                .await?;
            } else {
                settle_observed(
                    &tx,
                    id,
                    call,
                    owner,
                    usage,
                    ledger::Outcome::Error,
                    Some(&error.message),
                )
                .await?;
            }
        } else {
            if published.is_err() {
                return published.map(|_| ());
            }
            if outcome.is_none() {
                ledger::finish(
                    &tx,
                    call,
                    ledger::Outcome::Error,
                    None,
                    Some(&error.message),
                )
                .await?;
            } else if outcome.as_deref() != Some("abandoned") {
                return Err(Error::Conflict(
                    "the compressor call is already settled".into(),
                ));
            }
        }
        tx.commit().await?;
        self.publish(id, Live::Event(published?));
        Ok(())
    }

    /// Build summaries until every view line has one and no batch is left
    /// half done, so the view the model gets is complete and in budget.
    /// Returns an ending if the run was cancelled meanwhile.
    pub(super) async fn summarize(
        &self,
        thread: &Thread,
        user: Uuid,
        tree: &mut Tree,
        cancelled: &mut watch::Receiver<Option<Principal>>,
    ) -> Result<Option<Ending>> {
        let mut failures: HashMap<Part, u32> = HashMap::new();
        loop {
            let plan = tree.plan(4, &Default::default());
            let mut version = {
                let mut client = self.inner.pool.get().await?;
                let tx = client.transaction().await?;
                lock(&tx, thread.id).await?;
                // A local live background pass can be superseded. An open
                // remote or abandoned call may have survived a crash.
                let local_live = self
                    .inner
                    .compactions
                    .lock()
                    .unwrap()
                    .get(&thread.id)
                    .is_some_and(|task| !task.is_finished());
                let live_owner = local_live.then_some(self.inner.instance.as_str());
                if compaction::unresolved(&tx, thread.id, live_owner).await? {
                    return Ok(Some(Ending::Failed(RECONCILIATION.into())));
                }
                for resolved in &plan.verbatim {
                    memory::save_node(&tx, thread.id, tree, resolved, None).await?;
                }
                if !plan.verbatim.is_empty() {
                    memory::save_view(&tx, thread.id, tree).await?;
                }
                let version = compaction::memory_version(&tx, thread.id).await?;
                tx.commit().await?;
                version
            };
            let needed = tree.pending() > 0 || tree.view_target().is_some();
            if plan.build.is_empty() || !needed {
                if tree.pending() > 0 {
                    return Err(Error::Internal(format!(
                        "thread {} memory cannot be summarized: {} lines have no source",
                        thread.id,
                        tree.pending()
                    )));
                }
                return Ok(None);
            }
            let compressor = self
                .inner
                .models
                .compressor()
                .ok_or_else(|| Error::Invalid("no compressor model is configured".into()))?;
            for part in plan.build {
                // A prior summary in this batch may have spent this thread's
                // budget (or an ancestor's). Do not admit the next model call.
                if self.budget_spent(thread.id).await? {
                    return Ok(Some(Ending::BudgetStopped));
                }
                let request = tree
                    .request(part)
                    .ok_or_else(|| Error::Internal(format!("no sources for {part:?}")))?;
                let call = self
                    .ledger_start(thread, user, "compress", &compressor.config.name)
                    .await?;
                let key = format!("thread-{}:{call}", thread.id);
                self.append_run_event(thread.id, "context.compaction", json!({"state":"started","model_call":call,"scope":"memory_part","source_bytes":request.user.len()})).await?;
                let mut ignore = |_: &str| {};
                let reply = tokio::select! {
                    reply = crate::models::with_evaluation_scope(
                        self.evaluation_scope(thread, crate::evaluation_funding::Purpose::Compress),
                        compressor.complete(request.system, &request.user, &key, &mut ignore),
                    ) => reply,
                    by = wait_cancelled(cancelled) => {
                        self.ledger_finish(call, ledger::Outcome::Cancelled, None, None).await?;
                        self.append_run_event(thread.id, "context.compaction", json!({"state":"cancelled","model_call":call,"scope":"memory_part"})).await?;
                        return Ok(Some(Ending::Cancelled(by)));
                    }
                };
                let observed = reply.as_ref().ok().map(|reply| reply.usage);
                let fallback = reply.is_err();
                let resolved = match reply {
                    Ok(reply) => {
                        let (line, source) = tree.line_from_reply(part, &reply.text);
                        tree.resolve(part, line, source)
                    }
                    Err(error) => {
                        self.compressor_failed(thread.id, call, &self.run_owner(), &error, false)
                            .await?;
                        if error.boundary == hearth_agent_transport::BoundaryOutcome::Ambiguous {
                            return Ok(Some(Ending::Failed(RECONCILIATION.into())));
                        }
                        let count = failures.entry(part).or_default();
                        *count += 1;
                        // A definite refusal will not change on a retry: fall
                        // back to the cut at once rather than stop the turn.
                        if error.retryable && *count < FALLBACK_AFTER_FAILURES {
                            let wait = error
                                .server_delay
                                .unwrap_or(Duration::from_millis(50 * u64::from(*count)))
                                .min(RETRY_LONGEST);
                            tokio::select! {
                                _ = tokio::time::sleep(wait) => {},
                                by = wait_cancelled(cancelled) => return Ok(Some(Ending::Cancelled(by))),
                            }
                            continue;
                        }
                        self.friction_now(
                            thread,
                            None,
                            &Friction {
                                kind: "compressor_fallback",
                                category: "model",
                                summary:
                                    "a memory summary fell back to a cut after the compressor failed"
                                        .into(),
                                detail: tools::cut(&error.message, 1500),
                            },
                        )
                        .await;
                        tree.give_up(part)
                    }
                };
                let mut client = self.inner.pool.get().await?;
                let tx = client.transaction().await?;
                lock_ancestry(&tx, thread.id).await?;
                tx.batch_execute("SAVEPOINT publication").await?;
                let published: Result<StoredEvent> = async {
                lock(&tx, thread.id).await?;
                telemetry::require_lease(&tx, thread.id, &self.run_owner()).await?;
                if compaction::memory_version(&tx, thread.id).await? != version {
                    return Err(Error::Conflict("the summary's memory version was superseded".into()));
                }
                memory::save_node(&tx, thread.id, tree, &resolved, Some(call)).await?;
                memory::save_view(&tx, thread.id, tree).await?;
                let event = insert_event(&tx, thread.id, &Principal::System, "context.compaction", json!({"state":if fallback {"fallback"} else {"installed"},"model_call":call,"scope":"memory_part","summary_bytes":resolved.node.text.len(),"source_bytes":request.user.len()})).await?;
                version = compaction::memory_version(&tx, thread.id).await?;
                Ok(event)
                }.await;
                if let Some(usage) = observed {
                    settle_publication(
                        &tx,
                        thread.id,
                        call,
                        &self.run_owner(),
                        &usage,
                        &published,
                        ledger::Outcome::Ok,
                    )
                    .await?;
                } else if published.is_err() {
                    return published.map(|_| None);
                }
                tx.commit().await?;
                self.publish(thread.id, Live::Event(published?));
            }
        }
    }

    /// Record how a run stopped (other than completing), put what happened
    /// into memory when the run is over, and let go of the thread.
    pub(super) async fn finish(&self, id: Uuid, ending: Ending) -> Result<()> {
        let thread = self.thread(id).await?;
        let (kind, actor, mut payload, state) = match &ending {
            Ending::Completed | Ending::WaitingApproval => return Ok(()),
            Ending::CancelledWaiting(by) => (
                "turn.cancelled",
                by.clone().unwrap_or(Principal::System),
                json!({}),
                "idle",
            ),
            Ending::Nothing => {
                let client = self.inner.pool.get().await?;
                client
                    .execute(
                        "UPDATE threads SET state = 'idle', lease_owner = NULL, lease_expires_at = NULL
                          WHERE id = $1 AND lease_owner = $2",
                        &[&id, &self.run_owner()],
                    )
                    .await?;
                return Ok(());
            }
            Ending::Failed(error) => (
                "turn.failed",
                Principal::System,
                json!({"error": error}),
                "idle",
            ),
            Ending::Cancelled(by) => (
                "turn.cancelled",
                by.clone().unwrap_or(Principal::System),
                json!({}),
                "idle",
            ),
            Ending::BudgetStopped => {
                self.friction_now(
                    &thread,
                    None,
                    &Friction {
                        kind: "budget_stop",
                        category: "other",
                        summary: "a thread stopped at its token budget".into(),
                        detail: format!(
                            "used {} of {:?} tokens",
                            thread.tokens_used, thread.token_budget
                        ),
                    },
                )
                .await;
                (
                    "turn.stopped",
                    Principal::System,
                    json!({"reason": "the thread used its token budget"}),
                    "waiting_budget",
                )
            }
            Ending::AccessLost(why) => (
                "turn.stopped",
                Principal::System,
                json!({"reason": why}),
                "paused_access",
            ),
            Ending::ExecutionBlocked(reason) => (
                "turn.stopped",
                Principal::System,
                json!({"reason": reason, "requires_workspace_migration": thread.requires_workspace_migration,
                    "requires_verify_review": thread.requires_verify_review}),
                "stopped",
            ),
        };
        let run = self.open_run(id).await?;
        // A person's command reaches the agent through the next ask, never
        // as a turn of its own ([`person_commands`]).
        let command = run.as_ref().is_some_and(|r| r.kind == "user.command");
        if thread.execution_block_reason().is_some() || command {
            // Such a run leaves nothing in memory; the journal says so, so
            // the log stays a function of the journal.
            payload["memory"] = json!(false);
        }
        let mut client = self.inner.pool.get().await?;
        let tx = client.transaction().await?;
        lock_ancestry(&tx, id).await?;
        if matches!(ending, Ending::CancelledWaiting(_))
            && RUN_OWNER
                .try_with(|(run_thread, _)| *run_thread != id)
                .unwrap_or(false)
        {
            lock_current_run(&tx).await?;
        }
        let current_row = tx
            .query_one(
                "SELECT state, lease_owner FROM threads WHERE id = $1",
                &[&id],
            )
            .await?;
        let current: String = current_row.get(0);
        let owner: Option<String> = current_row.get(1);
        if matches!(ending, Ending::CancelledWaiting(_)) {
            if let Ok((run_thread, owner)) = RUN_OWNER.try_with(Clone::clone)
                && run_thread == id
            {
                let owns: bool = tx
                    .query_one(
                        "SELECT coalesce(lease_owner = $2, false) FROM threads WHERE id = $1",
                        &[&id, &owner],
                    )
                    .await?
                    .get(0);
                if !owns {
                    return Err(Error::Conflict("this paused run lost ownership".into()));
                }
            }
        } else {
            lock(&tx, id).await?;
        }
        if thread.execution_block_reason().is_some()
            && !matches!(current.as_str(), "running" | "waiting_approval")
        {
            // A concurrent cancellation or recovery already ended this run.
            return Ok(());
        }
        if matches!(ending, Ending::CancelledWaiting(_)) && current != "waiting_approval" {
            return Err(Error::Conflict("no turn is running in this thread".into()));
        }
        // A reply transaction can fail after the provider returned. Close
        // only this locked generation's open ledger rows before going idle.
        tx.execute(
            "UPDATE model_calls SET outcome = 'abandoned', finished_at = clock_timestamp(),
                    error = 'the turn ended before the model call was settled'
              WHERE thread_id = $1 AND owner = $2 AND outcome IS NULL",
            &[&id, &owner],
        )
        .await?;
        tx.execute(
            "UPDATE thread_tool_calls SET state = 'cancelled', finished_at = clock_timestamp()
              WHERE thread_id = $1 AND state IN ('proposed', 'pending_approval', 'approved')",
            &[&id],
        )
        .await?;
        let mut tool_events = Vec::new();
        if matches!(ending, Ending::CancelledWaiting(_)) {
            let parents = tx.query(
                "UPDATE thread_tool_calls c SET state='cancelled', finished_at=clock_timestamp()
                  WHERE c.thread_id=$1 AND c.tool='exec' AND c.state='running'
                    AND EXISTS (SELECT 1 FROM thread_events e WHERE e.thread_id=c.thread_id
                      AND e.kind='script.child.proposed' AND e.payload->>'parent_call_id'=c.call_id)
                  RETURNING c.call_id",
                &[&id],
            ).await?;
            for parent in parents {
                tool_events.push(insert_event(&tx, id, &Principal::System, "tool.result", json!({
                    "call_id":parent.get::<_, String>(0), "tool":"exec", "state":"cancelled",
                    "is_error":true, "output":"Script cancelled while waiting for approval.",
                    "reconciliation_required":false,
                })).await?);
            }
        }
        // A crash can occur after an uncertain child result commits but before
        // its parent settles. Preserve that uncertainty when recovery stops.
        if matches!(&ending, Ending::Failed(reason) if reason == RECONCILIATION) {
            let parents = tx.query(
                "UPDATE thread_tool_calls c SET state='uncertain', finished_at=clock_timestamp()
                  WHERE c.thread_id=$1 AND c.tool='exec' AND c.state='running'
                    AND EXISTS (SELECT 1 FROM thread_events e JOIN thread_tool_calls child
                      ON child.thread_id=e.thread_id AND child.call_id=e.payload->>'call_id'
                      WHERE e.thread_id=c.thread_id AND e.kind='script.child.proposed'
                        AND e.payload->>'parent_call_id'=c.call_id AND child.state='uncertain')
                  RETURNING c.call_id",
                &[&id],
            ).await?;
            for parent in parents {
                tool_events.push(insert_event(&tx, id, &Principal::System, "tool.result", json!({
                    "call_id":parent.get::<_, String>(0), "tool":"exec", "state":"uncertain",
                    "is_error":true, "output":"Script child outcome requires reconciliation.",
                    "reconciliation_required":true,
                })).await?);
            }
        }
        if thread.execution_block_reason().is_some() {
            let calls = tx
                .query(
                    "WITH finished AS (
                        UPDATE thread_tool_calls SET state = 'uncertain', finished_at = clock_timestamp()
                         WHERE thread_id = $1 AND state = 'running'
                         RETURNING call_id, tool, reply_seq, position)
                     SELECT call_id, tool FROM finished ORDER BY reply_seq, position",
                    &[&id],
                )
                .await?;
            for call in calls {
                tool_events.push(
                    insert_event(
                        &tx,
                        id,
                        &Principal::System,
                        "tool.result",
                        json!({
                            "call_id": call.get::<_, String>(0),
                            "tool": call.get::<_, String>(1),
                            "state": "uncertain", "is_error": true, "output": UNCERTAIN,
                        }),
                    )
                    .await?,
                );
            }
        }
        if let Some(run) = &run
            && thread.execution_block_reason().is_none()
            && !command
        {
            // The person said it, and what the agent did happened: the
            // memory keeps it even without an answer.
            // From the journal as it stands, uncertain results included: the
            // agent must know later that their outcome is unknown.
            let mut tree = memory::load(&tx, id, self.inner.limits).await?;
            let turn = events_after(&tx, id, run.turn_from()).await?;
            memory::append(&tx, id, &mut tree, turn_entries(&run.text, run.at, &turn)).await?;
        }
        let event = insert_event(&tx, id, &actor, kind, payload).await?;
        // What the starter has to know about (TM-D10).
        let note = match &ending {
            Ending::Failed(error) => Some((
                "failed",
                format!("\"{}\" failed", thread.title),
                error.clone(),
            )),
            Ending::BudgetStopped => Some((
                "budget",
                format!("\"{}\" used its token budget", thread.title),
                "Raise its budget to let it go on.".to_owned(),
            )),
            Ending::AccessLost(why) => Some((
                "access",
                format!("\"{}\" paused: its starter lost access", thread.title),
                why.clone(),
            )),
            _ => None,
        };
        if let Some((kind, title, body)) = note {
            notifications::notify(
                &tx,
                notifications::Note {
                    user: thread.started_by,
                    team: Some(thread.team_id),
                    kind,
                    title,
                    body,
                    thread: Some(id),
                    teammate: thread.teammate_id,
                    routine: None,
                },
            )
            .await?;
        }
        tx.execute(
            "UPDATE threads SET state = $2, lease_owner = NULL, lease_expires_at = NULL,
                    updated_at = clock_timestamp() WHERE id = $1",
            &[&id, &state],
        )
        .await?;
        tx.commit().await?;
        for event in tool_events {
            self.publish(id, Live::Event(event));
        }
        self.publish(id, Live::Event(event));
        Ok(())
    }

    /// Cancel a run that waits for approval (no task holds it).
    pub(super) async fn end_waiting(&self, thread: &Thread, who: &Principal) -> Result<()> {
        self.finish(thread.id, Ending::CancelledWaiting(Some(who.clone())))
            .await
    }

    /// Whether this thread, or a thread it is a subagent or a successor of,
    /// has used its token budget.
    pub(super) async fn budget_spent(&self, id: Uuid) -> Result<bool> {
        self.budget_refuses(id, 0).await
    }

    /// The prompt tokens the next call will likely use: the smaller of the
    /// request's estimate and the prompt the thread's last call reported (a
    /// conversation only grows, and the estimate over-counts). A successor's
    /// first call starts from its predecessor's memory, so it reserves the
    /// prompt its nearest predecessor's last call reported. 0 for any other
    /// first call.
    pub(super) async fn likely_prompt(&self, id: Uuid, estimate: u64) -> Result<i64> {
        let row = self
            .inner
            .pool
            .get()
            .await?
            .query_opt(
                "WITH RECURSIVE chain AS (
                     SELECT id, predecessor_thread_id AS up, 0 AS depth FROM threads WHERE id = $1
                     UNION ALL
                     SELECT t.id, t.predecessor_thread_id, c.depth + 1
                       FROM threads t JOIN chain c ON t.id = c.up)
                 SELECT coalesce(m.input_tokens, 0), coalesce(m.cache_read_tokens, 0),
                        coalesce(m.cache_write_tokens, 0), m.model
                   FROM model_calls m JOIN chain c ON m.thread_id = c.id
                  WHERE m.purpose = 'turn' AND m.outcome = 'ok' AND m.input_tokens IS NOT NULL
                  ORDER BY c.depth, m.id DESC LIMIT 1",
                &[&id],
            )
            .await?;
        let Some(row) = row else { return Ok(0) };
        let (input, cache_read, cache_write, by): (i64, i64, i64, String) =
            (row.get(0), row.get(1), row.get(2), row.get(3));
        // An Anthropic prompt reports its cached tokens apart from the rest;
        // the model that made the call says how to read it (a predecessor's
        // may be another provider's).
        let anthropic = self
            .inner
            .models
            .get(&by)
            .is_some_and(|m| m.config.kind == crate::models::ModelKind::Anthropic);
        let last = if anthropic {
            input + cache_read + cache_write
        } else {
            input
        };
        Ok(last.min(i64::try_from(estimate).unwrap_or(i64::MAX)))
    }

    /// Whether a call of `next` tokens would pass a budget: this thread's, or
    /// one up its chain (a parent's, a predecessor's). A budget already
    /// spent refuses any call.
    pub(super) async fn budget_refuses(&self, id: Uuid, next: i64) -> Result<bool> {
        let client = self.inner.pool.get().await?;
        Ok(client
            .query_one(
                "WITH RECURSIVE chain AS (
                     SELECT id, coalesce(parent_thread_id, predecessor_thread_id) AS up,
                            token_budget, tokens_used FROM threads WHERE id = $1
                     UNION ALL
                     SELECT t.id, coalesce(t.parent_thread_id, t.predecessor_thread_id),
                            t.token_budget, t.tokens_used
                       FROM threads t JOIN chain c ON t.id = c.up)
                 SELECT coalesce(bool_or(token_budget IS NOT NULL
                                         AND (tokens_used >= token_budget OR tokens_used + $2 > token_budget)), false)
                   FROM chain",
                &[&id, &next],
            )
            .await?
            .get(0))
    }

    pub(super) async fn ledger_start(
        &self,
        thread: &Thread,
        user: Uuid,
        purpose: &str,
        model: &str,
    ) -> Result<i64> {
        let mut client = self.inner.pool.get().await?;
        let tx = client.transaction().await?;
        lock(&tx, thread.id).await?;
        if calls::starter_access(&tx, thread).await?.is_some() {
            return Err(Error::Denied(
                "the thread starter lost machine execution access".into(),
            ));
        }
        let call = ledger::start(
            &tx,
            CallFor {
                thread: thread.id,
                team: thread.team_id,
                machine: thread.machine_id,
                user,
                purpose,
                model,
                owner: &self.run_owner(),
            },
        )
        .await?;
        tx.commit().await?;
        Ok(call)
    }

    /// The run's private provider state, by the seq of the reply it came with.
    pub(super) async fn provider_state(
        &self,
        id: Uuid,
        started_seq: i64,
    ) -> Result<HashMap<i64, Vec<hearth_agent_transport::ReasoningItem>>> {
        let client = self.inner.pool.get().await?;
        let rows = client
            .query(
                "SELECT seq, items FROM thread_provider_state WHERE thread_id = $1 AND seq > $2",
                &[&id, &started_seq],
            )
            .await?;
        let mut state = HashMap::new();
        for row in rows {
            let items: Value = row.get(1);
            let items = serde_json::from_value(items)
                .map_err(|e| Error::Internal(format!("provider state: {e}")))?;
            state.insert(row.get::<_, i64>(0), items);
        }
        Ok(state)
    }

    /// Drop the thread's private provider state; a new run starts.
    pub(super) async fn clear_provider_state(&self, id: Uuid) -> Result<()> {
        let client = self.inner.pool.get().await?;
        client
            .execute(
                "DELETE FROM thread_provider_state WHERE thread_id = $1",
                &[&id],
            )
            .await?;
        Ok(())
    }

    pub(super) async fn ledger_finish(
        &self,
        call: i64,
        outcome: ledger::Outcome,
        usage: Option<&crate::models::Usage>,
        error: Option<&str>,
    ) -> Result<()> {
        let mut client = self.inner.pool.get().await?;
        let tx = client.transaction().await?;
        if let Some(usage) = usage {
            let id = tx
                .query_one("SELECT thread_id FROM model_calls WHERE id = $1", &[&call])
                .await?
                .get(0);
            lock_ancestry(&tx, id).await?;
            settle_observed(&tx, id, call, &self.run_owner(), usage, outcome, error).await?;
        } else {
            lock_current_run(&tx).await?;
            ledger::finish(&tx, call, outcome, None, error).await?;
        }
        tx.commit().await?;
        Ok(())
    }
}

/// Roll back only publication on failure. Known usage survives a lost lease
/// or rejected proposal, but ledger settlement and all budgets commit together.
pub(super) async fn settle_publication<T>(
    tx: &impl GenericClient,
    id: Uuid,
    call: i64,
    owner: &str,
    usage: &crate::models::Usage,
    published: &Result<T>,
    outcome: ledger::Outcome,
) -> Result<()> {
    let error = published.as_ref().err().map(ToString::to_string);
    if error.is_some() {
        tx.batch_execute("ROLLBACK TO SAVEPOINT publication")
            .await?;
    }
    settle_observed(
        tx,
        id,
        call,
        owner,
        usage,
        if error.is_some() {
            ledger::Outcome::Error
        } else {
            outcome
        },
        error.as_deref(),
    )
    .await
}

/// Call with the complete ancestor chain already locked root first. `owner`
/// identifies the admitted generation, even after its publication lease expires.
pub(super) async fn settle_observed(
    tx: &impl GenericClient,
    id: Uuid,
    call: i64,
    owner: &str,
    usage: &crate::models::Usage,
    outcome: ledger::Outcome,
    error: Option<&str>,
) -> Result<()> {
    // Accounting may outlive publication authority, but never the exact
    // admitted call's attribution. Terminal outcomes remain immutable.
    let row = tx.query_opt(
        "SELECT outcome FROM model_calls WHERE id = $1 AND thread_id = $2 AND owner = $3 AND purpose IN ('turn', 'compress') FOR UPDATE",
        &[&call, &id, &owner],
    ).await?.ok_or_else(|| Error::Conflict("the model call belongs to another run".into()))?;
    let settled: Option<String> = row.get(0);
    if settled.as_deref() == Some("abandoned") {
        let mut measured = usage_json(usage);
        measured["total_tokens"] = json!(usage.total_tokens);
        if let Some(previous) = tx.query_opt(
            "SELECT payload->'usage' FROM thread_events WHERE CASE WHEN kind = 'model.usage_observed' THEN (payload->>'model_call')::bigint END = $1",
            &[&call],
        ).await? {
            if previous.get::<_, Value>(0) != measured {
                return Err(Error::Conflict("the model call has a different usage observation".into()));
            }
            return Ok(());
        }
        add_usage(tx, id, usage.total_tokens).await?;
        insert_event(
            tx,
            id,
            &Principal::System,
            "model.usage_observed",
            json!({"model_call": call, "usage": measured}),
        )
        .await?;
        return Ok(());
    }
    if settled.is_some() {
        return Err(Error::Conflict("the model call is already settled".into()));
    }
    ledger::finish(tx, call, outcome, Some(usage), error).await?;
    add_usage(tx, id, usage.total_tokens).await
}

/// Appended to a final answer the provider cut off at its output-token limit
/// (the lifted executor's wording, so both runners say the same thing).
pub(super) const TRUNCATED_MARKER: &str =
    "\n\n[response truncated: the model reached its output-token limit before finishing]";

/// The most private provider state kept for one reply (matches migration 25).
const PROVIDER_STATE_BYTES: usize = 1 << 20;

/// Why a turn fails when the provider stopped before producing anything.
pub(super) const CUT_OFF_EMPTY: &str =
    "the model hit its output-token limit before producing any content";

/// Why a turn ends when the provider's content filter withheld its whole
/// reply.
pub(super) const FILTERED_EMPTY: &str =
    "the provider's content filter withheld the model's whole reply";

/// What the model is told about a call from a cut-off reply. Nothing ran.
pub(super) fn cut_off_call(tool: &str) -> String {
    format!(
        "tool `{tool}` was not executed: the response that requested it was cut off at the \
         output-token limit, so its arguments may be incomplete. Re-issue the call in a \
         shorter response if it is still needed."
    )
}

/// View lines per cache block. A provider that caches at content-block
/// boundaries reuses every whole block the next turn shares (UniiChat uses 4).
const VIEW_BLOCK_LINES: usize = 4;

/// The view, and where its whole blocks of [`VIEW_BLOCK_LINES`] lines end.
pub(super) fn render_blocks(tree: &Tree) -> Result<(String, Vec<usize>)> {
    tree.render_blocks(VIEW_BLOCK_LINES)
        .map_err(|u| Error::Internal(format!("view still has {} unbuilt lines", u.parts.len())))
}

pub(super) fn render(tree: &Tree) -> Result<String> {
    tree.render()
        .map_err(|u| Error::Internal(format!("view still has {} unbuilt lines", u.parts.len())))
}

/// The tool calls a journaled model reply asked for.
pub(super) fn reply_calls(payload: &Value) -> Vec<ProviderToolCall> {
    payload["tool_calls"]
        .as_array()
        .map(|calls| {
            calls
                .iter()
                .map(|c| ProviderToolCall {
                    id: c["id"].as_str().unwrap_or_default().to_owned(),
                    name: c["name"].as_str().unwrap_or_default().to_owned(),
                    arguments: c["arguments"].as_str().unwrap_or("{}").to_owned(),
                })
                .collect()
        })
        .unwrap_or_default()
}

/// What a model call is sent besides its tools: the system prompt, the view
/// with the run's ask, the run so far and the task progress. A run and an
/// eval case's rebuild ([`super::eval`]) both build it here, so a rebuilt
/// request is the one the run sent.
pub(super) fn request_messages(
    thread: &Thread,
    view: &str,
    view_blocks: Vec<usize>,
    ask: &str,
    events: &[StoredEvent],
    state: &HashMap<i64, Vec<hearth_agent_transport::ReasoningItem>>,
    progress: Option<String>,
) -> Vec<ChatMessage> {
    let mut messages = vec![
        ChatMessage::text(ChatRole::System, thread.system()),
        ChatMessage::text(ChatRole::User, format!("{view}\n\n{ask}"))
            .with_cache_blocks(view_blocks),
    ];
    messages.extend(run_messages(events, state));
    if let Some(progress) = progress {
        messages.push(ChatMessage::text(ChatRole::User, progress));
    }
    messages
}

/// The run's steps as model messages, from its journal: replies, tool
/// results and failed checks, in order.
pub(super) fn run_messages(
    events: &[StoredEvent],
    state: &HashMap<i64, Vec<hearth_agent_transport::ReasoningItem>>,
) -> Vec<ChatMessage> {
    let mut messages = Vec::new();
    let nested = script_child_ids(events);
    for event in events {
        match event.kind.as_str() {
            "assistant.message" => {
                let mut message = ChatMessage::text(
                    ChatRole::Assistant,
                    event.payload["text"].as_str().unwrap_or_default(),
                );
                message.tool_calls = reply_calls(&event.payload);
                if let Some(items) = state.get(&event.seq) {
                    message.reasoning = items.clone();
                }
                messages.push(message);
            }
            "tool.result" => {
                if event.payload["call_id"].as_str().is_some_and(|id| nested.contains(id)) {
                    continue;
                }
                let output = event.payload["output"].as_str().unwrap_or_default();
                let text = if event.payload["is_error"].as_bool() == Some(true) {
                    format!("[error] {output}")
                } else {
                    output.to_owned()
                };
                let mut message = ChatMessage::text(ChatRole::Tool, text);
                message.tool_call_id = event.payload["call_id"].as_str().map(str::to_owned);
                messages.push(message);
            }
            "verify.failed" => messages.push(ChatMessage::text(
                ChatRole::User,
                format!(
                    "Hearth ran `{}` and it failed (exit {}):\n{}\nFix the cause, then finish again.",
                    event.payload["command"].as_str().unwrap_or_default(),
                    event.payload["exit"]
                        .as_i64()
                        .map_or("unknown".to_owned(), |e| e.to_string()),
                    event.payload["output"].as_str().unwrap_or_default()
                ),
            )),
            _ => {}
        }
    }
    messages
}

/// What a turn leaves in memory, from journal events alone: the person's
/// message at its own time, then what the agent said, each tool's result and
/// each failed check, at their events' times. The runtime and
/// [`super::memory_check::rebuild_entries`] both use it, so the log is a
/// function of the journal.
pub(super) fn turn_entries(text: &str, at: i64, events: &[StoredEvent]) -> Vec<LogEntry> {
    let mut entries = vec![LogEntry::new(MessageKind::User, text, at)];
    let mut names: HashMap<String, (String, String)> = HashMap::new();
    let nested = script_child_ids(events);
    for event in events {
        match event.kind.as_str() {
            "assistant.message" => {
                for call in reply_calls(&event.payload) {
                    names.insert(call.id.clone(), (call.name, call.arguments));
                }
                let said = event.payload["text"].as_str().unwrap_or_default();
                if !said.trim().is_empty() {
                    entries.push(LogEntry::new(MessageKind::Talk, said, event.at_unix));
                }
            }
            "tool.result" => {
                let call = event.payload["call_id"].as_str().unwrap_or_default();
                if nested.contains(call) {
                    continue;
                }
                let (name, arguments) = names.get(call).cloned().unwrap_or_default();
                let output = event.payload["output"].as_str().unwrap_or_default();
                entries.push(LogEntry::new(
                    MessageKind::Tool,
                    format!(
                        "{name} {} → {}",
                        tools::cut(&arguments, 300),
                        hearth_optchat::cap_text(output, MEMORY_TOOL_CHARS)
                    ),
                    event.at_unix,
                ));
            }
            "verify.failed" => entries.push(LogEntry::new(
                MessageKind::Tool,
                format!(
                    "verify `{}` failed: {}",
                    event.payload["command"].as_str().unwrap_or_default(),
                    hearth_optchat::cap_text(
                        event.payload["output"].as_str().unwrap_or_default(),
                        MEMORY_TOOL_CHARS
                    )
                ),
                event.at_unix,
            )),
            _ => {}
        }
    }
    entries
}

/// Child results stay in the journal; the model sees the parent exec result.
fn script_child_ids(events: &[StoredEvent]) -> HashSet<&str> {
    events
        .iter()
        .filter(|event| event.actor_kind == "system" && event.kind == "script.child.proposed")
        .filter_map(|event| event.payload["call_id"].as_str())
        .collect()
}

pub(super) fn usage_json(usage: &crate::models::Usage) -> Value {
    json!({
        "input_tokens": usage.input_tokens,
        "output_tokens": usage.output_tokens,
        "cache_read_tokens": usage.cache_read_tokens,
        "cache_write_tokens": usage.cache_write_tokens,
        "cost_micros": usage.cost_micros,
    })
}

/// Reply room a request leaves in the window. Anthropic gets its output
/// limit (it is sent and enforced); other servers are not sent one, so at
/// least this much room is kept, or the output limit if smaller.
const REPLY_RESERVE: u64 = 1024;

/// Why a request of `estimate` tokens cannot go to `model`: it would not
/// leave room for a reply in the model's window. A server cut such a prompt
/// silently (Ollama shifts the context and drops its start).
async fn window_refusal(model: &Model, estimate: u64) -> Option<String> {
    let window = model.window().await?;
    let limit = u64::from(model.config.max_output_tokens);
    let reserve = if model.config.kind == crate::models::ModelKind::Anthropic {
        limit
    } else {
        limit.min(REPLY_RESERVE)
    };
    (estimate + reserve > window.tokens).then(|| {
        format!(
            "the request needs about {estimate} tokens, and {reserve} more for the reply, but model {} has a {}-token context window ({}); raise the server's context length (Ollama: OLLAMA_CONTEXT_LENGTH; llama.cpp: -c) or use a model with a larger window",
            model.config.name, window.tokens, window.source
        )
    })
}

#[cfg(test)]
mod script_transcript_tests {
    use super::*;

    fn event(seq: i64, kind: &str, payload: Value) -> StoredEvent {
        StoredEvent {
            seq,
            at_unix: seq,
            actor_kind: "system".into(),
            actor_user: None,
            kind: kind.into(),
            payload,
            machine_seq: seq,
        }
    }

    #[test]
    fn child_results_stay_out_of_model_messages_and_memory() {
        let events = vec![
            event(
                1,
                "assistant.message",
                json!({"text":"", "tool_calls":[{"id":"parent", "name":"exec", "arguments":"{}"}]}),
            ),
            event(
                2,
                "script.child.proposed",
                json!({"parent_call_id":"parent", "call_id":"child"}),
            ),
            event(
                3,
                "tool.result",
                json!({"call_id":"child", "output":"nested", "is_error":false}),
            ),
            event(
                4,
                "tool.result",
                json!({"call_id":"parent", "output":"finished", "is_error":false}),
            ),
        ];
        let messages = run_messages(&events, &HashMap::new());
        assert_eq!(messages.len(), 2);
        assert_eq!(messages[0].tool_calls[0].id, "parent");
        assert_eq!(messages[1].tool_call_id.as_deref(), Some("parent"));
        let entries = turn_entries("request", 0, &events);
        let tools: Vec<_> = entries
            .iter()
            .filter(|entry| entry.kind == MessageKind::Tool)
            .collect();
        assert_eq!(tools.len(), 1);
        assert!(tools[0].text.as_deref().unwrap().starts_with("exec "));
    }
}
