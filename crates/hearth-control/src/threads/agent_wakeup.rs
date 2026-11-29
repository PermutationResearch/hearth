//! Subagents started with `wake` wake their parent (docs/plans/thread-orchestration.md,
//! phase 1). Once every such child has ended its turn (finished, failed,
//! stopped, or waiting for a person), one durable `agents.ready` input carries
//! all their reports, claimed with the normal run lease. It is never sent while
//! one of them still works, and each child is reported once: the event and the
//! children's `reported_seq` are written in one transaction, under the
//! parent's lock.
//!
//! The wake is tried when any run ends (the child's parent, then the thread
//! itself, whose children may have ended while it ran). The recovery scan
//! covers a control plane that stopped between a child's end and that try.
//! A parent whose last turn did not complete (a person stopped it, or it
//! failed) is not woken; its children are reported after its next turn.
use super::*;

/// The whole reports one wake carries, in characters. A report is never cut:
/// that could cut the markers around what its agent wrote.
const MAX_REPORTS: usize = 30_000;
/// The list of reports that did not fit, in characters.
const MAX_LEFT_OUT: usize = 2_000;

impl Threads {
    /// After a run of `id` ends: its parent may have been waiting only for
    /// it, and its own waking children may all have ended while it ran.
    pub(super) async fn wake_after_run(&self, id: Uuid) {
        let parent = match self.find(id).await {
            Ok(thread) => thread.and_then(|t| t.parent_thread_id),
            Err(err) => {
                eprintln!("hearth-control: thread {id}: finding its parent to wake: {err}");
                None
            }
        };
        for candidate in parent.into_iter().chain([id]) {
            if let Err(err) = self.wake_parent(candidate).await {
                eprintln!("hearth-control: thread {candidate}: waking it for its subagents: {err}");
            }
        }
    }

    /// Wake every parent that the recovery scan finds ready.
    pub(super) async fn wake_waiting_parents(&self) -> Result<usize> {
        let parents = self
            .inner
            .pool
            .get()
            .await?
            .query(
                "SELECT DISTINCT s.parent_thread_id FROM subagent_spawns s
                   JOIN threads p ON p.id = s.parent_thread_id
                  WHERE s.wake AND s.reported_seq IS NULL AND p.state = 'idle'
                    AND p.provider = 'builtin'
                    AND (SELECT kind FROM thread_events WHERE thread_id = p.id AND kind = ANY($1)
                          ORDER BY seq DESC LIMIT 1) = 'turn.completed'
                  ORDER BY 1",
                &[&TURN_ENDS.as_slice()],
            )
            .await?;
        let mut woken = 0;
        for row in parents {
            if self.wake_parent(row.get(0)).await? {
                woken += 1;
            }
        }
        Ok(woken)
    }

    /// Start `parent`'s next turn with its waking children's reports, if it
    /// is idle after a completed turn and none of them still works.
    async fn wake_parent(&self, parent: Uuid) -> Result<bool> {
        // Most threads have no waking children: answer that without a lock.
        let waiting: bool = self
            .inner
            .pool
            .get()
            .await?
            .query_one(
                "SELECT EXISTS (SELECT 1 FROM subagent_spawns
                                 WHERE parent_thread_id = $1 AND wake AND reported_seq IS NULL)",
                &[&parent],
            )
            .await?
            .get(0);
        if !waiting {
            return Ok(false);
        }
        let mut client = self.inner.pool.get().await?;
        let tx = client.transaction().await?;
        lock_ancestry(&tx, parent).await?;
        let Some(row) = tx
            .query_opt(
                "SELECT model FROM threads t
                  WHERE id = $1 AND state = 'idle' AND provider = 'builtin'
                    AND NOT requires_workspace_migration AND NOT requires_verify_review
                    AND (SELECT kind FROM thread_events WHERE thread_id = t.id AND kind = ANY($2)
                          ORDER BY seq DESC LIMIT 1) = 'turn.completed'",
                &[&parent, &TURN_ENDS.as_slice()],
            )
            .await?
        else {
            return Ok(false);
        };
        if self.inner.models.get(&row.get::<_, String>(0)).is_none() {
            return Ok(false);
        }
        let children = tx
            .query(
                "SELECT s.child_thread_id, c.state = 'running' FROM subagent_spawns s
                   JOIN threads c ON c.id = s.child_thread_id
                  WHERE s.parent_thread_id = $1 AND s.wake AND s.reported_seq IS NULL
                  ORDER BY s.created_at, s.child_thread_id
                    FOR UPDATE OF s",
                &[&parent],
            )
            .await?;
        // One wake for all of them, so never while one still works.
        if children.is_empty() || children.iter().any(|row| row.get::<_, bool>(1)) {
            return Ok(false);
        }
        let ids: Vec<Uuid> = children.iter().map(|row| row.get(0)).collect();
        let mut reports = Vec::with_capacity(ids.len());
        for child in &ids {
            let thread = self.thread_in(&tx, *child).await?;
            let report = self.report_in(&tx, &thread).await?;
            reports.push(Report {
                name: format!("Subagent {child} ({})", thread.title),
                text: report,
            });
        }
        let text = notification(&reports);
        let owner = match self.claim(&tx, parent).await {
            Ok(owner) => owner,
            Err(Error::Conflict(_)) => return Ok(false),
            Err(error) => return Err(error),
        };
        let event = insert_event(
            &tx,
            parent,
            &Principal::System,
            "agents.ready",
            json!({"agents": ids, "text": text}),
        )
        .await?;
        tx.execute(
            "UPDATE subagent_spawns SET reported_seq = $2 WHERE child_thread_id = ANY($1)",
            &[&ids, &event.seq],
        )
        .await?;
        tx.commit().await?;
        drop(client);
        self.publish(parent, Live::Event(event));
        self.spawn_run(parent, owner).await?;
        Ok(true)
    }
}

struct Report {
    name: String,
    text: String,
}

/// The wake's text: as many whole reports as fit, and which ones did not.
fn notification(reports: &[Report]) -> String {
    let mut room = MAX_REPORTS;
    let mut shown = Vec::with_capacity(reports.len());
    let mut left_out = Vec::new();
    for report in reports {
        let line = format!("{}: {}", report.name, report.text);
        let size = line.chars().count();
        if size <= room {
            room -= size;
            shown.push(line);
        } else {
            left_out.push(report.name.as_str());
        }
    }
    let mut text = format!(
        "System subagent notification: every subagent you started with wake has ended \
         its turn ({} in all).\n\n{}",
        reports.len(),
        shown.join("\n\n")
    );
    if !left_out.is_empty() {
        text.push_str(&hearth_optchat::cap_text(
            &format!(
                "\n\nThese reports did not fit here; agent_result reads each one:\n{}",
                left_out.join("\n")
            ),
            MAX_LEFT_OUT,
        ));
    }
    text
}
