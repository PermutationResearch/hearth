//! Experimental built-in script supervisor, enabled by explicit configuration.
use super::calls::Reach;
use super::script_journal::{ScriptChild, ScriptChildState, cell_id};
use super::*;
use base64::{Engine, engine::general_purpose::STANDARD};
use hearth_script_experiment::protocol::{ValidatedResponse, hex};

pub(super) fn spec() -> Spec {
    Spec {
        name: "exec".into(),
        description: "Run a bounded script that chains the tools available to this thread. Each tool call is independently authorized and may require approval. Use const or let, for...of, braced if/else (with truthiness or scalar === comparisons), await tools.name({...}) or tools[\"name\"]({...}), object and array literals, field access, and return. Use semicolons and single- or double-quoted strings. Array filter supports field equality against a boolean, string or null literal; slice supports slice(0, count). This is a limited JavaScript-shaped language, not TypeScript.".into(),
        parameters: json!({"type":"object", "properties":{"source":{"type":"string","maxLength":65536}, "fuel":{"type":"integer","minimum":1,"maximum":1000000}}, "required":["source"], "additionalProperties":false}),
        class: tools::Class::Inside,
        changes: false,
        machine: false,
        replay: tools::Replay::Never,
    }
}

impl Threads {
    /// Continue an admitted parent. Its child proposals are never dispatched here directly.
    pub(super) async fn drive_script_exec(
        &self,
        thread: &Thread,
        parent: &str,
        arguments: &Value,
        run_seq: i64,
        specs: &[Spec],
        cancelled: &mut watch::Receiver<Option<Principal>>,
    ) -> Result<Option<Ending>> {
        let outcome = self
            .run_script_exec(thread, parent, arguments, run_seq, specs, cancelled)
            .await;
        match outcome {
            Ok(Some(Ending::WaitingApproval)) => Ok(Some(Ending::WaitingApproval)),
            Ok(Some(ending)) => {
                let (state, result) = match &ending {
                    Ending::Failed(reason) if reason == RECONCILIATION => {
                        ("uncertain", Outcome::uncertain(reason))
                    }
                    Ending::Cancelled(_) | Ending::CancelledWaiting(_) => {
                        let mut result = Outcome::error("Script cancelled.");
                        result.cancelled = true;
                        ("cancelled", result)
                    }
                    Ending::Failed(reason) | Ending::AccessLost(reason) => {
                        ("failed", Outcome::error(reason))
                    }
                    _ => (
                        "failed",
                        Outcome::error(format!("Script stopped: {}", ending.label())),
                    ),
                };
                self.call_result(thread, parent, "exec", state, &result)
                    .await?;
                Ok(Some(ending))
            }
            Ok(None) => Ok(None),
            Err(error) => {
                // A child left running may have taken effect before the failure.
                let child = self.inner.pool.get().await?.query_opt(
                    "SELECT c.call_id,c.tool FROM thread_events e JOIN thread_tool_calls c
                       ON c.thread_id=e.thread_id AND c.call_id=e.payload->>'call_id'
                      WHERE e.thread_id=$1 AND e.kind='script.child.proposed' AND e.payload->>'parent_call_id'=$2
                        AND c.run_seq=$3 AND c.state='running' ORDER BY e.seq DESC LIMIT 1",
                    &[&thread.id, &parent, &run_seq],
                ).await?;
                if let Some(child) = child {
                    let id: String = child.get(0);
                    let tool: String = child.get(1);
                    let uncertain =
                        Outcome::uncertain("Script child outcome requires reconciliation.");
                    self.call_result(thread, &id, &tool, "uncertain", &uncertain)
                        .await?;
                    self.call_result(thread, parent, "exec", "uncertain", &uncertain)
                        .await?;
                    Ok(Some(Ending::Failed(RECONCILIATION.into())))
                } else {
                    self.call_result(
                        thread,
                        parent,
                        "exec",
                        "failed",
                        &Outcome::error(format!("Script failed: {error}")),
                    )
                    .await?;
                    Ok(None)
                }
            }
        }
    }

