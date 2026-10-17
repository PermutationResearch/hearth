//! A run: the loop of model calls and tool calls until an answer, and how
//! it ends (answer, memory and release in one transaction).

use super::*;

impl Threads {
    pub(super) async fn drive(
        &self,
        id: Uuid,
        cancelled: &mut watch::Receiver<Option<Principal>>,
    ) -> Result<Ending> {
        let thread = self.thread(id).await?;
        let Some(run) = self.open_run(id).await? else {
            return Ok(Ending::Nothing);
        };
        let user = thread.started_by;
        let model = self.inner.models.get(&thread.model).ok_or_else(|| {
            Error::Invalid(format!("model {} is no longer configured", thread.model))
        })?;
        let mut tree = {
            let client = self.inner.pool.get().await?;
            memory::load(&**client, id, self.inner.limits).await?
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
        // The memory does not change during a run, so this is the view the
        // run started with, byte for byte.
        let view = render(&tree)?;
        let specs = self.specs();
        let definitions = tools::definitions(&specs);
        loop {
            if let Some(ending) = self
                .resolve_calls(&thread, started_seq, &specs, cancelled)
                .await?
            {
                return Ok(ending);
            }
            let run = self
                .open_run(id)
                .await?
                .ok_or_else(|| Error::Internal("the open run went away".into()))?;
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
            let mut messages = vec![
                ChatMessage::text(ChatRole::System, thread.system()),
                ChatMessage::text(ChatRole::User, format!("{view}\n\n{}", run.text)),
            ];
            messages.extend(run_messages(&run.events));
            let call = self
                .ledger_start(&thread, user, "turn", &thread.model)
                .await?;
            let publisher = self.clone();
            let mut on_delta = move |delta: &str| {
                publisher.publish(
                    id,
                    Live::Delta {
                        text: delta.to_owned(),
                    },
                );
            };
            let key = format!("thread-{id}:{call}");
            let reply = tokio::select! {
                reply = model.converse(messages, definitions.clone(), &key, &mut on_delta) => reply,
                by = wait_cancelled(cancelled) => {
                    self.ledger_finish(call, ledger::Outcome::Cancelled, None, None).await?;
                    return Ok(Ending::Cancelled(by));
                }
            };
            let reply = match reply {
                Ok(reply) => reply,
                Err(error) => {
                    self.ledger_finish(call, ledger::Outcome::Error, None, Some(&error))
                        .await?;
                    self.friction_now(
                        &thread,
                        None,
                        &Friction {
                            kind: "model_error",
                            category: "model",
                            summary: "a model call failed".into(),
                            detail: tools::cut(&error, 1500),
                        },
                    )
                    .await;
                    return Ok(Ending::Failed(format!("the model call failed: {error}")));
                }
            };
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

    /// Store a model reply: the ledger row, the tokens, the message and, for
    /// each tool call, its row. One transaction.
    pub(super) async fn record_reply(
        &self,
        thread: &Thread,
        started_seq: i64,
        call: i64,
        reply: crate::models::Reply,
    ) -> Result<()> {
        let specs = self.specs();
        let mut client = self.inner.pool.get().await?;
        let tx = client.transaction().await?;
        lock(&*tx, thread.id).await?;
        ledger::finish(&*tx, call, ledger::Outcome::Ok, Some(&reply.usage), None).await?;
        add_usage(&*tx, thread.id, reply.usage.total_tokens).await?;
        let event = insert_event(
            &*tx,
            thread.id,
            &Principal::System,
            "assistant.message",
            json!({
                "text": reply.text,
                "truncated": reply.truncated,
                "tool_calls": reply.tool_calls.iter().map(|c| json!({
                    "id": c.id, "name": c.name, "arguments": c.arguments,
                })).collect::<Vec<_>>(),
                "usage": usage_json(&reply.usage),
            }),
        )
        .await?;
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
        tx.commit().await?;
        self.publish(thread.id, Live::Event(event));
        Ok(())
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
        lock(&*tx, id).await?;
        let mut published = Vec::new();
        let mut final_text = None;
        if let Some((call, reply)) = &reply {
            ledger::finish(&*tx, *call, ledger::Outcome::Ok, Some(&reply.usage), None).await?;
            add_usage(&*tx, id, reply.usage.total_tokens).await?;
            published.push(
                insert_event(
                    &*tx,
                    id,
                    &Principal::System,
                    "assistant.message",
                    json!({
                        "text": reply.text,
                        "truncated": reply.truncated,
                        "tool_calls": [],
                        "usage": usage_json(&reply.usage),
                    }),
                )
                .await?,
            );
            final_text = Some(reply.text.clone());
        }
        if let Some((command, output)) = &verified {
            published.push(
                insert_event(
                    &*tx,
                    id,
                    &Principal::System,
                    "verify.passed",
                    json!({"command": command, "output": output}),
                )
                .await?,
            );
        }
        let mut tree = memory::load(&*tx, id, self.inner.limits).await?;
        let mut entries = memory_entries(&run.text, &run.events);
        if let Some(text) = &final_text
            && !text.is_empty()
        {
            entries.push(LogEntry::new(MessageKind::Talk, text.clone(), now()));
        }
        memory::append(&*tx, id, &mut tree, entries).await?;
        published
            .push(insert_event(&*tx, id, &Principal::System, "turn.completed", json!({})).await?);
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
                &*tx,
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
                &[&id, &self.inner.instance],
            )
            .await?;
        if released != 1 {
            // Another control plane took the thread over; its run wins.
            return Err(Error::Conflict("this run lost its lease".into()));
        }
        tx.commit().await?;
        for event in published {
            self.publish(id, Live::Event(event));
        }
        Ok(Ending::Completed)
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
            {
                let client = self.inner.pool.get().await?;
                for resolved in &plan.verbatim {
                    memory::save_node(&**client, thread.id, resolved).await?;
                }
                if !plan.verbatim.is_empty() {
                    memory::save_view(&**client, thread.id, tree).await?;
                }
            }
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
                let request = tree
                    .request(part)
                    .ok_or_else(|| Error::Internal(format!("no sources for {part:?}")))?;
                let call = self
                    .ledger_start(thread, user, "compress", &compressor.config.name)
                    .await?;
                let key = format!("thread-{}:{call}", thread.id);
                let mut ignore = |_: &str| {};
                let reply = tokio::select! {
                    reply = compressor.complete(request.system, &request.user, &key, &mut ignore) => reply,
                    by = wait_cancelled(cancelled) => {
                        self.ledger_finish(call, ledger::Outcome::Cancelled, None, None).await?;
                        return Ok(Some(Ending::Cancelled(by)));
                    }
                };
                let resolved = match reply {
                    Ok(reply) => {
                        self.ledger_finish(call, ledger::Outcome::Ok, Some(&reply.usage), None)
                            .await?;
                        self.add_tokens(thread.id, reply.usage.total_tokens).await?;
                        let (line, source) = tree.line_from_reply(part, &reply.text);
                        tree.resolve(part, line, source)
                    }
                    Err(error) => {
                        self.ledger_finish(call, ledger::Outcome::Error, None, Some(&error))
                            .await?;
                        let count = failures.entry(part).or_default();
                        *count += 1;
                        if *count < FALLBACK_AFTER_FAILURES {
                            tokio::time::sleep(Duration::from_millis(50 * u64::from(*count))).await;
                            continue;
                        }
                        self.friction_now(
                            thread,
                            None,
                            &Friction {
                                kind: "compressor_fallback",
                                category: "model",
                                summary:
                                    "a memory summary fell back to a cut after repeated failures"
                                        .into(),
                                detail: tools::cut(&error, 1500),
                            },
                        )
                        .await;
                        tree.give_up(part)
                    }
                };
                let client = self.inner.pool.get().await?;
                memory::save_node(&**client, thread.id, &resolved).await?;
                memory::save_view(&**client, thread.id, tree).await?;
            }
        }
    }

