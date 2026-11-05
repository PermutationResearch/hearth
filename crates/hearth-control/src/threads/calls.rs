//! Tool calls: approval by mode, running them in the machine over SSH (or
//! here, for the memory tools), the verify check, and friction capture.

use super::*;
use crate::authz::{self, Decision, Subject};
use crate::improvement::FailureClass;
use crate::registry;

/// Keep membership and the explicit grant stable until admission commits.
pub(super) async fn starter_access(
    client: &impl GenericClient,
    thread: &Thread,
) -> Result<Option<Ending>> {
    // A delegated child, successor, or teammate ask must not outlive the
    // routine session that ultimately authorized the work.
    if thread.routine_id.is_some()
        || thread.parent_thread_id.is_some()
        || thread.predecessor_thread_id.is_some()
        || thread.teammate_id.is_some()
    {
        let ancestors = client
            .query(
                "WITH RECURSIVE ancestry(id) AS (
                 SELECT $1::uuid
                 UNION
                 SELECT links.id FROM ancestry a
                   JOIN threads t ON t.id = a.id
                   LEFT JOIN teammate_asks ask ON ask.id = t.teammate_ask_id
                   CROSS JOIN LATERAL (VALUES (t.parent_thread_id), (t.predecessor_thread_id),
                                              (ask.source_thread)) AS links(id)
                  WHERE links.id IS NOT NULL
             )
             SELECT f.authority_session_id, t.started_by FROM ancestry a
               JOIN threads t ON t.id = a.id
               JOIN routine_firings f ON f.id = t.routine_firing_id",
                &[&thread.id],
            )
            .await?;
        for ancestor in ancestors {
            let session: Option<uuid::Uuid> = ancestor.get(0);
            let starter: uuid::Uuid = ancestor.get(1);
            let live = match session {
                Some(session) => client
                    .query_opt(
                        "SELECT id FROM sessions WHERE id = $1 AND user_id = $2
                       AND revoked_at IS NULL AND expires_at > clock_timestamp() FOR SHARE",
                        &[&session, &starter],
                    )
                    .await?
                    .is_some(),
                None => false,
            };
            if !live {
                return Ok(Some(Ending::AccessLost(lost(
                    "the routine's authorizing session ended",
                ))));
            }
        }
    }
    let row = client
        .query_opt(
            "SELECT tm.role, g.role FROM team_members tm
               JOIN machine_grants g ON g.user_id=tm.user_id AND g.machine_id=$2
               JOIN machines m ON m.id=g.machine_id AND m.team_id=tm.team_id
              WHERE tm.team_id=$1 AND tm.user_id=$3
                AND NOT EXISTS (SELECT 1 FROM machine_accounts a
                                 WHERE a.machine_id=$2 AND a.reprovision_required)
              FOR SHARE OF tm, g",
            &[&thread.team_id, &thread.machine_id, &thread.started_by],
        )
        .await?;
    let allowed = row.is_some_and(|row| {
        let subject = Subject {
            team_role: Some(registry::parse_team_role(row.get(0))),
            machine_role: Some(registry::parse_machine_role(row.get(1))),
            ..Subject::default()
        };
        authz::authorize(&subject, Action::MessageThread) == Decision::Allow
    });
    Ok((!allowed).then(|| Ending::AccessLost(lost("machine execution access was revoked"))))
}

/// What recovery found for a detached call ([`Threads::reattach`]).
enum Collected {
    /// Its result is recorded; the run stops when there is an ending.
    Ended(Option<Ending>),
    /// Its result cannot be known: why, for the `uncertain` result.
    Lost(String),
}

impl Threads {
    /// Work through the run's tool calls that are not finished, in order.
    /// Returns an ending when the run must stop (a call waits for a person,
    /// the starter lost access, a cancel).
    pub(super) async fn resolve_calls(
        &self,
        thread: &Thread,
        started_seq: i64,
        specs: &[Spec],
        cancelled: &mut watch::Receiver<Option<Principal>>,
    ) -> Result<Option<Ending>> {
        self.resolve_selected_calls(thread, started_seq, specs, cancelled, None)
            .await
    }

    /// Resolve a nested call without scanning its still-running parent or siblings.
    #[cfg(feature = "script-exec")]
    pub(super) async fn resolve_child_call(
        &self,
        thread: &Thread,
        started_seq: i64,
        call_id: &str,
        specs: &[Spec],
        cancelled: &mut watch::Receiver<Option<Principal>>,
    ) -> Result<Option<Ending>> {
        self.resolve_selected_calls(thread, started_seq, specs, cancelled, Some(call_id))
            .await
    }

