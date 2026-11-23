//! Fencing a machine's provider sessions, and restoring its disk from a
//! session checkpoint (docs/plans/session-restore.md). Both stop the machine
//! through the host first: only its confirmation retires a session whose guest
//! can no longer sign cleanup. No thread is resumed afterwards; interrupted
//! work stays ended, and the next human message starts a fresh turn.
//!
//! A restore destroys nothing (docs/plans/undoable-restore.md). The host
//! keeps the replaced disk, and its head is published as a checkpoint like
//! any other, so restoring that undoes the restore.
use super::sessions::{
    CheckpointConsistency, FencedSession, HostCheckpoint, HostRestored, HostStop, fence_machine,
};
use super::*;
use crate::audit::Outcome as AuditOutcome;
use crate::registry::{Host, Machine};
use crate::service::Target;
use crate::tools::{self, Class, Spec};

/// What fencing (and restoring) a machine did.
#[derive(Clone, Debug, Serialize)]
pub struct MachineRecovery {
    /// The host's stop outcome: `clean`, `forced` or `already_stopped`.
    pub stop_outcome: &'static str,
    pub fenced: Vec<FencedSession>,
    pub restored: Option<RestoredCheckpoint>,
}

/// A disk swapped for a clone of a published checkpoint.
#[derive(Clone, Debug, Serialize)]
pub struct RestoredCheckpoint {
    pub checkpoint: Uuid,
    /// The thread whose journal published it.
    pub thread: Uuid,
    /// The journal head it was taken under: later events are not on the disk.
    pub journal_seq: i64,
    pub journal_sha256: String,
    pub snapshot: HostCheckpoint,
    /// This restore, as the host names the disk it kept.
    pub restore: Uuid,
    /// The replaced disk's head, published as a checkpoint: restoring it
    /// undoes this restore.
    pub before: Uuid,
    /// Where the host keeps the replaced disk.
    pub kept: String,
    /// Other threads on the machine whose journals now say so.
    pub notified_threads: Vec<Uuid>,
    /// Calls after the watermark that the restore does not undo.
    pub outside_effects: Vec<OutsideEffect>,
    /// Total outside effects, including any omitted from the bounded list.
    pub outside_effects_total: usize,
    /// Calls after the watermark that only touched the machine's files: the
    /// restore undoes them.
    pub undone_calls: usize,
}

/// A call journaled after a checkpoint's watermark that may have reached
/// outside the machine, so restoring its disk does not undo it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct OutsideEffect {
    pub thread: Uuid,
    pub call_id: String,
    pub tool: String,
    /// When it started, in Unix seconds.
    pub at: i64,
    /// What became of it (`done`, `failed`, `uncertain`, ...), as recorded.
    pub state: Option<String>,
    /// Its arguments as journaled (and redacted then), cut short.
    pub summary: String,
}

/// What restoring a machine to a checkpoint would not undo.
#[derive(Clone, Debug, Serialize)]
pub struct RestorePreview {
    pub checkpoint: Uuid,
    pub thread: Uuid,
    pub outside_effects: Vec<OutsideEffect>,
    /// Total outside effects, including any omitted from the bounded list.
    pub outside_effects_total: usize,
    pub undone_calls: usize,
}

/// A checkpoint the journal published for a machine.
#[derive(Clone, Debug, Serialize)]
pub struct MachineCheckpoint {
    pub id: Uuid,
    pub thread: Uuid,
    pub thread_title: String,
    /// `builtin` or `native` for a turn's, `pre_restore` for the head a
    /// restore replaced.
    pub kind: &'static str,
    /// The person's last message before it, cut short.
    pub message: Option<String>,
    /// When it was published, in Unix seconds.
    pub at: i64,
    pub consistency: CheckpointConsistency,
    /// `live` (restorable), `retired` or `discarded`.
    pub standing: &'static str,
    /// The restore that took it, for a `pre_restore` checkpoint.
    pub restore: Option<Uuid>,
}

/// Tools whose changing calls only touch the machine's files.
const DISK_ONLY: [&str; 3] = ["write_file", "edit_file", "lsp_rename"];

