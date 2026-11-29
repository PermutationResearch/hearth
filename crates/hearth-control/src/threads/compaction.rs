//! Background compaction (§6.2): after a turn, while its thread is idle,
//! build the summaries the next turn would otherwise wait for.
//!
//! A pass holds no lease and changes nothing a turn relies on.
//!
//! - It plans from one locked version of the thread's memory.
//! - It stores a summary only if, under the thread lock, the thread is still
//!   idle and its memory is still that version. Otherwise it records
//!   `superseded` and stops, and the next turn builds what is left inline
//!   (from what was stored).
//! - Each compressor call is in the ledger like any other (owner
//!   `<instance>:compact:<id>`) and counts against the thread's budget.
//! - Its summary carries the same provenance (migration 32).
//! - A pass touches no tool call, grant or approval.
//!
//! Turn recovery leaves these calls alone. [`Threads::recover`] marks one
//! abandoned by age, without proving its process or upstream stopped. Late
//! observed usage is retained, but that response cannot publish a summary.
//! Opt-in: `background_compaction` in the config.

use super::*;

/// Why a background pass ended.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CompactionEnd {
    /// Nothing is left that the next turn would wait for.
    Done,
    /// A turn started, memory changed, or recovery settled the call before publication.
    Superseded,
    /// The thread is not idle, cannot run, or used its budget.
    Stopped,
    /// The compressor failed; the next turn retries inline.
    Failed,
}

/// The owner marker of background compaction calls in `model_calls`.
pub(super) const COMPACT_OWNER: &str = ":compact:";

/// What a thread's memory is at: its log length and its view.
pub(super) async fn memory_version(
    client: &impl GenericClient,
    id: Uuid,
) -> Result<(i64, Option<String>)> {
    let row = client
        .query_one(
            "SELECT (SELECT count(*) FROM thread_memory_log WHERE thread_id = $1),
                    (SELECT parts::text || '/' || coalesce(target::text, '')
                       FROM thread_memory_view WHERE thread_id = $1)",
            &[&id],
        )
        .await?;
    Ok((row.get(0), row.get(1)))
}

/// A background model call without a known outcome cannot be issued again.
pub(super) async fn unresolved(
    client: &impl GenericClient,
    id: Uuid,
    live_local: Option<&str>,
) -> Result<bool> {
    Ok(client
        .query_one(
            "SELECT EXISTS (
  SELECT 1 FROM model_calls c
  WHERE c.thread_id = $1 AND c.purpose = 'compress' AND strpos(c.owner, $2) > 0
    AND ((c.outcome IS NULL AND ($3::text IS NULL OR left(c.owner, length($3 || $2)) <> $3 || $2))
      OR ((c.outcome = 'abandoned' OR EXISTS (
            SELECT 1 FROM thread_events e WHERE e.thread_id = c.thread_id
              AND e.kind = 'context.compaction' AND e.payload->>'model_call' = c.id::text
              AND e.payload->>'reconciliation_required' = 'true'))
          AND NOT EXISTS (SELECT 1 FROM compaction_authorizations a WHERE a.model_call_id = c.id)))
)",
            &[&id, &COMPACT_OWNER, &live_local],
        )
        .await?
        .get(0))
}

/// Idle and leased to no one: no turn runs or waits.
async fn idle(client: &impl GenericClient, id: Uuid) -> Result<bool> {
    Ok(client
        .query_one(
            "SELECT coalesce(state = 'idle' AND lease_owner IS NULL, false) FROM threads WHERE id = $1",
            &[&id],
        )
        .await?
        .get(0))
}

impl Threads {
    /// Start a background pass for `id`, unless the option is off, there is
    /// no compressor, or a pass for it is already running here.
    pub(super) fn after_turn(&self, id: Uuid) {
        if !self.inner.background_compaction || self.inner.models.compressor().is_none() {
            return;
        }
        let mut passes = self.inner.compactions.lock().unwrap();
        if passes.contains_key(&id) {
            return;
        }
        let this = self.clone();
        // Held while spawning, so the task cannot remove its handle before
        // it is inserted.
        let task = tokio::spawn(async move {
            if let Err(err) = this.compact_idle(id).await {
                eprintln!("hearth-control: thread {id}: background compaction: {err}");
            }
            this.inner.compactions.lock().unwrap().remove(&id);
        });
        passes.insert(id, task);
    }