    async fn resolve_selected_calls(
        &self,
        thread: &Thread,
        started_seq: i64,
        specs: &[Spec],
        cancelled: &mut watch::Receiver<Option<Principal>>,
        selected: Option<&str>,
    ) -> Result<Option<Ending>> {
        let calls = {
            let mut client = self.inner.pool.get().await?;
            let tx = client.transaction().await?;
            lock(&tx, thread.id).await?;
            if let Some(ending) = starter_access(&tx, thread).await? {
                return Ok(Some(ending));
            }
            let uncertain: bool = tx.query_one(
                "SELECT EXISTS (SELECT 1 FROM thread_events WHERE thread_id=$1 AND seq>$2 AND kind='tool.result' AND payload->>'reconciliation_required'='true')",
                &[&thread.id, &started_seq],
            ).await?.get(0);
            if uncertain {
                return Ok(Some(Ending::Failed(RECONCILIATION.into())));
            }
            let calls = tx
                .query(
                    "SELECT c.call_id, c.tool, c.arguments, c.state,
                            coalesce(e.payload->>'truncated' = 'true', false),
                            coalesce(e.payload->>'filtered' = 'true', false)
                       FROM thread_tool_calls c
                       LEFT JOIN thread_events e ON e.thread_id = c.thread_id AND e.seq = c.reply_seq
                      WHERE c.thread_id = $1 AND c.run_seq = $2
                        AND c.state IN ('proposed', 'pending_approval', 'approved', 'running')
                        AND ($3::text IS NULL OR c.call_id = $3)
                        AND ($3::text IS NOT NULL OR e.kind IS DISTINCT FROM 'script.child.proposed')
                      ORDER BY c.reply_seq, c.position",
                    &[&thread.id, &started_seq, &selected],
                )
                .await?;
            tx.commit().await?;
            calls
        };
        for row in calls {
            let client = self.inner.pool.get().await?;
            if let Some(by) = requested_cancel(&*client, thread.id)
                .await?
                .or_else(|| cancelled.borrow().clone())
            {
                return Ok(Some(Ending::Cancelled(Some(by))));
            }
            drop(client);
            let call_id: String = row.get(0);
            let tool: String = row.get(1);
            let arguments: Value = row.get(2);
            let state: String = row.get(3);
            let cut_off: bool = row.get(4);
            let filtered: bool = row.get(5);
            match state.as_str() {
                "running" => {
                    #[cfg(feature = "script-exec")]
                    if selected.is_none() && tool == "exec" && self.script_exec_enabled() {
                        if let Some(ending) = Box::pin(self.drive_script_exec(
                            thread,
                            &call_id,
                            &arguments,
                            started_seq,
                            specs,
                            cancelled,
                        ))
                        .await?
                        {
                            return Ok(Some(ending));
                        }
                        continue;
                    }
                    // Its control plane stopped mid-call. A detached one is
                    // collected from the machine; one that only reads runs
                    // again (tools::Replay); any other never does.
                    let lost = match self
                        .reattach(thread, &call_id, &tool, &arguments, cancelled)
                        .await?
                    {
                        Some(Collected::Ended(None)) => continue,
                        Some(Collected::Ended(Some(ending))) => return Ok(Some(ending)),
                        Some(Collected::Lost(why)) => Some(why),
                        None => None,
                    };
                    if lost.is_none() {
                        match self.interrupted(thread, &call_id, &tool, specs).await? {
                            tools::Interrupted::RunAgain(attempt) => {
                                if let Some(ending) = self
                                    .run_again(
                                        thread, &call_id, &tool, &arguments, attempt, specs,
                                        cancelled,
                                    )
                                    .await?
                                {
                                    return Ok(Some(ending));
                                }
                                continue;
                            }
                            tools::Interrupted::GiveUp => {
                                let seq = self
                                    .call_result(
                                        thread,
                                        &call_id,
                                        &tool,
                                        "failed",
                                        &Outcome::error(REPLAY_LIMIT),
                                    )
                                    .await?;
                                self.friction_now(
                                    thread,
                                    Some(seq),
                                    &Friction {
                                        kind: "replay_limit",
                                        category: "environment",
                                        summary: "a call that only reads was cut short by restarts too often to run again".into(),
                                        detail: format!("{tool} {}", tools::cut(&arguments.to_string(), 300)),
                                    },
                                )
                                .await;
                                continue;
                            }
                            tools::Interrupted::Uncertain => {}
                        }
                    }
                    let mut text = match &lost {
                        Some(why) => format!("{UNCERTAIN} It ran detached, but {why}."),
                        None => UNCERTAIN.to_owned(),
                    };
                    // A trial's copy never outlives its call.
                    if tool == tools::try_in_clone::NAME {
                        text.push_str(&self.end_lost_trial(thread, &call_id).await);
                    }
                    if tool == tools::expose_port::NAME {
                        text.push_str(&self.lost_preview(thread, &call_id).await);
                    }
                    if tool == tools::publish_port::NAME {
                        text.push_str(&self.lost_route(thread, &call_id).await);
                    }
                    let seq = self
                        .call_result(
                            thread,
                            &call_id,
                            &tool,
                            "uncertain",
                            &Outcome::uncertain(text),
                        )
                        .await?;
                    self.friction_now(
                        thread,
                        Some(seq),
                        &Friction {
                            kind: "uncertain",
                            category: "environment",
                            summary: "a tool call was cut short by a control plane restart".into(),
                            detail: format!("{tool} {}", tools::cut(&arguments.to_string(), 300)),
                        },
                    )
                    .await;
                    return Ok(Some(Ending::Failed(RECONCILIATION.into())));
                }
                "pending_approval" => {
                    // Found on resume: the pause was recorded but the thread
                    // was running again (recovery).
                    let mut client = self.inner.pool.get().await?;
                    let tx = client.transaction().await?;
                    lock(&tx, thread.id).await?;
                    self.pause(&tx, thread.id).await?;
                    tx.commit().await?;
                    return Ok(Some(Ending::WaitingApproval));
                }
                "approved" => {
                    if let Some(ending) = self
                        .execute(thread, &call_id, &tool, &arguments, specs, cancelled)
                        .await?
                    {
                        return Ok(Some(ending));
                    }
                }
                _ if cut_off => {
                    // A25: the reply stopped at the output-token limit, so
                    // these arguments may be incomplete. Never admitted.
                    let seq = self
                        .call_result(
                            thread,
                            &call_id,
                            &tool,
                            "failed",
                            &Outcome::error(super::run::cut_off_call(&tool)),
                        )
                        .await?;
                    self.friction_now(
                        thread,
                        Some(seq),
                        &Friction {
                            kind: "truncated_call",
                            category: "model",
                            summary: "a tool call came in a reply cut off at its token limit"
                                .into(),
                            detail: tool.clone(),
                        },
                    )
                    .await;
                    continue;
                }
                _ if filtered => {
                    // The provider's content filter cut into the reply, so
                    // these arguments may be incomplete too. Never admitted.
                    let seq = self
                        .call_result(
                            thread,
                            &call_id,
                            &tool,
                            "failed",
                            &Outcome::error(hearth_agent_transport::filtered_call(&tool)),
                        )
                        .await?;
                    self.friction_now(
                        thread,
                        Some(seq),
                        &Friction {
                            kind: "filtered_call",
                            category: "model",
                            summary: "a tool call came in a reply the provider's filter cut into"
                                .into(),
                            detail: tool.clone(),
                        },
                    )
                    .await;
                    continue;
                }
                _ => {
                    let Some(_) = specs.iter().find(|s| s.name == tool) else {
                        let seq = self
                            .call_result(
                                thread,
                                &call_id,
                                &tool,
                                "failed",
                                &Outcome::error(format!("There is no tool called {tool}.")),
                            )
                            .await?;
                        self.friction_now(
                            thread,
                            Some(seq),
                            &Friction {
                                kind: "bad_call",
                                category: "model",
                                summary: "the model called a tool that does not exist".into(),
                                detail: tool.clone(),
                            },
                        )
                        .await;
                        continue;
                    };
                    if arguments.get("_unparsed").is_some() {
                        let seq = self
                            .call_result(
                                thread,
                                &call_id,
                                &tool,
                                "failed",
                                &Outcome::error("The arguments were not valid JSON."),
                            )
                            .await?;
                        self.friction_now(
                            thread,
                            Some(seq),
                            &Friction {
                                kind: "bad_call",
                                category: "model",
                                summary: "the model sent tool arguments that are not JSON".into(),
                                detail: tools::cut(&arguments.to_string(), 500),
                            },
                        )
                        .await;
                        continue;
                    }
                    // A malformed question goes back to the agent at once
                    // rather than waiting for a person who cannot answer it.
                    if tool == "ask"
                        && let Err(why) = super::questions::validate(&arguments)
                    {
                        self.call_result(thread, &call_id, &tool, "failed", &Outcome::error(why))
                            .await?;
                        continue;
                    }
                    if let Some(ending) = self
                        .execute(thread, &call_id, &tool, &arguments, specs, cancelled)
                        .await?
                    {
                        return Ok(Some(ending));
                    }
                }
            }
        }
        Ok(None)
    }

