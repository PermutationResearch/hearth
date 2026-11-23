//! Switching models: a successor thread continues a thread on another model.
//!
//! A thread's provider binding and model route never change (migration
//! 0018), so a switch starts a new thread instead of rebinding this one:
//! - **A person's decision.** Only the person who started the thread can
//!   ask, over the API, between turns; the agent has no tool for it, so a
//!   model never chooses its successor.
//! - **The same bounds.** The successor runs for the same person on the same
//!   machine, in the same working directory, with the same mode and verify
//!   check. It shares its predecessor's budget: its usage counts there too
//!   (migration 33), as a subagent's counts for its parent.
//! - **An explicit, journaled transfer.** It starts from a copy of the
//!   predecessor's memory: the log, its summaries and the view, so the new
//!   model sees what the old one would have seen. The copy is refused unless
//!   the predecessor's log is what its journal implies. The successor's
//!   `thread.created` names the predecessor and what was copied (the journal
//!   seq it was copied through, the message count and the log's digest); the
//!   predecessor's journal gets `thread.succeeded`. Both are written in one
//!   transaction, with the audit record after.
//! - **Reversible.** The predecessor keeps its binding. Messaging it again
//!   continues on the old model; switching the successor back carries what
//!   the new model did.
//!
//! A revert is a successor on the same model whose memory stops just before
//! a message the person sent: they edit that message and send it again, and
//! the old thread stays as it was. Its link records the cut (`before_seq`,
//! and `through_seq` one below it), so the copy is checked against the
//! journal as of the cut. Summaries that end before the cut are kept; a
//! summary that runs past it gives way to the summaries or messages below it
//! ([`hearth_optchat::view_before`]), so the memory is exact wherever the
//! cut falls.

use std::collections::HashSet;

use super::memory_check::{
    Redactions, implied_entries, implied_entries_through, matches, stored_log,
};
use super::*;

/// What a person asks for: the model to continue on, and what to say to it.
#[derive(Clone, Debug)]
pub struct Successor {
    pub model: String,
    pub message: String,
    /// The client's id for the successor's first turn (AHP `turnId`).
    pub turn_id: Option<String>,
}

/// What a person asks for when reverting: the message to go back to, and
/// what to send in its place.
#[derive(Clone, Debug)]
pub struct Revert {
    /// The journal seq of the `user.message` to go back to.
    pub before_seq: i64,
    pub message: String,
    pub turn_id: Option<String>,
}

/// All continuations use the same authorization, locking and memory transfer.
pub(super) enum Continuation {
    Model(Successor),
    Reload(ReloadConfiguration),
    Revert(Revert),
}

/// What a successor takes over from its predecessor, checked under the
/// predecessor's lock.
pub(super) struct Handover {
    pub from: Uuid,
    pub model: String,
    /// The predecessor's last journal seq the successor takes over: its
    /// last before the switch, or the one before a revert's message.
    pub through_seq: i64,
    /// A revert's message, which the successor's memory stops before.
    pub before_seq: Option<i64>,
    pub messages: usize,
    pub memory_sha256: String,
}

impl Handover {
    /// The successor's `thread.created` `predecessor` field.
    pub fn record(&self) -> Value {
        let mut record = json!({
            "thread": self.from, "model": self.model, "through_seq": self.through_seq,
            "memory_messages": self.messages, "memory_sha256": self.memory_sha256,
        });
        if let Some(before) = self.before_seq {
            record["before_seq"] = json!(before);
        }
        record
    }
}

impl Threads {
    /// Continue thread `id` on `next.model` in a new thread (see the module
    /// documentation). Returns the successor, whose first turn is starting.
    pub async fn succeed<R: HostRpc>(
        &self,
        control: &Control<R>,
        who: &Principal,
        id: Uuid,
        next: Successor,
    ) -> Result<Thread> {
        let from = self
            .authorized(control, who, id, Action::SetThreadMode)
            .await?;
        self.continue_with_configuration(control, who, from, Continuation::Model(next))
            .await
    }