    /// One background pass over `id` (see the module documentation).
    pub async fn compact_idle(&self, id: Uuid) -> Result<CompactionEnd> {
        let thread = self.thread(id).await?;
        if thread.execution_block_reason().is_some() {
            return Ok(CompactionEnd::Stopped);
        }
        let Some(compressor) = self.inner.models.compressor() else {
            return Ok(CompactionEnd::Stopped);
        };
        let owner = format!("{}{COMPACT_OWNER}{}", self.inner.instance, Uuid::new_v4());
        loop {
            let (mut tree, mut version, build) = {
                let mut client = self.inner.pool.get().await?;
                let tx = client.transaction().await?;
                lock(&tx, id).await?;
                if unresolved(&tx, id, None).await? {
                    return Ok(CompactionEnd::Stopped);
                }
                if !idle(&tx, id).await? {
                    return Ok(CompactionEnd::Stopped);
                }
                let mut tree = memory::load(&tx, id, self.inner.limits).await?;
                let plan = tree.plan(4, &Default::default());
                for resolved in &plan.verbatim {
                    memory::save_node(&tx, id, &tree, resolved, None).await?;
                }
                if !plan.verbatim.is_empty() {
                    memory::save_view(&tx, id, &tree).await?;
                }
                let version = memory_version(&tx, id).await?;
                tx.commit().await?;
                let needed = tree.pending() > 0 || tree.view_target().is_some();
                if plan.build.is_empty() || !needed {
                    return Ok(CompactionEnd::Done);
                }
                (tree, version, plan.build)
            };
            for part in build {
                if self.budget_spent(id).await? {
                    return Ok(CompactionEnd::Stopped);
                }
                let request = tree
                    .request(part)
                    .ok_or_else(|| Error::Internal(format!("no sources for {part:?}")))?;
                // The call starts only on an idle thread, and says so.
                let call = {
                    let mut client = self.inner.pool.get().await?;
                    let tx = client.transaction().await?;
                    lock(&tx, id).await?;
                    if !idle(&tx, id).await? || memory_version(&tx, id).await? != version {
                        return Ok(CompactionEnd::Superseded);
                    }
                    if calls::starter_access(&tx, &thread).await?.is_some() {
                        return Ok(CompactionEnd::Stopped);
                    }
                    let call = ledger::start(
                        &tx,
                        CallFor {
                            thread: id,
                            team: thread.team_id,
                            machine: thread.machine_id,
                            user: thread.started_by,
                            purpose: "compress",
                            model: &compressor.config.name,
                            owner: &owner,
                        },
                    )
                    .await?;
                    let event = insert_event(
                        &tx,
                        id,
                        &Principal::System,
                        "context.compaction",
                        json!({"state": "started", "model_call": call, "scope": "memory_part",
                               "background": true, "source_bytes": request.user.len()}),
                    )
                    .await?;
                    tx.commit().await?;
                    self.publish(id, Live::Event(event));
                    call
                };
                let key = format!("thread-{id}:{call}");
                let mut ignore = |_: &str| {};
                let reply = crate::models::with_evaluation_scope(
                    self.evaluation_scope(&thread, crate::evaluation_funding::Purpose::Compress),
                    compressor.complete(request.system, &request.user, &key, &mut ignore),
                )
                .await;
                let reply = match reply {
                    Ok(reply) => reply,
                    Err(error) => {
                        self.compressor_failed(id, call, &owner, &error, true)
                            .await?;
                        return Ok(CompactionEnd::Failed);
                    }
                };
                let mut client = self.inner.pool.get().await?;
                let tx = client.transaction().await?;
                lock(&tx, id).await?;
                tx.batch_execute("SAVEPOINT publication").await?;
                let published: Result<(bool, StoredEvent)> = async {
                    // Stored only on the version it was planned from, while no
                    // turn runs: a turn that started meanwhile builds its own.
                    let open: bool = tx
                        .query_one(
                            "SELECT outcome IS NULL FROM model_calls WHERE id = $1",
                            &[&call],
                        )
                        .await?
                        .get(0);
                    if !open || !idle(&tx, id).await? || memory_version(&tx, id).await? != version {
                        let event = insert_event(
                        &tx,
                        id,
                        &Principal::System,
                        "context.compaction",
                        json!({"state": "superseded", "model_call": call, "scope": "memory_part",
                               "background": true}),
                    )
                    .await?;
                        return Ok((true, event));
                    }
                    let (line, source) = tree.line_from_reply(part, &reply.text);
                    let resolved = tree.resolve(part, line, source);
                    memory::save_node(&tx, id, &tree, &resolved, Some(call)).await?;
                    memory::save_view(&tx, id, &tree).await?;
                    let event = insert_event(
                        &tx,
                        id,
                        &Principal::System,
                        "context.compaction",
                        json!({"state": "installed", "model_call": call, "scope": "memory_part",
                           "background": true, "summary_bytes": resolved.node.text.len(),
                           "source_bytes": request.user.len()}),
                    )
                    .await?;
                    version = memory_version(&tx, id).await?;
                    Ok((false, event))
                }
                .await;
                run::settle_publication(
                    &tx,
                    id,
                    call,
                    &owner,
                    &reply.usage,
                    &published,
                    ledger::Outcome::Ok,
                    reply.first_delta_ms,
                )
                .await?;
                tx.commit().await?;
                let (superseded, event) = published?;
                self.publish(id, Live::Event(event));
                if superseded {
                    return Ok(CompactionEnd::Superseded);
                }
            }
        }
    }