    /// Run one call and record its result.
    #[tracing::instrument(
        name = "execute_tool",
        skip_all,
        fields(
            otel.name = %format!("execute_tool {tool}"),
            otel.status_code = tracing::field::Empty,
            gen_ai.operation.name = "execute_tool",
            gen_ai.tool.name = %tool,
            gen_ai.tool.call.id = %call_id,
            gen_ai.conversation.id = %thread.id,
            hearth.tool.outcome = tracing::field::Empty,
        )
    )]
    pub(super) async fn execute(
        &self,
        thread: &Thread,
        call_id: &str,
        tool: &str,
        arguments: &Value,
        specs: &[Spec],
        cancelled: &mut watch::Receiver<Option<Principal>>,
    ) -> Result<Option<Ending>> {
        thread.require_workspace()?;
        let spec = specs
            .iter()
            .find(|s| s.name == tool)
            .ok_or_else(|| Error::Internal(format!("no tool {tool}")))?;
        // Capacity waits happen before final validation and admission. A
        // queued call must see the latest access and approval rules.
        #[cfg(feature = "script-exec")]
        let gateway_permit = if let Some(gateway) = self.gateway_for(thread, tool) {
            let reservation = if cancelled.borrow().is_some() {
                None
            } else {
                tokio::select! {
                    biased;
                    _ = cancelled.changed() => None,
                    permit = gateway.reserve(super::script_gateway::GatewayScope::thread(thread), tool) => Some(permit),
                }
            };
            let Some(permit) = reservation else {
                let by = cancelled.borrow().clone();
                let mut outcome = Outcome::error("Gateway call cancelled before dispatch.");
                outcome.cancelled = true;
                self.call_result(thread, call_id, tool, "cancelled", &outcome)
                    .await?;
                return Ok(Some(Ending::Cancelled(by)));
            };
            let Some(permit) = permit else {
                self.call_result(
                    thread,
                    call_id,
                    tool,
                    "denied",
                    &Outcome::error("Gateway is no longer available."),
                )
                .await?;
                return Ok(None);
            };
            Some(permit)
        } else {
            None
        };
        // Validate before the transaction's final access and policy checks, so
        // a slow schema check cannot leave an admitted call with stale rules.
        #[cfg(feature = "script-exec")]
        if let Some(gateway) = self.gateway_for(thread, tool)
            && !gateway.validate(
                super::script_gateway::GatewayScope::thread(thread),
                tool,
                arguments,
            )
        {
            self.call_result(
                thread,
                call_id,
                tool,
                "denied",
                &Outcome::error(
                    "Gateway arguments are invalid or the tool is no longer available.",
                ),
            )
            .await?;
            return Ok(None);
        }
        let pinned = {
            let mut client = self.inner.pool.get().await?;
            let tx = client.transaction().await?;
            lock(&tx, thread.id).await?;
            if let Some(by) = requested_cancel(&tx, thread.id)
                .await?
                .or_else(|| cancelled.borrow().clone())
            {
                #[cfg(feature = "script-exec")]
                if gateway_permit.is_some() {
                    tx.execute(
                        "UPDATE thread_tool_calls SET state='cancelled', finished_at=clock_timestamp() WHERE thread_id=$1 AND call_id=$2",
                        &[&thread.id, &call_id],
                    ).await?;
                    let event = insert_event(&tx, thread.id, &Principal::System, "tool.result", json!({
                        "call_id": call_id, "tool": tool, "state": "cancelled", "is_error": true,
                        "output": "Gateway call cancelled before dispatch.", "reconciliation_required": false,
                    })).await?;
                    tx.commit().await?;
                    self.publish(thread.id, Live::Event(event));
                }
                return Ok(Some(Ending::Cancelled(Some(by))));
            }
            let row = tx.query_one(
                "SELECT t.mode, c.state, t.state FROM threads t JOIN thread_tool_calls c ON c.thread_id = t.id WHERE t.id = $1 AND c.call_id = $2",
                &[&thread.id, &call_id],
            ).await?;
            let mode: String = row.get(0);
            let state: String = row.get(1);
            if row.get::<_, String>(2) != "running"
                || !matches!(state.as_str(), "proposed" | "approved")
            {
                return Err(Error::Conflict(
                    "this tool call is no longer admissible".into(),
                ));
            }
            if let Some(ending) = starter_access(&tx, thread).await? {
                return Ok(Some(ending));
            }
            // The team's approval rules are read at each call, as the mode is,
            // so a rule added or removed applies from the next call
            // (docs/plans/approval-rules.md). A deny is checked again for an
            // approved call: an approval cannot outrun a later deny.
            let rules = crate::approval_rules::active(&tx, thread.team_id).await?;
            let admission = tools::decide(spec, &mode, arguments, &rules);
            if let tools::Admission::Refuse(rule) = admission {
                let events = refuse_by_rule(&tx, thread, call_id, tool, rule).await?;
                tx.commit().await?;
                for event in events {
                    self.publish(thread.id, Live::Event(event));
                }
                tracing::Span::current().record("hearth.tool.outcome", "denied");
                return Ok(None);
            }
            if state != "approved"
                && let tools::Admission::Wait(held_by) = admission
            {
                tx.execute(
                    "UPDATE thread_tool_calls SET state = 'pending_approval'
                      WHERE thread_id = $1 AND call_id = $2",
                    &[&thread.id, &call_id],
                )
                .await?;
                self.pause(&tx, thread.id).await?;
                let mut pending = json!({
                    "call_id": call_id, "tool": tool, "arguments": arguments,
                    "class": spec.class.as_str(), "mode": mode,
                });
                let mut waiting = json!({
                    "agent": thread.id, "title": thread.title, "call_id": call_id,
                    "tool": tool, "arguments": arguments,
                });
                let mut body = format!("{tool}: {arguments}");
                if let Some(rule) = held_by {
                    pending["rule"] = rule.to_json();
                    waiting["rule"] = rule.to_json();
                    body = format!(
                        "Held by the team's rule #{} ({}): {}. {body}",
                        rule.id,
                        rule.summary(),
                        rule.reason.trim_end_matches('.')
                    );
                }
                let event =
                    insert_event(&tx, thread.id, &Principal::System, "tool.pending", pending)
                        .await?;
                notifications::notify(
                    &tx,
                    notifications::Note {
                        user: thread.started_by,
                        team: Some(thread.team_id),
                        kind: "approval",
                        title: if tool == "ask" {
                            format!("\"{}\" has a question for you", thread.title)
                        } else {
                            format!("\"{}\" waits for your decision", thread.title)
                        },
                        body: match arguments["questions"][0]["question"].as_str() {
                            Some(question) if tool == "ask" => tools::cut(question, 300),
                            _ => tools::cut(&body, 300),
                        },
                        thread: Some(thread.id),
                        teammate: thread.teammate_id,
                        routine: None,
                    },
                )
                .await?;
                tx.commit().await?;
                self.publish(thread.id, Live::Event(event));
                // A subagent's approval shows in its parent too (T-D7).
                if let Some(parent) = thread.parent_thread_id {
                    self.append(parent, &Principal::System, "agent.waiting", waiting)
                        .await?;
                }
                tracing::Span::current().record("hearth.tool.outcome", "pending_approval");
                return Ok(Some(Ending::WaitingApproval));
            }
            // Run without approval only because it reads: run it pinned.
            let pinned = state != "approved" && tools::reads_unasked(spec, &mode, arguments);
            tx.execute(
                "UPDATE thread_tool_calls SET state = 'running', started_at = clock_timestamp()
                  WHERE thread_id = $1 AND call_id = $2 AND state IN ('proposed', 'approved')",
                &[&thread.id, &call_id],
            )
            .await?;
            let mut started = json!({
                "call_id": call_id, "tool": tool, "arguments": arguments,
                "replay": spec.replay_on_restart().as_str(),
            });
            // Recovery collects such a call from the machine (`reattach`).
            if self.detaches(tool, pinned) {
                started["detached"] = json!(true);
            }
            let event =
                insert_event(&tx, thread.id, &Principal::System, "tool.started", started).await?;
            tx.commit().await?;
            self.publish(thread.id, Live::Event(event));
            pinned
        };
        #[cfg(feature = "script-exec")]
        if tool == "exec" && self.script_exec_enabled() {
            let run_seq: i64 = self
                .inner
                .pool
                .get()
                .await?
                .query_one(
                    "SELECT run_seq FROM thread_tool_calls WHERE thread_id=$1 AND call_id=$2",
                    &[&thread.id, &call_id],
                )
                .await?
                .get(0);
            return Box::pin(
                self.drive_script_exec(thread, call_id, arguments, run_seq, specs, cancelled),
            )
            .await;
        }
        self.run_admitted(
            thread,
            call_id,
            tool,
            arguments,
            spec,
            pinned,
            #[cfg(feature = "script-exec")]
            gateway_permit,
            cancelled,
        )
        .await
    }

    /// Run again a call that only reads, which its control plane stopped in
    /// the middle of: replay `attempt`, from 1. Journaled as `tool.replayed`
    /// and, as every run of a call is, `tool.started`.
    #[allow(clippy::too_many_arguments)]
    #[tracing::instrument(
        name = "execute_tool",
        skip_all,
        fields(
            otel.name = %format!("execute_tool {tool}"),
            otel.status_code = tracing::field::Empty,
            gen_ai.operation.name = "execute_tool",
            gen_ai.tool.name = %tool,
            gen_ai.tool.call.id = %call_id,
            gen_ai.conversation.id = %thread.id,
            hearth.tool.outcome = tracing::field::Empty,
            hearth.tool.replay = attempt,
        )
    )]
    async fn run_again(
        &self,
        thread: &Thread,
        call_id: &str,
        tool: &str,
        arguments: &Value,
        attempt: i64,
        specs: &[Spec],
        cancelled: &mut watch::Receiver<Option<Principal>>,
    ) -> Result<Option<Ending>> {
        thread.require_workspace()?;
        let spec = specs
            .iter()
            .find(|s| s.name == tool)
            .ok_or_else(|| Error::Internal(format!("no tool {tool}")))?;
        let replayed = {
            let mut client = self.inner.pool.get().await?;
            let tx = client.transaction().await?;
            lock(&tx, thread.id).await?;
            if let Some(by) = requested_cancel(&tx, thread.id)
                .await?
                .or_else(|| cancelled.borrow().clone())
            {
                return Ok(Some(Ending::Cancelled(Some(by))));
            }
            let row = tx.query_one(
                "SELECT c.state, t.state FROM threads t JOIN thread_tool_calls c ON c.thread_id = t.id WHERE t.id = $1 AND c.call_id = $2",
                &[&thread.id, &call_id],
            ).await?;
            if row.get::<_, String>(0) != "running" || row.get::<_, String>(1) != "running" {
                return Err(Error::Conflict(
                    "this tool call is no longer admissible".into(),
                ));
            }
            if let Some(ending) = starter_access(&tx, thread).await? {
                return Ok(Some(ending));
            }
            // A replay is a call: the team's rules are read again, so a deny
            // added while this control plane was down stops it before it runs.
            // An `ask` rule on a read-only replay is deliberately unchanged
            // (docs/plans/approval-rules.md records that scope).
            let rules = crate::approval_rules::active(&tx, thread.team_id).await?;
            if let Some(rule) = crate::approval_rules::first(
                &rules,
                crate::approval_rules::Decision::Deny,
                tool,
                arguments,
            ) {
                let events = refuse_by_rule(&tx, thread, call_id, tool, rule).await?;
                tx.commit().await?;
                for event in events {
                    self.publish(thread.id, Live::Event(event));
                }
                tracing::Span::current().record("hearth.tool.outcome", "denied");
                return Ok(None);
            }
            tx.execute(
                "UPDATE thread_tool_calls SET started_at = clock_timestamp()
                  WHERE thread_id = $1 AND call_id = $2",
                &[&thread.id, &call_id],
            )
            .await?;
            let replayed = insert_event(
                &tx,
                thread.id,
                &Principal::System,
                "tool.replayed",
                json!({
                    "call_id": call_id, "tool": tool, "attempt": attempt,
                    "after": "control plane restart",
                }),
            )
            .await?;
            let started = insert_event(
                &tx,
                thread.id,
                &Principal::System,
                "tool.started",
                json!({
                    "call_id": call_id, "tool": tool, "arguments": arguments,
                    "replay": spec.replay_on_restart().as_str(), "attempt": attempt,
                }),
            )
            .await?;
            tx.commit().await?;
            let seq = replayed.seq;
            self.publish(thread.id, Live::Event(replayed));
            self.publish(thread.id, Live::Event(started));
            seq
        };
        self.friction_now(
            thread,
            Some(replayed),
            &Friction {
                kind: "replayed",
                category: "environment",
                summary: "a call that only reads was run again after a control plane restart"
                    .into(),
                detail: format!(
                    "{tool} (replay {attempt}) {}",
                    tools::cut(&arguments.to_string(), 300)
                ),
            },
        )
        .await;
        self.run_admitted(
            thread,
            call_id,
            tool,
            arguments,
            spec,
            false,
            #[cfg(feature = "script-exec")]
            None,
            cancelled,
        )
        .await
    }

    /// What recovery does with a call its control plane stopped in the
    /// middle of ([`tools::interrupted`]): from the class its first start
    /// recorded, its class here, and how often it already ran again.
    async fn interrupted(
        &self,
        thread: &Thread,
        call_id: &str,
        tool: &str,
        specs: &[Spec],
    ) -> Result<tools::Interrupted> {
        let client = self.inner.pool.get().await?;
        let row = client
            .query_one(
                "SELECT (SELECT payload->>'replay' FROM thread_events
                          WHERE thread_id = $1 AND kind = 'tool.started' AND payload->>'call_id' = $2
                          ORDER BY seq LIMIT 1),
                        (SELECT count(*) FROM thread_events
                          WHERE thread_id = $1 AND kind = 'tool.replayed' AND payload->>'call_id' = $2)",
                &[&thread.id, &call_id],
            )
            .await?;
        let recorded: Option<String> = row.get(0);
        let replayed: i64 = row.get(1);
        let now = specs
            .iter()
            .find(|s| s.name == tool)
            .map(Spec::replay_on_restart);
        Ok(tools::interrupted(recorded.as_deref(), now, replayed))
    }

    /// Run a call that is admitted and journaled as started, and record its
    /// result. A `pinned` call ([`tools::reads_unasked`]) runs with only the
    /// system's programs.
    #[allow(clippy::too_many_arguments)]
    async fn run_admitted(
        &self,
        thread: &Thread,
        call_id: &str,
        tool: &str,
        arguments: &Value,
        spec: &Spec,
        pinned: bool,
        #[cfg(feature = "script-exec")] gateway_permit: Option<
            super::script_gateway::GatewayPermit,
        >,
        cancelled: &mut watch::Receiver<Option<Principal>>,
    ) -> Result<Option<Ending>> {
        #[cfg(feature = "script-exec")]
        let gateway_outcome = self
            .run_script_gateway(thread, call_id, tool, arguments, gateway_permit, cancelled)
            .await;
        #[cfg(not(feature = "script-exec"))]
        let gateway_outcome: Option<Outcome> = None;
        let outcome = if let Some(outcome) = gateway_outcome {
            outcome
        } else if spec.machine {
            match self.fleet_command(thread.id).await {
                Ok(Some(bound)) => {
                    self.run_fleet_machine_tool(bound, thread, tool, arguments, pinned, cancelled)
                        .await
                }
                Err(err) => Outcome::uncertain(format!("fleet execution binding refused: {err}"))
                    .with_failure_class(FailureClass::UnexpectedEnvironment),
                Ok(None) => match self.reach(thread, call_id, cancelled).await? {
                    Reach::Ready(mut session) => {
                        let mut outcome = if tool == tools::machine_status::NAME {
                            self.machine_status(
                                thread,
                                arguments,
                                &session.key,
                                &session.target,
                                &mut session.flag,
                            )
                            .await
                        } else if self.detaches(tool, pinned) {
                            tools::run_detached_bash(
                                &session.key,
                                &session.target,
                                &thread.workdir,
                                arguments,
                                &crate::sshexec::call_key(thread.id, call_id),
                                &mut session.flag,
                            )
                            .await
                        } else if pinned {
                            tools::run_pinned_bash(
                                &session.key,
                                &session.target,
                                &thread.workdir,
                                arguments,
                                &mut session.flag,
                            )
                            .await
                        } else {
                            tools::run_machine_tool_with(
                                &self.inner.tool_setup,
                                &session.key,
                                &session.target,
                                &thread.workdir,
                                tool,
                                arguments,
                                &mut session.flag,
                            )
                            .await
                        };
                        self.nudge_on_disk_trouble(
                            thread,
                            tool,
                            &mut outcome,
                            &session.key,
                            &session.target,
                            &mut session.flag,
                        )
                        .await;
                        if session.ticket.require_activity().await.is_err() {
                            outcome.reconciliation_required = true;
                            outcome.is_error = true;
                            outcome.failure_class = Some(FailureClass::Timeout);
                        }
                        session.close().await;
                        outcome
                    }
                    Reach::Unreachable(mut outcome) => {
                        outcome.failure_class = outcome
                            .failure_class
                            .or(Some(FailureClass::UnexpectedEnvironment));
                        outcome
                    }
                    Reach::AccessLost(why) => {
                        self.call_result(
                            thread,
                            call_id,
                            tool,
                            "failed",
                            &Outcome::error(&why)
                                .with_failure_class(FailureClass::UnexpectedEnvironment),
                        )
                        .await?;
                        return Ok(Some(Ending::AccessLost(why)));
                    }
                },
            }
        } else if tool == "todo" {
            self.update_progress(thread, call_id, arguments).await?
        } else if tool == "note" {
            self.propose_note(thread, call_id, arguments).await?
        } else if tool == tools::try_in_clone::NAME {
            self.try_in_clone(thread, call_id, arguments, cancelled)
                .await?
        } else if tool == tools::expose_port::NAME {
            self.expose_port(thread, call_id, arguments).await?
        } else if tool == tools::publish_port::NAME {
            self.publish_port(thread, call_id, arguments).await?
        } else {
            self.run_local(thread, tool, arguments, cancelled).await
        };
        self.finish_call(thread, call_id, tool, outcome, cancelled)
            .await
    }

    #[cfg(feature = "script-exec")]
    async fn run_script_gateway(
        &self,
        thread: &Thread,
        call_id: &str,
        tool: &str,
        arguments: &Value,
        permit: Option<super::script_gateway::GatewayPermit>,
        cancelled: &mut watch::Receiver<Option<Principal>>,
    ) -> Option<Outcome> {
        use super::script_gateway::{GatewayOutcome, GatewayScope};
        let gateway = self.gateway_for(thread, tool)?;
        let Some(permit) = permit else {
            return Some(Outcome::error(
                "Gateway call lacks an admission reservation.",
            ));
        };
        let scope = GatewayScope::thread(thread);
        if cancelled.borrow().is_some() {
            return Some(Outcome {
                cancelled: true,
                ..Outcome::error("Gateway call cancelled before dispatch.")
            });
        }
        let result = tokio::select! {
            biased;
            _ = cancelled.changed() => GatewayOutcome::Uncertain,
            result = gateway.dispatch(scope, thread.id, call_id, tool, arguments, permit) => result,
        };
        Some(match result {
            GatewayOutcome::Completed { result, is_error } => {
                let mut outcome = if is_error {
                    Outcome::error(result.to_string())
                } else {
                    Outcome::ok(result.to_string())
                };
                outcome.script_output_json = true;
                outcome
            }
            GatewayOutcome::NotDispatched => {
                Outcome::error("Gateway refused the call before dispatch.")
            }
            GatewayOutcome::Uncertain => Outcome::uncertain(
                "Gateway call may have taken effect; reconciliation is required.",
            ),
        })
    }

    /// Record a call's result, with its friction, and say whether the run
    /// stops there.
    async fn finish_call(
        &self,
        thread: &Thread,
        call_id: &str,
        tool: &str,
        mut outcome: Outcome,
        cancelled: &mut watch::Receiver<Option<Principal>>,
    ) -> Result<Option<Ending>> {
        if cancelled.borrow().is_some() {
            outcome.cancelled = true;
            outcome.failure_class = Some(FailureClass::UserAborted);
        }
        let state = if outcome.cancelled {
            "cancelled"
        } else if outcome.is_error {
            "failed"
        } else {
            "done"
        };
        let span = tracing::Span::current();
        span.record("hearth.tool.outcome", state);
        if outcome.is_error {
            span.record("otel.status_code", "ERROR");
        }
        let seq = self
            .call_result(thread, call_id, tool, state, &outcome)
            .await?;
        for friction in &outcome.friction {
            self.friction_now(thread, Some(seq), friction).await;
        }
        if outcome.reconciliation_required {
            return Ok(Some(Ending::Failed(RECONCILIATION.into())));
        }
        if outcome.cancelled {
            return Ok(Some(Ending::Cancelled(cancelled.borrow().clone())));
        }
        Ok(None)
    }

    /// Whether a call of `tool` runs detached from its channel
    /// (docs/plans/detached-tool-calls.md): a `bash` call that may change
    /// the machine, when the operator turned it on. Fleet workers never
    /// launch one, whatever their `tool.started` says.
    fn detaches(&self, tool: &str, pinned: bool) -> bool {
        tool == "bash" && !pinned && self.inner.tool_setup.detached_bash
    }

    /// Collect a detached call its control plane stopped in the middle of.
    /// `None` when the call was not started detached (or runs elsewhere, on
    /// a fleet worker); recovery then treats it as before.
    async fn reattach(
        &self,
        thread: &Thread,
        call_id: &str,
        tool: &str,
        arguments: &Value,
        cancelled: &mut watch::Receiver<Option<Principal>>,
    ) -> Result<Option<Collected>> {
        if tool != "bash" {
            return Ok(None);
        }
        // What is left of its own timeout, counted from when it started.
        let remaining: Option<f64> = self
            .inner
            .pool
            .get()
            .await?
            .query_opt(
                "SELECT greatest(0, extract(epoch FROM c.started_at + make_interval(secs => $3)
                                                       - clock_timestamp()))::float8
                   FROM thread_tool_calls c
                  WHERE c.thread_id = $1 AND c.call_id = $2
                    AND EXISTS (SELECT 1 FROM thread_events e
                                 WHERE e.thread_id = $1 AND e.kind = 'tool.started'
                                   AND e.payload->>'call_id' = $2 AND e.payload->>'detached' = 'true')",
                &[&thread.id, &call_id, &(tools::bash_timeout(arguments) as f64)],
            )
            .await?
            .map(|row| row.get::<_, Option<f64>>(0).unwrap_or(0.0));
        let Some(remaining) = remaining else {
            return Ok(None);
        };
        if !matches!(self.fleet_command(thread.id).await, Ok(None)) {
            return Ok(None);
        }
        let found = match self.reach(thread, call_id, cancelled).await? {
            Reach::Ready(mut session) => {
                let mut found = tools::reattach_bash(
                    &session.key,
                    &session.target,
                    &thread.workdir,
                    arguments,
                    &crate::sshexec::call_key(thread.id, call_id),
                    Duration::from_secs_f64(remaining),
                    &mut session.flag,
                )
                .await;
                if session.ticket.require_activity().await.is_err()
                    && let tools::Reattached::Ended(outcome) = &mut found
                {
                    outcome.reconciliation_required = true;
                    outcome.is_error = true;
                }
                session.close().await;
                found
            }
            Reach::Unreachable(outcome) => tools::Reattached::Lost(format!(
                "the machine could not be reached to collect its result ({})",
                tools::cut(&outcome.text, 300)
            )),
            Reach::AccessLost(why) => {
                self.call_result(thread, call_id, tool, "failed", &Outcome::error(&why))
                    .await?;
                return Ok(Some(Collected::Ended(Some(Ending::AccessLost(why)))));
            }
        };
        let (kind, reason) = match &found {
            tools::Reattached::Ended(_) => ("ended", None),
            tools::Reattached::Lost(why) => ("lost", Some(why.as_str())),
        };
        self.append(
            thread.id,
            &Principal::System,
            "tool.reattached",
            json!({"call_id": call_id, "tool": tool, "found": kind, "reason": reason}),
        )
        .await?;
        Ok(Some(match found {
            tools::Reattached::Ended(outcome) => Collected::Ended(
                self.finish_call(thread, call_id, tool, outcome, cancelled)
                    .await?,
            ),
            tools::Reattached::Lost(why) => Collected::Lost(why),
        }))
    }

    /// Wake the machine (as the starter) and sign the agent key for this
    /// call. The machine counts as in use until the session is closed.
    pub(super) async fn reach(
        &self,
        thread: &Thread,
        call: &str,
        cancelled: &watch::Receiver<Option<Principal>>,
    ) -> Result<Reach> {
        self.reach_as(thread, &thread.starter(), call, cancelled)
            .await
    }

    /// The same, acting as `who` (a person refreshing a thread's changes or
    /// removing a worktree acts with their own access).
    #[tracing::instrument(name = "hearth.machine.reach", skip_all)]
    pub(super) async fn reach_as(
        &self,
        thread: &Thread,
        who: &Principal,
        call: &str,
        cancelled: &watch::Receiver<Option<Principal>>,
    ) -> Result<Reach> {
        self.reach_machine(thread, who, None, call, cancelled).await
    }

    /// [`Threads::reach_as`], reaching the team's machine `machine` instead
    /// of the thread's when given (a trial copy, `try_in_clone`).
    pub(super) async fn reach_machine(
        &self,
        thread: &Thread,
        who: &Principal,
        machine: Option<&str>,
        call: &str,
        cancelled: &watch::Receiver<Option<Principal>>,
    ) -> Result<Reach> {
        if self.fleet_command(thread.id).await?.is_some() {
            return Err(Error::Conflict(
                "fleet worker cannot reach the canonical machine; use its bound execution context"
                    .into(),
            ));
        }
        thread.require_workspace()?;
        {
            let mut client = self.inner.pool.get().await?;
            let tx = client.transaction().await?;
            lock(&tx, thread.id).await?;
            tx.commit().await?;
        }
        let access = self
            .inner
            .access
            .get()
            .and_then(Weak::upgrade)
            .ok_or_else(|| Error::Internal("the thread service has no machine access".into()))?;
        let key = self
            .inner
            .agent_key
            .clone()
            .ok_or_else(|| Error::Invalid("this control plane has no agent key".into()))?;
        let (team, machine) = match self.names(thread).await {
            Ok((team, own)) => (team, machine.map_or(own, str::to_owned)),
            Err(Error::NotFound(why)) => return Ok(Reach::AccessLost(lost(&why))),
            Err(err) => return Err(err),
        };
        let starter = who.clone();
        let ticket = match access.open(&starter, &team, &machine).await {
            Ok(ticket) => ticket,
            Err(Error::Denied(why) | Error::NotFound(why)) => {
                return Ok(Reach::AccessLost(lost(&why)));
            }
            Err(err) => return Ok(Reach::Unreachable(tools::runner_failed(&err.to_string()))),
        };
        let key = key.with_activity(ticket.guest_activity(thread.id));
        let public_key = key.public_key()?;
        let certificate = match access
            .certificate(&starter, &team, &machine, &public_key, thread.id, call)
            .await
        {
            Ok(c) => c,
            Err(Error::Denied(why) | Error::NotFound(why)) => {
                ticket.close().await;
                return Ok(Reach::AccessLost(lost(&why)));
            }
            Err(err) => {
                ticket.close().await;
                return Ok(Reach::Unreachable(tools::runner_failed(&err.to_string())));
            }
        };
        let certificate_expires_at = certificate.valid_before_unix;
        let target = match &self.inner.ssh_override {
            Some(o) => SshTarget {
                addr: o.addr,
                user: o.user.clone(),
                host_key: o.host_key.clone(),
                certificate: certificate.certificate,
            },
            // The thread acts as its starter: their account, not root (K-D1 B).
            None => SshTarget {
                addr: ticket.guest_addr,
                user: certificate.login.clone(),
                host_key: certificate.host_key.unwrap_or_default(),
                certificate: certificate.certificate,
            },
        };
        // Access and certificate issuance may have awaited a host. Recheck
        // the generation immediately before handing out execution authority.
        let admitted: Result<Option<Principal>> = async {
            let mut client = self.inner.pool.get().await?;
            let tx = client.transaction().await?;
            lock(&tx, thread.id).await?;
            let by = if RUN_OWNER.try_with(|_| ()).is_ok() {
                requested_cancel(&tx, thread.id)
                    .await?
                    .or_else(|| cancelled.borrow().clone())
            } else {
                cancelled.borrow().clone()
            };
            tx.commit().await?;
            Ok(by)
        }
        .await;
        match admitted {
            Err(error) => {
                ticket.close().await;
                return Err(error);
            }
            Ok(Some(_)) => {
                ticket.close().await;
                let mut outcome = Outcome::error("The run was cancelled before remote execution.");
                outcome.cancelled = true;
                return Ok(Reach::Unreachable(outcome));
            }
            Ok(None) => {}
        }
        // The tools take a plain flag; cancellation or renewal loss sets it.
        let (flag_tx, flag) = watch::channel(false);
        let mut watcher = cancelled.clone();
        let mut activity_lost = ticket.activity_lost();
        let bridge = AbortOnDrop(tokio::spawn(async move {
            tokio::select! {
                _ = wait_cancelled(&mut watcher) => {},
                _ = async {
                    while !*activity_lost.borrow_and_update() {
                        if activity_lost.changed().await.is_err() { break; }
                    }
                } => {},
            }
            let _ = flag_tx.send(true);
        }));
        Ok(Reach::Ready(Box::new(Session {
            key,
            target,
            certificate_expires_at,
            flag,
            ticket,
            _bridge: bridge,
        })))
    }

    /// Tools that do not need the machine.
    pub(super) async fn run_local(
        &self,
        thread: &Thread,
        tool: &str,
        arguments: &Value,
        cancelled: &mut watch::Receiver<Option<Principal>>,
    ) -> Outcome {
        let result = if matches!(
            tool,
            "fleet_create" | "fleet_enqueue" | "fleet_status" | "fleet_cancel" | "fleet_complete"
        ) {
            self.fleet_tool(thread, tool, arguments).await
        } else if tool.starts_with("spec_") {
            self.spec_tool(thread, tool, arguments).await
        } else if tool.starts_with("task_") {
            self.task_tool(thread, tool, arguments).await
        } else if matches!(
            tool,
            "spawn_agent" | "agent_result" | "steer_agent" | "stop_agent" | "list_agents"
        ) {
            self.agent_tool(thread, tool, arguments, cancelled).await
        } else if matches!(tool, "ask_teammate" | "teammate_result") {
            self.teammate_tool(thread, tool, arguments, cancelled).await
        } else if tools::GOAL_TOOLS.contains(&tool) {
            self.goal_tool(thread, tool, arguments).await
        } else if tools::router::ROUTER_ONLY.contains(&tool) {
            self.router_tool(thread, tool, arguments).await
        } else {
            self.local_tool(thread, tool, arguments).await
        };
        result.unwrap_or_else(|err| Outcome::error(err.to_string()))
    }

    pub(super) async fn local_tool(
        &self,
        thread: &Thread,
        tool: &str,
        arguments: &Value,
    ) -> Result<Outcome> {
        {
            match tool {
                "zoom" => {
                    let (Some(id), Some(n)) = (
                        arguments.get("id").and_then(Value::as_u64),
                        arguments.get("n").and_then(Value::as_u64),
                    ) else {
                        return Ok(Outcome::error("zoom needs integer `id` and `n`"));
                    };
                    let client = self.inner.pool.get().await?;
                    let tree = memory::load(&*client, thread.id, self.inner.limits).await?;
                    Ok(match tree.zoom(id, n) {
                        Zoom::Lines(lines) => Outcome::ok(lines),
                        Zoom::Message(seq) => {
                            match memory::message(&*client, thread.id, seq).await? {
                                Some(text) => Outcome::ok(format!(
                                    "{seq}+0|{}",
                                    hearth_optchat::cap_text(&text, tools::RESULT_CHARS)
                                )),
                                None => Outcome::error(format!("no message {seq}")),
                            }
                        }
                        Zoom::Refused(why) => Outcome::error(why),
                    })
                }
                "thread_search" => {
                    let client = self.inner.pool.get().await?;
                    super::search::run(&*client, thread, arguments).await
                }
                "skill" => {
                    let name = crate::skills::requested_name(arguments);
                    let client = self.inner.pool.get().await?;
                    let body = crate::skills::thread_body(&*client, thread.id, name).await?;
                    Ok(crate::skills::tool_output(name, body.as_deref()))
                }
                "date" => {
                    let Some(id) = arguments.get("id").and_then(Value::as_u64) else {
                        return Ok(Outcome::error("date needs an integer `id`"));
                    };
                    let client = self.inner.pool.get().await?;
                    let tree = memory::load(&*client, thread.id, self.inner.limits).await?;
                    Ok(match tree.date(id) {
                        Some(at) => Outcome::ok(format!("{id}: {} UTC", utc(at))),
                        None => Outcome::error(format!("no message {id}")),
                    })
                }
                "html_render" => Ok(self.publish_render(thread, arguments).await),
                "papercut" => {
                    let summary = arguments
                        .get("summary")
                        .and_then(Value::as_str)
                        .unwrap_or("");
                    let category = arguments
                        .get("category")
                        .and_then(Value::as_str)
                        .unwrap_or("other");
                    let detail = arguments
                        .get("detail")
                        .and_then(Value::as_str)
                        .unwrap_or("");
                    let client = self.inner.pool.get().await?;
                    let recorded = papercuts::record(
                        &*client,
                        Sighting {
                            team: thread.team_id,
                            machine: Some(thread.machine_id),
                            thread: Some(thread.id),
                            seq: None,
                            kind: "agent",
                            category,
                            summary,
                            detail,
                            by_agent: true,
                        },
                    )
                    .await;
                    Ok(match recorded {
                        Ok(id) => {
                            Outcome::ok(format!("Recorded papercut {id}. Carry on with the work."))
                        }
                        Err(err) => Outcome::error(err.to_string()),
                    })
                }
                other => match self.inner.extras.iter().find(|e| e.spec.name == other) {
                    Some(extra) => Ok(match (extra.run)(arguments) {
                        Ok(text) => match extra.output_format {
                            tools::ExtraOutputFormat::Text => Outcome::ok(text),
                            tools::ExtraOutputFormat::Json => Outcome::structured(text),
                        },
                        Err(text) => Outcome::error(text),
                    }),
                    None => Ok(Outcome::error(format!("no tool {other}"))),
                },
            }
        }
    }

    /// Run the thread's verify command on the machine.
    #[tracing::instrument(name = "hearth.verify", skip_all)]
    pub(super) async fn verify(
        &self,
        thread: &Thread,
        command: &str,
        cancelled: &mut watch::Receiver<Option<Principal>>,
    ) -> Result<Verified> {
        let script = group_script(&thread.workdir, command);
        let call = format!("verify-{}", Uuid::new_v4().simple());
        let native = matches!(thread.provider.as_str(), "codex" | "claude_agent");
        let mut session = match self.reach(thread, &call, cancelled).await? {
            Reach::Ready(session) => session,
            Reach::Unreachable(outcome) => return self.verify_unreachable(thread, outcome).await,
            Reach::AccessLost(why) => return Ok(Verified::AccessLost(why)),
        };
        // Hash-pinned: the check runs only on the tree this turn wrote.
        match self.tree_before_check(thread, &mut session).await {
            Ok(None) => {}
            Ok(Some(drift)) => {
                session.close().await;
                return Ok(Verified::Drifted(drift));
            }
            Err(error) => {
                session.close().await;
                return Err(error);
            }
        }
        let timeout = if native {
            let access = match self.inner.access.get().and_then(Weak::upgrade) {
                Some(access) => access,
                None => {
                    session.close().await;
                    return Err(Error::Internal(
                        "native verification has no machine authority service".into(),
                    ));
                }
            };
            let (team, machine) = match self.names(thread).await {
                Ok(names) => names,
                Err(Error::NotFound(why)) => {
                    session.close().await;
                    return Ok(Verified::AccessLost(lost(&why)));
                }
                Err(error) => {
                    session.close().await;
                    return Err(error);
                }
            };
            match access
                .allowed(&thread.starter(), &team, &machine, Action::Configure)
                .await
            {
                Ok(()) => {}
                Err(Error::Denied(why) | Error::NotFound(why)) => {
                    session.close().await;
                    return Ok(Verified::AccessLost(lost(&why)));
                }
                Err(error) => {
                    session.close().await;
                    return Err(error);
                }
            }

            let now = match SystemTime::now().duration_since(UNIX_EPOCH) {
                Ok(now) => now.as_secs() as i64,
                Err(_) => {
                    session.close().await;
                    return Err(Error::Internal("verification clock predates epoch".into()));
                }
            };
            let remaining = session.certificate_expires_at.saturating_sub(now);
            if remaining <= 0 {
                session.close().await;
                return Ok(Verified::Failed(
                    None,
                    "the native verification certificate expired before execution".into(),
                ));
            }
            let timeout = VERIFY_TIMEOUT.min(Duration::from_secs(remaining as u64));

            // A wake or certificate issuance can take long enough for the
            // owner to lose Configure access or this run to lose its lease.
            // Recheck both under the run row lock immediately before recording
            // verification intent and issuing the only verify command.
            let owner = match RUN_OWNER.try_with(Clone::clone) {
                Ok((id, owner)) if id == thread.id => owner,
                _ => {
                    session.close().await;
                    return Err(Error::Conflict(
                        "native verification requires the owning run lease".into(),
                    ));
                }
            };
            let admission: Result<(bool, Option<Principal>, Option<StoredEvent>)> = async {
                let mut client = self.inner.pool.get().await?;
                let tx = client.transaction().await?;
                lock(&tx, thread.id).await?;
                telemetry::require_lease(&tx, thread.id, &owner).await?;
                let by = requested_cancel(&tx, thread.id)
                    .await?
                    .or_else(|| cancelled.borrow().clone());
                if by.is_some() {
                    tx.commit().await?;
                    return Ok((false, by, None));
                }
                let already_started: bool = tx
                    .query_one(
                        "SELECT EXISTS (
                           SELECT 1 FROM thread_events e
                            WHERE e.thread_id = $1 AND e.kind = 'provider.verify.started'
                              AND e.seq > coalesce((
                                SELECT max(seq) FROM thread_events
                                 WHERE thread_id = $1 AND kind = 'turn.started'
                              ), 0)
                         )",
                        &[&thread.id],
                    )
                    .await?
                    .get(0);
                if already_started {
                    return Ok((true, None, None));
                }
                let event = insert_event(
                    &tx,
                    thread.id,
                    &Principal::System,
                    "provider.verify.started",
                    json!({"command": command}),
                )
                .await?;
                tx.commit().await?;
                Ok((false, None, Some(event)))
            }
            .await;
            match admission {
                Err(error) => {
                    session.close().await;
                    return Err(error);
                }
                Ok((true, _, _)) => {
                    session.close().await;
                    return Ok(Verified::ReconciliationRequired(
                        "Hearth verification was interrupted; it was not replayed".into(),
                    ));
                }
                Ok((false, Some(by), _)) => {
                    session.close().await;
                    return Ok(Verified::Cancelled(Some(by)));
                }
                Ok((false, None, Some(event))) => self.publish(thread.id, Live::Event(event)),
                Ok((false, None, None)) => {
                    session.close().await;
                    return Err(Error::Internal(
                        "native verify admission did not record its intent".into(),
                    ));
                }
            }
            timeout
        } else {
            VERIFY_TIMEOUT
        };
        let mut ran = session
            .key
            .run(&session.target, &script, None, timeout, &mut session.flag)
            .await;
        if let Err(error) = session.ticket.require_activity().await {
            ran = Err(error);
        }
        session.close().await;
        let output = match ran {
            Ok(output) => output,
            Err(error) => {
                return Ok(Verified::ReconciliationRequired(format!(
                    "Verification transport failed; {RECONCILIATION} {error}"
                )));
            }
        };
        let mut text = format!(
            "{}{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
        if output.timed_out {
            text.push_str(&format!("\n[timed out after {} s]", timeout.as_secs()));
        }
        let text = hearth_optchat::cap_text(&text, 4000);
        if output.completion_uncertain() {
            return Ok(Verified::ReconciliationRequired(format!(
                "{RECONCILIATION}\n{text}"
            )));
        }
        Ok(match output.status {
            Some(0) => Verified::Passed(text),
            other => Verified::Failed(other, text),
        })
    }

    /// Before a verify command runs, every file this turn wrote must still be
    /// what it wrote: its SHA-256 on the machine must equal the hash its last
    /// write recorded (`tool.result` `changes`, from the edit tools and from
    /// the files a command wrote). Paths that name the same file are one
    /// file. A match is journaled as `verify.tree`, the proof of the tree the
    /// check ran on, with why any command's record was incomplete
    /// (`unlisted`). A mismatch, or files that could not be hashed, is
    /// journaled as `verify.drifted`, and the turn fails closed with nothing
    /// verified. Returns that reason.
    async fn tree_before_check(
        &self,
        thread: &Thread,
        session: &mut Session,
    ) -> Result<Option<String>> {
        let client = self.inner.pool.get().await?;
        let rows = client
            .query(
                "SELECT c->>'path', c->>'after_sha256'
                   FROM thread_events e, jsonb_array_elements(e.payload->'changes') AS c
                  WHERE e.thread_id = $1 AND e.kind = 'tool.result' AND e.payload ? 'changes'
                    AND e.seq > coalesce((SELECT max(seq) FROM thread_events
                                           WHERE thread_id = $1 AND kind = ANY($2)), 0)
                  ORDER BY e.seq",
                &[&thread.id, &RUN_INPUTS.as_slice()],
            )
            .await?;
        let unlisted: Vec<String> = client
            .query(
                "SELECT e.payload->>'changes_unlisted' FROM thread_events e
                  WHERE e.thread_id = $1 AND e.kind = 'tool.result' AND e.payload ? 'changes_unlisted'
                    AND e.seq > coalesce((SELECT max(seq) FROM thread_events
                                           WHERE thread_id = $1 AND kind = ANY($2)), 0)
                  ORDER BY e.seq",
                &[&thread.id, &RUN_INPUTS.as_slice()],
            )
            .await?
            .iter()
            .map(|row| row.get(0))
            .collect();
        drop(client);
        // The last write of each file is what the tree should hold.
        let mut wrote = std::collections::BTreeMap::new();
        for row in rows {
            let path: String = row.get(0);
            wrote.insert(
                tree_key(&thread.workdir, &path),
                (path, row.get::<_, String>(1)),
            );
        }
        if wrote.is_empty() {
            if !unlisted.is_empty() {
                self.append(
                    thread.id,
                    &Principal::System,
                    "verify.tree",
                    json!({"files": [], "unlisted": unlisted}),
                )
                .await?;
            }
            return Ok(None);
        }
        let files: Vec<(String, String)> = wrote.into_values().collect();
        let mut script = String::from(
            "h() { if command -v sha256sum >/dev/null 2>&1; then sha256sum; else shasum -a 256; fi | cut -d' ' -f1; }; ",
        );
        for (i, (path, _)) in files.iter().enumerate() {
            let p = crate::sshexec::quote(path);
            script.push_str(&format!(
                "if [ -f {p} ]; then printf 'hearth-tree {i} %s\\n' \"$(h < {p})\"; else printf 'hearth-tree {i} -\\n'; fi; "
            ));
        }
        let ran = session
            .key
            .run(
                &session.target,
                &group_script(&thread.workdir, &script),
                None,
                Duration::from_secs(60),
                &mut session.flag,
            )
            .await;
        let now: std::collections::HashMap<usize, String> = match &ran {
            Ok(output) if output.status == Some(0) && !output.completion_uncertain() => {
                String::from_utf8_lossy(&output.stdout)
                    .lines()
                    .filter_map(|line| {
                        let mut words = line.strip_prefix("hearth-tree ")?.split_whitespace();
                        Some((words.next()?.parse().ok()?, words.next()?.to_owned()))
                    })
                    .collect()
            }
            _ => {
                let why = match ran {
                    Ok(output) => String::from_utf8_lossy(&output.stderr).trim().to_owned(),
                    Err(error) => error.to_string(),
                };
                self.append(
                    thread.id,
                    &Principal::System,
                    "verify.drifted",
                    json!({"unconfirmed": true, "error": tools::cut(&why, 1500)}),
                )
                .await?;
                return Ok(Some(format!(
                    "the files this turn wrote could not be checked before verification ({}); nothing was verified",
                    tools::cut(&why, 300)
                )));
            }
        };
        let mut checked = Vec::new();
        let mut drifted = Vec::new();
        for (i, (path, expected)) in files.iter().enumerate() {
            let actual = now.get(&i).cloned().unwrap_or_else(|| "-".into());
            if &actual == expected {
                checked.push(json!({"path": path, "sha256": actual}));
            } else {
                drifted.push(json!({"path": path, "expected": expected, "actual": actual}));
            }
        }
        if drifted.is_empty() {
            let mut proof = json!({"files": checked});
            if !unlisted.is_empty() {
                proof["unlisted"] = json!(unlisted);
            }
            self.append(thread.id, &Principal::System, "verify.tree", proof)
                .await?;
            return Ok(None);
        }
        let named: Vec<String> = drifted
            .iter()
            .map(|f| f["path"].as_str().unwrap_or_default().to_owned())
            .collect();
        self.append(
            thread.id,
            &Principal::System,
            "verify.drifted",
            json!({"files": drifted}),
        )
        .await?;
        Ok(Some(format!(
            "the files this turn wrote changed before the check ({}); nothing was verified",
            named.join(", ")
        )))
    }

    /// The check could not run: record why; the model gets it as a failure.
    pub(super) async fn verify_unreachable(
        &self,
        thread: &Thread,
        outcome: Outcome,
    ) -> Result<Verified> {
        for friction in &outcome.friction {
            self.friction_now(thread, None, friction).await;
        }
        if outcome.reconciliation_required {
            return Ok(Verified::ReconciliationRequired(outcome.text));
        }
        if outcome.cancelled {
            return Ok(Verified::Cancelled(None));
        }
        Ok(Verified::Failed(None, outcome.text))
    }

    /// Finish a call and journal its result. Returns the result's seq.
    pub(super) async fn call_result(
        &self,
        thread: &Thread,
        call_id: &str,
        tool: &str,
        state: &str,
        outcome: &Outcome,
    ) -> Result<i64> {
        let mut client = self.inner.pool.get().await?;
        let tx = client.transaction().await?;
        lock(&tx, thread.id).await?;
        tx.execute(
            "UPDATE thread_tool_calls SET state = $3, finished_at = clock_timestamp()
              WHERE thread_id = $1 AND call_id = $2",
            &[&thread.id, &call_id, &state],
        )
        .await?;
        // The association may have changed since the run loaded its thread.
        let repo_id: Option<Uuid> = tx
            .query_one("SELECT repo_id FROM threads WHERE id = $1", &[&thread.id])
            .await?
            .get(0);
        let specs = if tool == "spec_refresh"
            && state == "done"
            && !outcome.is_error
            && !outcome.cancelled
            && !outcome.reconciliation_required
        {
            Some(crate::specs::decode_snapshot(&outcome.text)?)
        } else {
            None
        };
        let shown = specs.as_ref().map(crate::specs::summary);
        let mut payload = json!({
            "call_id": call_id, "tool": tool, "state": state,
            "is_error": outcome.is_error, "output": shown.as_deref().unwrap_or(&outcome.text),
            "reconciliation_required": outcome.reconciliation_required,
        });
        #[cfg(feature = "script-exec")]
        {
            payload["script_output_format"] = json!(if outcome.script_output_json {
                "json"
            } else {
                "text"
            });
        }
        if let Some(class) = outcome.failure_class {
            payload["failure_class"] = json!(class);
        }
        payload["detector_version"] = json!(crate::improvement::DETECTOR_VERSION);
        // Exact binding captured at the call: the resolved provider binding,
        // never the thread's model name, and unknown (absent) when there is
        // no binding. The repo is the thread's verified association, absent
        // when unassociated.
        if !thread.provider_binding.is_null() {
            payload["model_binding"] = json!(thread.provider_binding.to_string());
        }
        if let Some(repo) = repo_id {
            payload["repo_id"] = json!(repo);
        }
        // The files it wrote, with their hashes before and after, as the
        // machine read them: the journal's proof of what the call did.
        if !outcome.changes.is_empty() {
            payload["changes"] = json!(outcome.changes);
        }
        // Why a command's record may be missing files it wrote.
        if let Some(why) = &outcome.changes_unlisted {
            payload["changes_unlisted"] = json!(why);
        }
        let event =
            insert_event(&tx, thread.id, &Principal::System, "tool.result", payload).await?;
        let observed_specs = if let Some(snapshot) = specs {
            Some(
                insert_event(
                    &tx,
                    thread.id,
                    &thread.starter(),
                    "specs.snapshot",
                    serde_json::to_value(snapshot)?,
                )
                .await?,
            )
        } else {
            None
        };
        tx.commit().await?;
        let seq = event.seq;
        self.publish(thread.id, Live::Event(event));
        if let Some(observed) = observed_specs {
            self.publish(thread.id, Live::Event(observed));
        }
        Ok(seq)
    }

    /// Record friction; never fails the run.
    pub(super) async fn friction_now(&self, thread: &Thread, seq: Option<i64>, f: &Friction) {
        let Ok(client) = self.inner.pool.get().await else {
            return;
        };
        if let Err(err) = papercuts::record(
            &*client,
            Sighting {
                team: thread.team_id,
                machine: Some(thread.machine_id),
                thread: Some(thread.id),
                seq,
                kind: f.kind,
                category: f.category,
                summary: &f.summary,
                detail: &f.detail,
                by_agent: false,
            },
        )
        .await
        {
            eprintln!(
                "hearth-control: thread {}: papercut not recorded: {err}",
                thread.id
            );
        }
    }

    /// The team slug and machine name a thread's tools act on.
    pub(super) async fn names(&self, thread: &Thread) -> Result<(String, String)> {
        let client = self.inner.pool.get().await?;
        let row = client
            .query_opt(
                "SELECT t.slug, m.name FROM machines m JOIN teams t ON t.id = m.team_id WHERE m.id = $1",
                &[&thread.machine_id],
            )
            .await?
            .ok_or_else(|| Error::Denied("the thread's machine was deleted".into()))?;
        Ok((row.get(0), row.get(1)))
    }
}