    /// Go back to a message the person sent in thread `id`: a new thread on
    /// the same model whose memory stops just before it, started with
    /// `revert.message` in its place (see the module documentation).
    pub async fn revert<R: HostRpc>(
        &self,
        control: &Control<R>,
        who: &Principal,
        id: Uuid,
        revert: Revert,
    ) -> Result<Thread> {
        who.require_browser("Reverting a thread")?;
        let from = self
            .authorized(control, who, id, Action::SetThreadMode)
            .await?;
        self.continue_with_configuration(control, who, from, Continuation::Revert(revert))
            .await
    }

    /// A reload is a same-model successor; ordinary model changes retain their
    /// original validation. All admission and transfer checks remain shared.
    pub(super) async fn continue_with_configuration<R: HostRpc>(
        &self,
        control: &Control<R>,
        who: &Principal,
        from: Thread,
        continuation: Continuation,
    ) -> Result<Thread> {
        from.require_workspace()?;
        let id = from.id;
        let (next, reload, tools, revert_before) = match continuation {
            Continuation::Model(next) => (next, false, None, None),
            Continuation::Reload(request) => (
                Successor {
                    model: from.model.clone(),
                    message: request.message,
                    turn_id: request.turn_id,
                },
                true,
                request.tools,
                None,
            ),
            Continuation::Revert(revert) => (
                Successor {
                    model: from.model.clone(),
                    message: revert.message,
                    turn_id: revert.turn_id,
                },
                false,
                None,
                Some(revert.before_seq),
            ),
        };
        if from.provider != "builtin" {
            return Err(Error::Conflict(format!(
                "this thread runs on the {} provider, whose session holds its context; start a new thread",
                from.provider
            )));
        }
        if from.parent_thread_id.is_some() {
            return Err(Error::Conflict(
                "a subagent runs on its parent's model; switch the parent thread".into(),
            ));
        }
        if from.teammate_id.is_some() {
            return Err(Error::Conflict(
                "a teammate's thread runs on the teammate's model; change the teammate".into(),
            ));
        }
        if self.inner.models.get(&next.model).is_none() {
            return Err(Error::Invalid(format!("no model named {}", next.model)));
        }
        if !reload && revert_before.is_none() && next.model == from.model {
            return Err(Error::Invalid(format!(
                "this thread already runs on {}",
                next.model
            )));
        }
        let machine = from
            .machine
            .clone()
            .ok_or_else(|| Error::Conflict("this thread's machine was deleted".into()))?;
        self.create_from_provider(
            control,
            who,
            &from.team,
            &machine,
            NewThread {
                message: next.message,
                title: Some(from.title.clone()),
                model: Some(next.model),
                token_budget: None,
                mode: Some(from.mode.clone()),
                workdir: Some(from.workdir.clone()),
                verify: from.verify.clone(),
                id: None,
                turn_id: next.turn_id,
            },
            Origin {
                predecessor: Some(id),
                revert_before,
                configuration_reload: reload,
                configuration_tools: tools,
                ..Origin::default()
            },
            Some("builtin"),
        )
        .await
    }
}