    async fn run_script_exec(
        &self,
        thread: &Thread,
        parent: &str,
        arguments: &Value,
        run_seq: i64,
        specs: &[Spec],
        cancelled: &mut watch::Receiver<Option<Principal>>,
    ) -> Result<Option<Ending>> {
        let object = arguments
            .as_object()
            .ok_or_else(|| Error::Invalid("exec arguments must be an object".into()))?;
        if object.keys().any(|key| key != "source" && key != "fuel") {
            return Err(Error::Invalid("unknown exec argument".into()));
        }
        let source = object
            .get("source")
            .and_then(Value::as_str)
            .filter(|source| !source.is_empty() && source.len() <= 65_536)
            .ok_or_else(|| Error::Invalid("exec source must be 1..=65536 bytes".into()))?;
        let fuel = match object.get("fuel") {
            Some(value) => value
                .as_u64()
                .filter(|fuel| (1..=1_000_000).contains(fuel))
                .ok_or_else(|| Error::Invalid("exec fuel must be 1..=1000000".into()))?,
            None => 50_000,
        };
        let cell = cell_id(thread.id, parent);
        loop {
            let recovered = self.recover_script_child(thread, parent, run_seq).await?;
            let request = match recovered {
                None => json!({"op":"start", "cell_id":cell, "source":source, "fuel":fuel}),
                Some(child) => match child.state {
                    ScriptChildState::Proposed
                    | ScriptChildState::PendingApproval
                    | ScriptChildState::Approved
                    | ScriptChildState::Running => {
                        if let Some(ending) = self
                            .resolve_child_call(thread, run_seq, &child.call_id, specs, cancelled)
                            .await?
                        {
                            return Ok(Some(ending));
                        }
                        continue;
                    }
                    ScriptChildState::Done(result) => json!({"op":"resume", "cell_id":cell,
                        "snapshot":STANDARD.encode(&child.snapshot), "sha256":hex(&child.sha256),
                        "call_id":child.call.id, "result":result}),
                    ScriptChildState::Uncertain => {
                        return Ok(Some(Ending::Failed(RECONCILIATION.into())));
                    }
                    ScriptChildState::Denied
                    | ScriptChildState::Failed
                    | ScriptChildState::Cancelled => {
                        self.call_result(
                            thread,
                            parent,
                            "exec",
                            "failed",
                            &Outcome::error("A script tool call did not complete."),
                        )
                        .await?;
                        return Ok(None);
                    }
                },
            };
            let request = tokio::task::spawn_blocking(move || serde_json::to_vec(&request))
                .await
                .map_err(|error| {
                    Error::Internal(format!("script request encoder failed: {error}"))
                })??;
            let response = match self.reach(thread, parent, cancelled).await? {
                Reach::Ready(mut session) => {
                    let response = session
                        .key
                        .run_verified_script_runner(
                            &session.target,
                            request,
                            cell,
                            Duration::from_secs(30),
                            &mut session.flag,
                        )
                        .await;
                    let activity = session.ticket.require_activity().await;
                    session.close().await;
                    if let Some(by) = cancelled.borrow().clone() {
                        return Ok(Some(Ending::Cancelled(Some(by))));
                    }
                    activity?;
                    response?
                }
                Reach::Unreachable(outcome) => return Err(Error::Internal(outcome.text)),
                Reach::AccessLost(why) => return Ok(Some(Ending::AccessLost(why))),
            };
            match response {
                ValidatedResponse::Call { call, snapshot, .. } => {
                    self.journal_script_child(
                        thread,
                        ScriptChild {
                            parent,
                            run_seq,
                            step_index: None,
                            call: &call,
                            snapshot: &snapshot,
                        },
                    )
                    .await?;
                }
                ValidatedResponse::Done(result) => {
                    self.call_result(
                        thread,
                        parent,
                        "exec",
                        "done",
                        &Outcome::ok(result.to_string()),
                    )
                    .await?;
                    return Ok(None);
                }
                ValidatedResponse::FuelExhausted => {
                    self.call_result(
                        thread,
                        parent,
                        "exec",
                        "failed",
                        &Outcome::error("Script fuel exhausted."),
                    )
                    .await?;
                    return Ok(None);
                }
            }
        }
    }
}
