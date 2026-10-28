//! Fencing a machine's provider sessions, and restoring its disk from a
//! session checkpoint (docs/plans/session-restore.md). Both stop the machine
//! through the host first: only its confirmation retires a session whose guest
//! can no longer sign cleanup. No thread is resumed afterwards; interrupted
//! work stays ended, and the next human message starts a fresh turn.
use super::sessions::{FencedSession, HostCheckpoint, HostRestored, HostStop, fence_machine};
use super::*;
use crate::audit::Outcome as AuditOutcome;
use crate::registry::{Host, Machine};
use crate::service::Target;

/// What fencing (and restoring) a machine did.
#[derive(Clone, Debug, Serialize)]
pub struct MachineRecovery {
    /// The host's stop outcome: `clean`, `forced` or `already_stopped`.
    pub stop_outcome: &'static str,
    pub fenced: Vec<FencedSession>,
    pub restored: Option<RestoredCheckpoint>,
}

/// A disk rolled back to a published checkpoint.
#[derive(Clone, Debug, Serialize)]
pub struct RestoredCheckpoint {
    pub checkpoint: Uuid,
    /// The thread whose journal published it.
    pub thread: Uuid,
    /// The journal head it was taken under: later events are not on the disk.
    pub journal_seq: i64,
    pub journal_sha256: String,
    pub snapshot: HostCheckpoint,
    /// Every newer snapshot and bookmark the host destroyed.
    pub discarded: Vec<String>,
    /// The published checkpoints among them.
    pub discarded_checkpoints: Vec<Uuid>,
    /// Other threads on the machine whose journals now say so.
    pub notified_threads: Vec<Uuid>,
}

/// A `provider.checkpoint.published` event found among a machine's threads.
struct Published {
    id: Uuid,
    thread: Uuid,
    journal_seq: i64,
    journal_sha256: String,
    snapshot: HostCheckpoint,
}

impl Threads {
    /// Stop `machine` and retire every unresolved provider session on it.
    pub async fn fence_machine<R: HostRpc>(
        &self,
        control: &Control<R>,
        who: &Principal,
        team: &str,
        machine: &str,
    ) -> Result<MachineRecovery> {
        let (machine, host, target) = control
            .machine_for(who, team, machine, Action::Stop)
            .await?;
        self.recover_machine(control, who, &machine, &host, target, None)
            .await
    }

    /// Fence `machine`, then roll its disk back to `checkpoint`.
    pub async fn restore_machine<R: HostRpc>(
        &self,
        control: &Control<R>,
        who: &Principal,
        team: &str,
        machine: &str,
        checkpoint: Uuid,
    ) -> Result<MachineRecovery> {
        let (machine, host, target) = control
            .machine_for(who, team, machine, Action::RestoreMachine)
            .await?;
        self.recover_machine(control, who, &machine, &host, target, Some(checkpoint))
            .await
    }