/// Lock the predecessor and check that it can hand over: no turn open, budget
/// left, and a memory log that is what its journal implies. A revert hands
/// over the memory as of just before `before`, which must be a message a
/// person sent in it.
pub(super) async fn prepare(
    tx: &impl GenericClient,
    from: Uuid,
    before: Option<i64>,
) -> Result<Handover> {
    lock(tx, from).await?;
    let row = tx
        .query_one(
            "SELECT state, model, (SELECT coalesce(max(seq), 0) FROM thread_events WHERE thread_id = $1)
               FROM threads WHERE id = $1",
            &[&from],
        )
        .await?;
    let (state, model, last_seq): (String, String, i64) = (row.get(0), row.get(1), row.get(2));
    match state.as_str() {
        "running" | "waiting_approval" => {
            return Err(Error::Conflict(
                "a turn is running in this thread; switch models between turns".into(),
            ));
        }
        "waiting_budget" => {
            return Err(Error::Conflict(
                "this thread has used its token budget, which its successor would share; raise it first"
                    .into(),
            ));
        }
        _ => {}
    }
    let expected = implied_entries(tx, from).await?;
    let log = stored_log(tx, from).await?;
    let redactions = Redactions::load(tx, from).await?;
    if log.len() != expected.len()
        || log
            .iter()
            .zip(&expected)
            .any(|(row, want)| !matches(row, want, &redactions))
    {
        return Err(Error::Conflict(
            "this thread's memory does not match its journal; check it before continuing it on another model"
                .into(),
        ));
    }
    let (through_seq, messages) = match before {
        None => (last_seq, log.len()),
        Some(before) => {
            let kind = tx
                .query_opt(
                    "SELECT kind FROM thread_events WHERE thread_id = $1 AND seq = $2",
                    &[&from, &before],
                )
                .await?
                .map(|row| row.get::<_, String>(0));
            if kind.as_deref() != Some("user.message") {
                return Err(Error::Invalid(
                    "revert to a message a person sent in this thread".into(),
                ));
            }
            let through = before - 1;
            let kept = implied_entries_through(tx, from, through).await?;
            // The memory before a message is a prefix of the whole memory,
            // which matched above.
            if kept.len() > log.len()
                || log
                    .iter()
                    .zip(&kept)
                    .any(|(row, want)| !matches(row, want, &redactions))
            {
                return Err(Error::Conflict(
                    "this thread's memory before that message does not match its journal".into(),
                ));
            }
            (through, kept.len())
        }
    };
    Ok(Handover {
        from,
        model,
        through_seq,
        before_seq: before,
        messages,
        memory_sha256: memory::log_digest(
            log[..messages]
                .iter()
                .map(|row| (row.kind.as_str(), row.text.as_str(), row.at)),
        ),
    })
}

/// Copy the predecessor's memory to the new thread, as it is: the log in
/// order, the summaries with their provenance, and the view. The summaries'
/// digests stay valid, since they cover only their place, their sources and
/// their line. A revert copies the first `handover.messages` messages, the
/// summaries that end by then, and the view cut there.
pub(super) async fn copy_memory(
    tx: &impl GenericClient,
    handover: &Handover,
    to: Uuid,
) -> Result<()> {
    let from = handover.from;
    let cut = handover.messages as i64;
    // One row at a time, in order: the log stays dense (migration 0006).
    for row in tx
        .query(
            "SELECT seq FROM thread_memory_log WHERE thread_id = $1 AND seq < $2 ORDER BY seq",
            &[&from, &cut],
        )
        .await?
    {
        let seq: i64 = row.get(0);
        tx.execute(
            "INSERT INTO thread_memory_log (thread_id, seq, kind, text, at)
             SELECT $2, seq, kind, text, at FROM thread_memory_log WHERE thread_id = $1 AND seq = $3",
            &[&from, &to, &seq],
        )
        .await?;
    }
    let built: HashSet<hearth_optchat::Part> = tx
        .query(
            "INSERT INTO thread_memory_nodes
                    (thread_id, level, idx, text, oldest_at, source, digest, model_call, prompt_sha256, made_at)
             SELECT $2, level, idx, text, oldest_at, source, digest, model_call, prompt_sha256, made_at
               FROM thread_memory_nodes
              WHERE thread_id = $1 AND (idx + 1) * (1::bigint << level) <= $3
             RETURNING level, idx",
            &[&from, &to, &cut],
        )
        .await?
        .iter()
        .map(|row| hearth_optchat::Part {
            level: row.get::<_, i32>(0) as u32,
            index: row.get::<_, i64>(1) as u64,
        })
        .collect();
    if handover.before_seq.is_none() {
        tx.execute(
            "INSERT INTO thread_memory_view (thread_id, parts, target)
             SELECT $2, parts, target FROM thread_memory_view WHERE thread_id = $1",
            &[&from, &to],
        )
        .await?;
        return Ok(());
    }
    let Some(view) = tx
        .query_opt(
            "SELECT parts, target FROM thread_memory_view WHERE thread_id = $1",
            &[&from],
        )
        .await?
    else {
        return Ok(());
    };
    let parts = memory::parts_from_json(&view.get::<_, Value>(0))?;
    let kept = hearth_optchat::view_before(&parts, cut as u64, |part| built.contains(&part));
    tx.execute(
        "INSERT INTO thread_memory_view (thread_id, parts, target) VALUES ($1, $2, $3)",
        &[
            &to,
            &memory::parts_to_json(&kept),
            &view.get::<_, Option<i32>>(1),
        ],
    )
    .await?;
    Ok(())
}