/// How a restore of the machine's disk stands to a call.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Effect {
    /// It changed nothing.
    None,
    /// It only touched the machine's files: the restore undoes it.
    Undone,
    /// It may have reached outside the machine: the restore does not undo it.
    Outside,
}

/// A tool the control plane no longer knows may have done anything.
fn effect(spec: Option<&Spec>, arguments: &Value) -> Effect {
    let Some(spec) = spec else {
        return Effect::Outside;
    };
    if !tools::changes(spec, arguments) {
        Effect::None
    } else if spec.class == Class::Inside && DISK_ONLY.contains(&spec.name) {
        Effect::Undone
    } else {
        Effect::Outside
    }
}

/// The calls that cap a restore's list, so its journal event stays small.
const MAX_OUTSIDE_EFFECTS: usize = 100;
const SUMMARY_CHARS: usize = 160;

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
        who.require_browser("Fencing a machine")?;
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
        who.require_browser("Restoring a machine")?;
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
                        "restore": restored.restore, "before": restored.before,
                        "kept": restored.kept,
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

    /// Swap the stopped disk for a clone of the checkpoint, and journal it:
    /// the replaced disk's head as a new checkpoint, the restore in the
    /// checkpoint's thread, and a notice in every other thread on the machine
    /// with events after its watermark.
    async fn restore_published<R: HostRpc>(
        &self,
        control: &Control<R>,
        tx: &impl GenericClient,
        who: &Principal,
        machine: &Machine,
        host: &Host,
        published: &Published,
    ) -> Result<(RestoredCheckpoint, Vec<(Uuid, StoredEvent)>)> {
        let restore = Uuid::new_v4();
        let before = Uuid::new_v4();
        let reply = control
            .rpc()
            .call(
                host,
                &json!({
                    "op": "restore", "name": machine.host_machine_name,
                    "id": published.id.simple().to_string(), "guid": published.snapshot.guid,
                    "restore": restore.simple().to_string(), "before": before.simple().to_string(),
                }),
            )
            .await?;
        let report: HostRestored = serde_json::from_value(reply)
            .map_err(|_| Error::Host("the host returned an invalid restore".into()))?;
        // A checkpoint can move to another of the machine's disks; its guid is
        // what identifies it.
        if report.checkpoint.guid != published.snapshot.guid
            || report.checkpoint.machine != machine.host_machine_name
            || report.before.machine != machine.host_machine_name
        {
            return Err(Error::Conflict(
                "the host restored a different checkpoint than the one published".into(),
            ));
        }
        let boundary = watermark(tx, published).await?;
        let (outside_effects, outside_effects_total, undone_calls) =
            self.calls_after(tx, machine.id, boundary).await?;
        let mut events = Vec::new();
        // The replaced disk held everything journaled so far, on every
        // thread: its watermark is the machine's newest event.
        let head = tx
            .query_one(
                "SELECT thread_id, seq, encode(hash, 'hex') FROM thread_events
                  WHERE machine_id=$1 ORDER BY machine_seq DESC LIMIT 1",
                &[&machine.id],
            )
            .await?;
        let head_thread: Uuid = head.get(0);
        let before_event = insert_event(
            tx,
            head_thread,
            who,
            "provider.checkpoint.published",
            json!({
                "turn": "pre_restore", "restore": restore, "restored": published.id,
                "machine": machine.id, "snapshot": report.before, "checkpoint": before,
                "journal_seq": head.get::<_, i64>(1), "journal_sha256": head.get::<_, String>(2),
            }),
        )
        .await?;
        events.push((head_thread, before_event));
        let restored_event = insert_event(
            tx,
            published.thread,
            who,
            "provider.checkpoint.restored",
            json!({
                "checkpoint": published.id, "machine": machine.id,
                "journal_seq": published.journal_seq, "journal_sha256": published.journal_sha256,
                "snapshot": report.checkpoint, "restore": restore, "before": before,
                "kept": report.kept, "discarded": [], "discarded_checkpoints": [],
                "after_watermark": "not_on_disk",
                "outside_effects": outside_effects, "outside_effects_total": outside_effects_total, "undone_calls": undone_calls,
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
                    "restore": restore, "before": before,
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
                restore,
                before,
                kept: report.kept,
                notified_threads: others,
                outside_effects,
                outside_effects_total,
                undone_calls,
            },
            events,
        ))
    }

    /// What restoring `machine` to `checkpoint` would not undo: the calls
    /// journaled after its watermark that may have reached outside it.
    pub async fn restore_preview<R: HostRpc>(
        &self,
        control: &Control<R>,
        who: &Principal,
        team: &str,
        machine: &str,
        checkpoint: Uuid,
    ) -> Result<RestorePreview> {
        let (machine, _, _) = control
            .machine_for(who, team, machine, Action::RestoreMachine)
            .await?;
        let client = self.inner.pool.get().await?;
        let published = published(&*client, machine.id, checkpoint).await?;
        let boundary = watermark(&*client, &published).await?;
        let (outside_effects, outside_effects_total, undone_calls) =
            self.calls_after(&*client, machine.id, boundary).await?;
        Ok(RestorePreview {
            checkpoint,
            thread: published.thread,
            outside_effects,
            outside_effects_total,
            undone_calls,
        })
    }

    /// Every checkpoint the journal published for `machine`, newest first.
    pub async fn machine_checkpoints<R: HostRpc>(
        &self,
        control: &Control<R>,
        who: &Principal,
        team: &str,
        machine: &str,
    ) -> Result<Vec<MachineCheckpoint>> {
        let (machine, _, _) = control
            .machine_for(who, team, machine, Action::RestoreMachine)
            .await?;
        let client = self.inner.pool.get().await?;
        let rows = client
            .query(
                "WITH c AS (SELECT thread_id, seq, machine_seq, at, kind, payload FROM thread_events
                             WHERE machine_id=$1 AND kind IN ('provider.checkpoint.published',
                                   'provider.checkpoint.retired','provider.checkpoint.restored'))
                 SELECT (p.payload->>'checkpoint')::uuid, p.thread_id, t.title, p.payload,
                        extract(epoch FROM p.at)::bigint,
                        EXISTS (SELECT 1 FROM c r WHERE r.kind='provider.checkpoint.retired'
                                  AND r.payload->>'checkpoint'=p.payload->>'checkpoint'),
                        EXISTS (SELECT 1 FROM c r WHERE r.kind='provider.checkpoint.restored'
                                  AND r.payload->'discarded_checkpoints' @> jsonb_build_array(p.payload->>'checkpoint')),
                        (SELECT m.payload->>'text' FROM thread_events m
                          WHERE m.thread_id=p.thread_id AND m.kind='user.message' AND m.seq<p.seq
                          ORDER BY m.seq DESC LIMIT 1)
                   FROM c p JOIN threads t ON t.id=p.thread_id
                  WHERE p.kind='provider.checkpoint.published' AND p.payload->>'machine'=$2
                  ORDER BY p.machine_seq DESC",
                &[&machine.id, &machine.id.to_string()],
            )
            .await?;
        rows.iter()
            .map(|row| {
                let payload: Value = row.get(3);
                let kind = match payload["turn"].as_str() {
                    Some("builtin") => "builtin",
                    Some("pre_restore") => "pre_restore",
                    _ => "native",
                };
                let consistency = serde_json::from_value(
                    payload["snapshot"]["consistency"].clone(),
                )
                .map_err(|_| Error::Internal("a published checkpoint has no consistency".into()))?;
                Ok(MachineCheckpoint {
                    id: row.get(0),
                    thread: row.get(1),
                    thread_title: row.get(2),
                    kind,
                    message: (kind != "pre_restore")
                        .then(|| row.get::<_, Option<String>>(7))
                        .flatten()
                        .map(|text| tools::cut(&text, SUMMARY_CHARS)),
                    at: row.get(4),
                    consistency,
                    standing: if row.get::<_, bool>(5) {
                        "retired"
                    } else if row.get::<_, bool>(6) {
                        "discarded"
                    } else {
                        "live"
                    },
                    restore: payload["restore"]
                        .as_str()
                        .and_then(|r| Uuid::parse_str(r).ok()),
                })
            })
            .collect()
    }

    /// The calls started on `machine` after machine sequence `boundary`: the
    /// ones a restore does not undo, and how many it does.
    async fn calls_after(
        &self,
        client: &impl GenericClient,
        machine: Uuid,
        boundary: i64,
    ) -> Result<(Vec<OutsideEffect>, usize, usize)> {
        let rows = client
            .query(
                "SELECT DISTINCT ON (e.thread_id, e.payload->>'call_id')
                        e.thread_id, e.payload->>'call_id', e.payload->>'tool', e.payload->'arguments',
                        extract(epoch FROM e.at)::bigint, c.state, e.machine_seq
                   FROM thread_events e
                   LEFT JOIN thread_tool_calls c
                     ON c.thread_id=e.thread_id AND c.call_id=e.payload->>'call_id'
                  WHERE e.machine_id=$1 AND e.kind='tool.started' AND e.machine_seq>$2
                  ORDER BY e.thread_id, e.payload->>'call_id', e.machine_seq",
                &[&machine, &boundary],
            )
            .await?;
        let mut specs = self.specs();
        specs.push(tools::skill_spec());
        specs.extend(tools::goal_specs(true));
        let mut calls: Vec<(i64, OutsideEffect)> = Vec::new();
        let mut undone = 0;
        for row in &rows {
            let tool: String = row.get::<_, Option<String>>(2).unwrap_or_default();
            let arguments: Value = row.get::<_, Option<Value>>(3).unwrap_or(Value::Null);
            match effect(specs.iter().find(|s| s.name == tool), &arguments) {
                Effect::None => {}
                Effect::Undone => undone += 1,
                Effect::Outside => {
                    let summary = match arguments["command"].as_str() {
                        Some(command) => command.to_string(),
                        None => arguments.to_string(),
                    };
                    calls.push((
                        row.get(6),
                        OutsideEffect {
                            thread: row.get(0),
                            call_id: row.get::<_, Option<String>>(1).unwrap_or_default(),
                            tool,
                            at: row.get(4),
                            state: row.get(5),
                            summary: tools::cut(&summary, SUMMARY_CHARS),
                        },
                    ));
                }
            }
        }
        calls.sort_by_key(|(seq, _)| *seq);
        let total = calls.len();
        Ok((
            calls
                .into_iter()
                .take(MAX_OUTSIDE_EFFECTS)
                .map(|(_, call)| call)
                .collect(),
            total,
            undone,
        ))
    }

    fn publish_all(&self, events: Vec<(Uuid, StoredEvent)>) {
        for (thread, event) in events {
            self.publish(thread, Live::Event(event));
        }
    }
}