    async fn recover_machine<R: HostRpc>(
        &self,
        control: &Control<R>,
        who: &Principal,
        machine: &Machine,
        host: &Host,
        target: Target,
        checkpoint: Option<Uuid>,
    ) -> Result<MachineRecovery> {
        let mut client = self.inner.pool.get().await?;
        let tx = client.transaction().await?;
        // Held across both host calls, so no turn of these threads starts
        // between the stop and the record of what it retired.
        let threads: Vec<Uuid> = tx
            .query(
                "SELECT id FROM threads WHERE machine_id=$1 ORDER BY id",
                &[&machine.id],
            )
            .await?
            .iter()
            .map(|row| row.get(0))
            .collect();
        if !threads.is_empty() {
            lock_ancestries(&tx, &threads).await?;
        }
        let busy: bool = tx
            .query_one(
                "SELECT EXISTS(SELECT 1 FROM threads WHERE machine_id=$1
                    AND state IN ('running','waiting_approval'))",
                &[&machine.id],
            )
            .await?
            .get(0);
        if busy {
            return Err(Error::Conflict(
                "a turn on this machine is running or waiting for approval; cancel it, or let recovery end it, first".into(),
            ));
        }
        let published = match checkpoint {
            Some(id) => Some(published(&tx, machine.id, id).await?),
            None => None,
        };
        let reason = if checkpoint.is_some() {
            "restore"
        } else {
            "fence"
        };
        let (_, reply) = control
            .stop_admitted_machine(who, machine, host, target, json!({"reason": reason}))
            .await?;
        let stop = HostStop::confirmed(reply)?;
        let (fenced, mut events) = fence_machine(&tx, machine.id, &stop, who).await?;
        let restored = match published {
            None => None,
            Some(published) => {
                match self
                    .restore_published(control, &tx, who, machine, host, &published)
                    .await
                {
                    Ok((restored, restore_events)) => {
                        events.extend(restore_events);
                        Some(restored)
                    }
                    Err(error) => {
                        // The stop happened and its fences stand.
                        control
                            .audit_in(
                                &tx,
                                who,
                                Action::RestoreMachine,
                                AuditOutcome::Failed,
                                target,
                                json!({"checkpoint": published.id, "error": error.message()}),
                            )
                            .await?;
                        tx.commit().await?;
                        self.publish_all(events);
                        return Err(error);
                    }
                }
            }
        };
        if let Some(restored) = &restored {
            control
                .audit_in(
                    &tx,
                    who,
                    Action::RestoreMachine,
                    AuditOutcome::Ok,
                    target,
                    json!({
                        "checkpoint": restored.checkpoint, "thread": restored.thread,
                        "discarded": restored.discarded,
                        "discarded_checkpoints": restored.discarded_checkpoints,
                    }),
                )
                .await?;
        }
        tx.commit().await?;
        self.publish_all(events);
        Ok(MachineRecovery {
            stop_outcome: stop.outcome(),
            fenced,
            restored,
        })
    }

    /// Roll the stopped disk back, and journal what that removed: in the
    /// checkpoint's thread, and in every other thread on the machine with
    /// events after its watermark.
    async fn restore_published<R: HostRpc>(
        &self,
        control: &Control<R>,
        tx: &impl GenericClient,
        who: &Principal,
        machine: &Machine,
        host: &Host,
        published: &Published,
    ) -> Result<(RestoredCheckpoint, Vec<(Uuid, StoredEvent)>)> {
        let reply = control
            .rpc()
            .call(
                host,
                &json!({
                    "op": "restore", "name": machine.host_machine_name,
                    "id": published.id.simple().to_string(), "guid": published.snapshot.guid,
                }),
            )
            .await?;
        let report: HostRestored = serde_json::from_value(reply)
            .map_err(|_| Error::Host("the host returned an invalid restore".into()))?;
        if report.checkpoint.snapshot != published.snapshot.snapshot
            || report.checkpoint.guid != published.snapshot.guid
        {
            return Err(Error::Conflict(
                "the host restored a different checkpoint than the one published".into(),
            ));
        }
        let discarded_checkpoints: Vec<Uuid> = tx
            .query(
                "SELECT (e.payload->>'checkpoint')::uuid FROM thread_events e
                   JOIN threads t ON t.id=e.thread_id
                  WHERE t.machine_id=$1 AND e.kind='provider.checkpoint.published'
                    AND (e.payload->'snapshot'->>'createtxg')::bigint>$2
                    AND NOT EXISTS (SELECT 1 FROM thread_events r JOIN threads u ON u.id=r.thread_id
                         WHERE u.machine_id=$1 AND r.kind='provider.checkpoint.restored'
                           AND r.payload->'discarded_checkpoints' @> jsonb_build_array(e.payload->>'checkpoint'))
                    AND NOT EXISTS (SELECT 1 FROM thread_events r
                         WHERE r.machine_id=$1 AND r.kind='provider.checkpoint.retired'
                           AND r.payload->>'checkpoint'=e.payload->>'checkpoint')
                  ORDER BY e.machine_seq",
                &[&machine.id, &(published.snapshot.createtxg as i64)],
            )
            .await?
            .iter()
            .map(|row| row.get(0))
            .collect();
        let boundary: i64 = tx
            .query_one(
                "SELECT machine_seq FROM thread_events WHERE thread_id=$1 AND seq=$2",
                &[&published.thread, &published.journal_seq],
            )
            .await?
            .get(0);
        let mut events = Vec::new();
        let restored_event = insert_event(
            tx,
            published.thread,
            who,
            "provider.checkpoint.restored",
            json!({
                "checkpoint": published.id, "machine": machine.id,
                "journal_seq": published.journal_seq, "journal_sha256": published.journal_sha256,
                "snapshot": report.checkpoint, "discarded": report.discarded,
                "discarded_checkpoints": discarded_checkpoints,
                "after_watermark": "not_on_disk",
            }),
        )
        .await?;
        events.push((published.thread, restored_event));
        let others: Vec<Uuid> = tx
            .query(
                "SELECT DISTINCT e.thread_id FROM thread_events e JOIN threads t ON t.id=e.thread_id
                  WHERE t.machine_id=$1 AND e.thread_id<>$2 AND e.machine_seq>$3
                  ORDER BY e.thread_id",
                &[&machine.id, &published.thread, &boundary],
            )
            .await?
            .iter()
            .map(|row| row.get(0))
            .collect();
        for thread in &others {
            let event = insert_event(
                tx,
                *thread,
                who,
                "machine.disk.restored",
                json!({
                    "checkpoint": published.id, "checkpoint_thread": published.thread,
                    "machine_seq": boundary, "after_machine_seq": "not_on_disk",
                }),
            )
            .await?;
            events.push((*thread, event));
        }
        Ok((
            RestoredCheckpoint {
                checkpoint: published.id,
                thread: published.thread,
                journal_seq: published.journal_seq,
                journal_sha256: published.journal_sha256.clone(),
                snapshot: report.checkpoint,
                discarded: report.discarded,
                discarded_checkpoints,
                notified_threads: others,
            },
            events,
        ))
    }

    fn publish_all(&self, events: Vec<(Uuid, StoredEvent)>) {
        for (thread, event) in events {
            self.publish(thread, Live::Event(event));
        }
    }
}