/// A machine woken for one call, with the agent's certificate for it.
pub(super) struct Session {
    pub(super) key: AgentKey,
    pub(super) target: SshTarget,
    pub(super) certificate_expires_at: i64,
    /// Set when a person cancels the run.
    pub(super) flag: watch::Receiver<bool>,
    pub(super) ticket: TunnelTicket,
    pub(super) _bridge: AbortOnDrop,
}

impl Session {
    pub(super) async fn close(self) {
        self.ticket.close().await;
    }
}

pub(super) enum Reach {
    /// Boxed: a session (ticket, certificate, target) is far larger than the
    /// other outcomes.
    Ready(Box<Session>),
    /// The machine could not be woken or the key not signed: nothing ran.
    Unreachable(Outcome),
    AccessLost(String),
}

pub(super) enum Verified {
    Passed(String),
    Failed(Option<i32>, String),
    /// The files the turn wrote changed before the check ran: it did not
    /// run, and the turn ends.
    Drifted(String),
    ReconciliationRequired(String),
    Cancelled(Option<Principal>),
    AccessLost(String),
}

pub(super) fn lost(why: &str) -> String {
    format!("the person who started this thread can no longer use the machine ({why})")
}

/// Refuse a call by the team's deny rule (docs/plans/approval-rules.md), in
/// the caller's transaction: it ends as `denied` with no person deciding,
/// the model is told the rule and its reason, as a person's denial reads,
/// and the thread goes on.
pub(super) async fn refuse_by_rule(
    tx: &impl GenericClient,
    thread: &Thread,
    call_id: &str,
    tool: &str,
    rule: &crate::approval_rules::Rule,
) -> Result<Vec<StoredEvent>> {
    tx.execute(
        "UPDATE thread_tool_calls SET state = 'denied', decided_at = clock_timestamp()
          WHERE thread_id = $1 AND call_id = $2",
        &[&thread.id, &call_id],
    )
    .await?;
    let denied = insert_event(
        tx,
        thread.id,
        &Principal::System,
        "tool.denied",
        json!({"call_id": call_id, "tool": tool, "rule": rule.to_json()}),
    )
    .await?;
    let result = insert_event(
        tx,
        thread.id,
        &Principal::System,
        "tool.result",
        json!({
            "call_id": call_id, "tool": tool, "is_error": true, "denied": true,
            "rule": rule.id,
            "output": format!(
                "Denied by the team's rule #{}: {}. It did not run.",
                rule.id,
                rule.reason.trim_end_matches('.')
            ),
        }),
    )
    .await?;
    Ok(vec![denied, result])
}