    /// Record how a run stopped (other than completing), put what happened
    /// into memory when the run is over, and let go of the thread.
    pub(super) async fn finish(&self, id: Uuid, ending: Ending) -> Result<()> {
        let thread = self.thread(id).await?;
        let (kind, actor, payload, state) = match &ending {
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
                        &[&id, &self.inner.instance],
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
        };
        let run = self.open_run(id).await?;
        let mut client = self.inner.pool.get().await?;
        let tx = client.transaction().await?;
        let current: String = tx
            .query_one("SELECT state FROM threads WHERE id = $1 FOR UPDATE", &[&id])
            .await?
            .get(0);
        if matches!(ending, Ending::CancelledWaiting(_)) && current != "waiting_approval" {
            return Err(Error::Conflict("no turn is running in this thread".into()));
        }
        tx.execute(
            "UPDATE thread_tool_calls SET state = 'cancelled', finished_at = clock_timestamp()
              WHERE thread_id = $1 AND state IN ('proposed', 'pending_approval', 'approved')",
            &[&id],
        )
        .await?;
        if let Some(run) = &run {
            // The person said it, and what the agent did happened: the
            // memory keeps it even without an answer.
            let mut tree = memory::load(&*tx, id, self.inner.limits).await?;
            memory::append(&*tx, id, &mut tree, memory_entries(&run.text, &run.events)).await?;
        }
        let event = insert_event(&*tx, id, &actor, kind, payload).await?;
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
                &*tx,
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
            "UPDATE threads SET state = $3, lease_owner = NULL, lease_expires_at = NULL,
                    updated_at = clock_timestamp()
              WHERE id = $1 AND (lease_owner = $2 OR lease_owner IS NULL)",
            &[&id, &self.inner.instance, &state],
        )
        .await?;
        tx.commit().await?;
        self.publish(id, Live::Event(event));
        Ok(())
    }

    /// Cancel a run that waits for approval (no task holds it).
    pub(super) async fn end_waiting(&self, thread: &Thread, who: &Principal) -> Result<()> {
        self.finish(thread.id, Ending::CancelledWaiting(Some(who.clone())))
            .await
    }

    /// Whether this thread, or a thread it is a subagent of, has used its
    /// token budget.
    pub(super) async fn budget_spent(&self, id: Uuid) -> Result<bool> {
        let client = self.inner.pool.get().await?;
        Ok(client
            .query_one(
                "WITH RECURSIVE chain AS (
                     SELECT id, parent_thread_id, token_budget, tokens_used FROM threads WHERE id = $1
                     UNION ALL
                     SELECT t.id, t.parent_thread_id, t.token_budget, t.tokens_used
                       FROM threads t JOIN chain c ON t.id = c.parent_thread_id)
                 SELECT coalesce(bool_or(token_budget IS NOT NULL AND tokens_used >= token_budget), false)
                   FROM chain",
                &[&id],
            )
            .await?
            .get(0))
    }

    pub(super) async fn add_tokens(&self, id: Uuid, tokens: i64) -> Result<()> {
        let client = self.inner.pool.get().await?;
        add_usage(&**client, id, tokens).await
    }

    pub(super) async fn ledger_start(
        &self,
        thread: &Thread,
        user: Uuid,
        purpose: &str,
        model: &str,
    ) -> Result<i64> {
        let client = self.inner.pool.get().await?;
        ledger::start(
            &**client,
            CallFor {
                thread: thread.id,
                team: thread.team_id,
                machine: thread.machine_id,
                user,
                purpose,
                model,
                owner: &self.inner.instance,
            },
        )
        .await
    }

    pub(super) async fn ledger_finish(
        &self,
        call: i64,
        outcome: ledger::Outcome,
        usage: Option<&crate::models::Usage>,
        error: Option<&str>,
    ) -> Result<()> {
        let client = self.inner.pool.get().await?;
        ledger::finish(&**client, call, outcome, usage, error).await
    }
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

/// The run's steps as model messages, from its journal: replies, tool
/// results and failed checks, in order.
pub(super) fn run_messages(events: &[StoredEvent]) -> Vec<ChatMessage> {
    let mut messages = Vec::new();
    for event in events {
        match event.kind.as_str() {
            "assistant.message" => {
                let mut message = ChatMessage::text(
                    ChatRole::Assistant,
                    event.payload["text"].as_str().unwrap_or_default(),
                );
                message.tool_calls = reply_calls(&event.payload);
                messages.push(message);
            }
            "tool.result" => {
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

/// What a run leaves in the thread memory: the message, then each step.
pub(super) fn memory_entries(text: &str, events: &[StoredEvent]) -> Vec<LogEntry> {
    let mut entries = vec![LogEntry::new(MessageKind::User, text, now())];
    let mut names: HashMap<String, (String, String)> = HashMap::new();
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

pub(super) fn usage_json(usage: &crate::models::Usage) -> Value {
    json!({
        "input_tokens": usage.input_tokens,
        "output_tokens": usage.output_tokens,
        "cache_read_tokens": usage.cache_read_tokens,
        "cache_write_tokens": usage.cache_write_tokens,
        "cost_micros": usage.cost_micros,
    })
}