/// The published checkpoint `id` of a thread on `machine`, unless an earlier
/// restore discarded its snapshot or retention retired it.
async fn published(tx: &impl GenericClient, machine: Uuid, id: Uuid) -> Result<Published> {
    let row = tx
        .query_opt(
            "SELECT e.thread_id, e.payload FROM thread_events e JOIN threads t ON t.id=e.thread_id
              WHERE t.machine_id=$1 AND e.kind='provider.checkpoint.published'
                AND e.payload->>'checkpoint'=$2 AND e.payload->>'machine'=$3",
            &[&machine, &id.to_string(), &machine.to_string()],
        )
        .await?
        .ok_or_else(|| Error::NotFound(format!("this machine published no checkpoint {id}")))?;
    let discarded: bool = tx
        .query_one(
            "SELECT EXISTS(SELECT 1 FROM thread_events e JOIN threads t ON t.id=e.thread_id
                WHERE t.machine_id=$1 AND e.kind='provider.checkpoint.restored'
                  AND e.payload->'discarded_checkpoints' @> jsonb_build_array($2::text))",
            &[&machine, &id.to_string()],
        )
        .await?
        .get(0);
    if discarded {
        return Err(Error::Conflict(format!(
            "checkpoint {id} was discarded by an earlier restore"
        )));
    }
    let retired: bool = tx
        .query_one(
            "SELECT EXISTS(SELECT 1 FROM thread_events
                WHERE machine_id=$1 AND kind='provider.checkpoint.retired'
                  AND payload->>'checkpoint'=$2)",
            &[&machine, &id.to_string()],
        )
        .await?
        .get(0);
    if retired {
        return Err(Error::Conflict(format!(
            "checkpoint {id} was retired; its snapshot is no longer kept"
        )));
    }
    let payload: Value = row.get(1);
    let field = |name: &str| {
        payload
            .get(name)
            .cloned()
            .ok_or_else(|| Error::Internal(format!("published checkpoint {id} has no {name}")))
    };
    Ok(Published {
        id,
        thread: row.get(0),
        journal_seq: serde_json::from_value(field("journal_seq")?)?,
        journal_sha256: serde_json::from_value(field("journal_sha256")?)?,
        snapshot: serde_json::from_value(field("snapshot")?)?,
    })
}