/// `YYYY-MM-DD HH:MM:SS` for unix seconds (proleptic Gregorian, UTC).
pub(super) fn utc(unix: i64) -> String {
    let days = unix.div_euclid(86_400);
    let secs = unix.rem_euclid(86_400);
    // Howard Hinnant's civil-from-days.
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = if m <= 2 { y + 1 } else { y };
    format!(
        "{y:04}-{m:02}-{d:02} {:02}:{:02}:{:02}",
        secs / 3600,
        secs % 3600 / 60,
        secs % 60
    )
}

/// The file a recorded path names, so two records of one file compare
/// equal: a relative path is under the thread's working directory, and `.`
/// and `..` are resolved by name (symlinks are not followed).
fn tree_key(workdir: &str, path: &str) -> String {
    let joined = if path.starts_with('/') {
        path.to_owned()
    } else {
        format!("{workdir}/{path}")
    };
    let mut parts: Vec<&str> = Vec::new();
    for part in joined.split('/') {
        match part {
            "" | "." => {}
            ".." => {
                parts.pop();
            }
            name => parts.push(name),
        }
    }
    format!("/{}", parts.join("/"))
}

#[cfg(test)]
mod tree_key_properties {
    use super::tree_key;
    use proptest::prelude::*;

    fn workdir() -> impl Strategy<Value = String> {
        prop::collection::vec("[a-z]{1,3}", 1..4).prop_map(|parts| format!("/{}", parts.join("/")))
    }