/// The machine sequence of a checkpoint's watermark: events after it are not
/// on its disk.
async fn watermark(client: &impl GenericClient, published: &Published) -> Result<i64> {
    Ok(client
        .query_one(
            "SELECT machine_seq FROM thread_events WHERE thread_id=$1 AND seq=$2",
            &[&published.thread, &published.journal_seq],
        )
        .await?
        .get(0))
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

#[cfg(test)]
mod tests {
    use super::*;

    fn spec(name: &str) -> Spec {
        tools::builtin()
            .into_iter()
            .find(|s| s.name == name)
            .unwrap_or_else(|| panic!("no builtin tool {name}"))
    }

    #[test]
    fn a_restore_undoes_only_calls_that_touched_the_machines_files() {
        assert_eq!(
            effect(
                Some(&spec("write_file")),
                &json!({"path": "a", "content": "b"})
            ),
            Effect::Undone
        );
        assert_eq!(
            effect(Some(&spec("edit_file")), &json!({"path": "a"})),
            Effect::Undone
        );
        assert_eq!(
            effect(
                Some(&spec("bash")),
                &json!({"command": "git push origin main"})
            ),
            Effect::Outside,
            "a command can reach anything"
        );
        assert_eq!(
            effect(Some(&spec("read_file")), &json!({"path": "a"})),
            Effect::None,
            "a read changes nothing"
        );
        assert_eq!(
            effect(None, &json!({})),
            Effect::Outside,
            "an unknown tool may have done anything"
        );
    }
}