    /// Fence background calls by age, not proof their process stopped. No lease
    /// covers them, so a call still open past the compressor's timeout and
    /// one lease is marked `abandoned`, and its thread's journal says so.
    /// Part of [`Threads::recover`]. Returns how many were settled.
    pub(super) async fn settle_background_compaction(&self) -> Result<usize> {
        let Some(compressor) = self.inner.models.compressor() else {
            return Ok(0);
        };
        let stale = compressor.config.timeout_secs as f64 + self.inner.lease.as_secs_f64();
        let mut client = self.inner.pool.get().await?;
        let calls = client
            .query(
                "SELECT id, thread_id FROM model_calls
                  WHERE purpose = 'compress' AND outcome IS NULL AND strpos(owner, $1) > 0
                    AND started_at < clock_timestamp() - make_interval(secs => $2)
                  ORDER BY id",
                &[&COMPACT_OWNER, &stale],
            )
            .await?;
        let mut settled = 0;
        for row in calls {
            let (call, thread): (i64, Uuid) = (row.get(0), row.get(1));
            let tx = client.transaction().await?;
            lock(&tx, thread).await?;
            let finished = tx
                .execute(
                    "UPDATE model_calls SET outcome = 'abandoned', finished_at = clock_timestamp(),
                            error = 'the background model call exceeded its recovery deadline; outcome unknown'
                      WHERE id = $1 AND outcome IS NULL",
                    &[&call],
                )
                .await?;
            if finished == 1 {
                let event = insert_event(
                    &tx,
                    thread,
                    &Principal::System,
                    "context.compaction",
                    json!({"state": "failed", "model_call": call, "scope": "memory_part",
                           "background": true, "reason": "control_plane_restart",
                           "outcome": "abandoned", "reconciliation_required": true,
                           "error": "The control plane stopped during background compaction; the model outcome is unknown."}),
                )
                .await?;
                tx.commit().await?;
                self.publish(thread, Live::Event(event));
                settled += 1;
            } else {
                tx.commit().await?;
            }
        }
        Ok(settled)
    }
}