    /// A relative path that stays inside the working directory.
    fn path() -> impl Strategy<Value = String> {
        prop::collection::vec("[a-z]{1,3}", 1..4).prop_map(|parts| parts.join("/"))
    }

    proptest! {
        #[test]
        fn one_file_has_one_key(w in workdir(), other in workdir(), p in path(), x in "[a-z]{1,3}") {
            let key = tree_key(&w, &p);
            // The key is an absolute path with nothing left to resolve.
            prop_assert!(key.starts_with('/') && !key.contains("//"), "{}", key);
            prop_assert!(!key.split('/').any(|s| s == "." || s == ".."), "{}", key);
            // Keying a key changes nothing, whatever the working directory.
            prop_assert_eq!(tree_key(&other, &key), key.clone());
            // Every way of writing the same file gives the same key.
            prop_assert_eq!(tree_key(&w, &format!("./{p}")), key.clone());
            prop_assert_eq!(tree_key(&w, &format!("{x}/../{p}")), key.clone());
            prop_assert_eq!(tree_key(&w, &format!("{x}/./../{p}/.")), key.clone());
            prop_assert_eq!(tree_key(&other, &format!("{w}/{p}")), key.clone());
            prop_assert_eq!(tree_key(&other, &format!("{w}//{p}")), key);
        }
    }
}
