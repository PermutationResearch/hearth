//! A checkpoint's bytes are a ZFS snapshot of the session machine's disk; the
//! journal records its identity and the journal head it was taken under.
//! Publishing grants no restore or resume authority: restore must fence the
//! old epoch and treat interrupted work as uncertain. Retention retires a
//! checkpoint in the journal before the host destroys its snapshot
//! (docs/plans/turn-checkpoints.md).
use super::*;
use crate::hostrpc::HostRpc;
use crate::registry;
use crate::service::Control;
use serde::{Deserialize, Serialize};

/// How long an unpublished checkpoint snapshot may still be on its way to
/// publication, by the host's clock. A turn's publication is bounded far
/// below this, so an older unpublished snapshot is an orphan.
const UNPUBLISHED_GRACE_SECS: u64 = 3600;

/// What the snapshot's bytes can be trusted to hold, as the host judged it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CheckpointConsistency {
    /// The machine was stopped with no disk writer.
    Stopped,
    /// The machine may have been writing: what a power cut would leave.
    Crash,
}

/// The host's report of a checkpoint snapshot (`hearth-host rpc`, op
/// `checkpoint`). Unknown fields are refused, so a changed host is noticed.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct HostCheckpoint {
    pub machine: String,
    pub snapshot: String,
    pub guid: String,
    pub createtxg: u64,
    pub created_unix: u64,
    pub consistency: CheckpointConsistency,
}

impl HostCheckpoint {
    /// The checkpoint id its snapshot name carries, if it is a Hearth one.
    fn id(&self) -> Option<Uuid> {
        let (_, id) = self.snapshot.rsplit_once("@checkpoint-")?;
        if id.len() != 32 || !id.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f')) {
            return None;
        }
        Uuid::try_parse(id).ok()
    }
}

/// The host's list of a machine's checkpoint snapshots, oldest first, with
/// its clock (op `checkpoints`).
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
struct HostCheckpoints {
    now_unix: u64,
    checkpoints: Vec<HostCheckpoint>,
}

/// The host's report of a restore (op `restore`): the checkpoint the disk is
/// back at, and every newer snapshot and bookmark the rollback destroyed.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub(in crate::threads) struct HostRestored {
    pub checkpoint: HostCheckpoint,
    pub discarded: Vec<String>,
}

/// The host's report of a release (op `release_checkpoint`).
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
struct HostReleased {
    snapshot: String,
    released: bool,
}

/// A host snapshot the journal names, taken while the thread's journal head
/// was `journal_seq` (hash `journal_sha256`). Disk writes the journal does
/// not record may follow the head unless the snapshot is `stopped`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct PublishedCheckpoint {
    pub id: Uuid,
    /// The machine whose disk it is.
    pub machine: Uuid,
    pub journal_seq: i64,
    pub journal_sha256: String,
    pub snapshot: HostCheckpoint,
    /// The `provider.checkpoint.published` event.
    pub event_seq: i64,
}

/// The authority a turn's checkpoint is published under.
#[derive(Clone, Copy, Debug)]
pub enum CheckpointTurn<'a> {
    /// A native turn: its live provider session.
    Native(&'a SessionLease),
    /// A built-in turn on `thread`: this process's run lease. `turn` is the
    /// seq of its `turn.started` event.
    Builtin { thread: Uuid, turn: i64 },
}

impl CheckpointTurn<'_> {
    pub fn thread(&self) -> Uuid {
        match self {
            CheckpointTurn::Native(lease) => lease.scope.thread,
            CheckpointTurn::Builtin { thread, .. } => *thread,
        }
    }

    /// The turn's identity in its checkpoint events.
    fn describe(&self, machine: Uuid) -> Value {
        match self {
            CheckpointTurn::Native(lease) => json!({
                "session": lease.scope.session, "run": lease.scope.run,
                "epoch": lease.scope.epoch, "machine": machine,
            }),
            CheckpointTurn::Builtin { turn, .. } => json!({
                "turn": "builtin", "turn_seq": turn, "machine": machine,
            }),
        }
    }
}

/// Why a turn took no checkpoint, as its journal records it. Host error
/// text stays in the log: it can name pool paths.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum CheckpointFailure {
    /// The host refused, failed or could not be reached.
    Host,
    /// The checkpoint took longer than its bound.
    Timeout,
    /// The journal moved, the turn's authority lapsed, or the host reported
    /// a different snapshot.
    Conflict,
    Error,
}

impl CheckpointFailure {
    pub fn of(error: &Error) -> Self {
        match error {
            Error::Host(_) => CheckpointFailure::Host,
            Error::Conflict(_) => CheckpointFailure::Conflict,
            _ => CheckpointFailure::Error,
        }
    }
}

/// Where a checkpoint the journal published stands now.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Standing {
    /// Restorable.
    Live,
    /// Retention retired it.
    Retired,
    /// A restore to an older checkpoint destroyed it.
    Discarded,
}

/// A checkpoint the journal published, on one machine.
#[derive(Clone, Debug, PartialEq, Eq)]
struct JournaledCheckpoint {
    id: Uuid,
    thread: Uuid,
    guid: String,
    createtxg: u64,
    standing: Standing,
}

/// What one retention pass does: retire in the journal, then release.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct RetentionPlan {
    /// Live checkpoints beyond the newest `keep`, oldest first.
    retire: Vec<Uuid>,
    /// Snapshots for the host to destroy afterwards: checkpoint id and guid.
    release: Vec<(Uuid, String)>,
}

/// Keep the newest `keep` live checkpoints the host still has; retire the
/// older ones; release every retired or discarded one the host still has,
/// and every unpublished one older than [`UNPUBLISHED_GRACE_SECS`] by the
/// host's clock. A snapshot whose guid is not the published one is left
/// alone: it is not the snapshot the journal names.
fn plan_retention(
    keep: usize,
    host: &HostCheckpoints,
    journal: &[JournaledCheckpoint],
) -> RetentionPlan {
    let published = |id: Uuid| journal.iter().find(|entry| entry.id == id);
    let mut live: Vec<&JournaledCheckpoint> = host
        .checkpoints
        .iter()
        .filter_map(|snapshot| {
            let entry = published(snapshot.id()?)?;
            (entry.standing == Standing::Live && entry.guid == snapshot.guid).then_some(entry)
        })
        .collect();
    live.sort_by_key(|entry| std::cmp::Reverse(entry.createtxg));
    let mut retire: Vec<&JournaledCheckpoint> = live.into_iter().skip(keep).collect();
    retire.sort_by_key(|entry| entry.createtxg);
    let retire: Vec<Uuid> = retire.into_iter().map(|entry| entry.id).collect();
    let release = host
        .checkpoints
        .iter()
        .filter_map(|snapshot| {
            let id = snapshot.id()?;
            let gone = match published(id) {
                Some(entry) if entry.guid != snapshot.guid => false,
                Some(entry) => entry.standing != Standing::Live || retire.contains(&id),
                None => {
                    host.now_unix.saturating_sub(snapshot.created_unix) >= UNPUBLISHED_GRACE_SECS
                }
            };
            gone.then(|| (id, snapshot.guid.clone()))
        })
        .collect();
    RetentionPlan { retire, release }
}

/// What a retention pass did on one machine.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize)]
pub struct Pruned {
    /// Checkpoints this pass retired in the journal.
    pub retired: Vec<Uuid>,
    /// Snapshots the host destroyed.
    pub released: Vec<String>,
    /// Snapshots the host did not destroy; the next pass tries again.
    pub failed: Vec<String>,
}

impl ProviderSessions {
    /// Snapshot the session's machine and publish it under a live lease, only
    /// if the journal head did not move while the snapshot was taken. A
    /// snapshot that is not published stays on the host without authority.
    pub async fn publish_checkpoint<R: HostRpc>(
        &self,
        control: &Control<R>,
        lease: &SessionLease,
    ) -> Result<PublishedCheckpoint> {
        self.publish_turn_checkpoint(control, CheckpointTurn::Native(lease))
            .await
    }

    /// The same for either kind of turn: under its provider session or under
    /// this process's run lease.
    pub async fn publish_turn_checkpoint<R: HostRpc>(
        &self,
        control: &Control<R>,
        turn: CheckpointTurn<'_>,
    ) -> Result<PublishedCheckpoint> {
        let thread = turn.thread();
        let id = Uuid::new_v4();
        let (watermark, machine, host, name) = {
            let client = self.pool.get().await?;
            self.authorize(&client, turn).await?;
            let watermark = journal_head(&client, thread).await?;
            let machine = turn_machine(&client, turn).await?;
            let machine = registry::machine_by_id(&client, machine)
                .await?
                .ok_or_else(|| Error::NotFound("the session's machine no longer exists".into()))?;
            let host = registry::host_by_id(&client, machine.host_id)
                .await?
                .ok_or_else(|| {
                    Error::Internal("the session's machine points at a missing host".into())
                })?;
            (watermark, machine.id, host, machine.host_machine_name)
        };
        let reply = control
            .rpc()
            .call(
                &host,
                &json!({"op": "checkpoint", "name": name, "id": id.simple().to_string()}),
            )
            .await?;
        let snapshot: HostCheckpoint = serde_json::from_value(reply)
            .map_err(|_| Error::Host("the host returned an invalid checkpoint".into()))?;
        if snapshot.machine != name
            || !snapshot
                .snapshot
                .ends_with(&format!("@checkpoint-{}", id.simple()))
        {
            return Err(Error::Conflict(
                "the host reported a different checkpoint".into(),
            ));
        }
        let publisher = self.live_publisher()?;
        let mut client = self.pool.get().await?;
        let tx = client.transaction().await?;
        lock(&tx, thread).await?;
        self.authorize(&tx, turn).await?;
        // An event after the watermark may or may not be on the disk.
        if journal_head(&tx, thread).await? != watermark {
            return Err(Error::Conflict(
                "the journal moved while the checkpoint was taken; it was not published".into(),
            ));
        }
        let mut payload = turn.describe(machine);
        payload["checkpoint"] = json!(id);
        payload["journal_seq"] = json!(watermark.0);
        payload["journal_sha256"] = json!(watermark.1);
        payload["snapshot"] = json!(snapshot);
        let event = insert_event(
            &tx,
            thread,
            &Principal::System,
            "provider.checkpoint.published",
            payload,
        )
        .await?;
        tx.commit().await?;
        let event_seq = event.seq;
        if let Some(publisher) = publisher {
            publisher.publish(thread, Live::Event(event));
        }
        Ok(PublishedCheckpoint {
            id,
            machine,
            journal_seq: watermark.0,
            journal_sha256: watermark.1,
            snapshot,
            event_seq,
        })
    }

    /// Journal that a turn goes on without a checkpoint. Written only while
    /// the turn's authority is live.
    pub(in crate::threads) async fn record_checkpoint_failure(
        &self,
        turn: CheckpointTurn<'_>,
        reason: CheckpointFailure,
    ) -> Result<()> {
        let thread = turn.thread();
        let publisher = self.live_publisher()?;
        let mut client = self.pool.get().await?;
        let tx = client.transaction().await?;
        lock(&tx, thread).await?;
        self.authorize(&tx, turn).await?;
        let machine = turn_machine(&tx, turn).await?;
        let mut payload = turn.describe(machine);
        payload["reason"] = json!(reason);
        let event = insert_event(
            &tx,
            thread,
            &Principal::System,
            "provider.checkpoint.failed",
            payload,
        )
        .await?;
        tx.commit().await?;
        if let Some(publisher) = publisher {
            publisher.publish(thread, Live::Event(event));
        }
        Ok(())
    }

    /// One retention pass over `machine`'s checkpoints ([`plan_retention`]).
    /// Retiring is committed before any snapshot is destroyed, so restore
    /// never names a snapshot retention is destroying. A snapshot the host
    /// fails to destroy is reported and released by a later pass.
    pub async fn prune_checkpoints<R: HostRpc>(
        &self,
        control: &Control<R>,
        machine: Uuid,
        keep: usize,
    ) -> Result<Pruned> {
        let (host, name, journal) = {
            let client = self.pool.get().await?;
            let found = registry::machine_by_id(&client, machine)
                .await?
                .ok_or_else(|| Error::NotFound("the machine no longer exists".into()))?;
            let host = registry::host_by_id(&client, found.host_id)
                .await?
                .ok_or_else(|| Error::Internal("the machine points at a missing host".into()))?;
            (
                host,
                found.host_machine_name,
                journaled(&client, machine).await?,
            )
        };
        let reply = control
            .rpc()
            .call(&host, &json!({"op": "checkpoints", "name": name}))
            .await?;
        let listed: HostCheckpoints = serde_json::from_value(reply)
            .map_err(|_| Error::Host("the host returned an invalid checkpoint list".into()))?;
        if listed.checkpoints.iter().any(|c| c.machine != name) {
            return Err(Error::Conflict(
                "the host listed another machine's checkpoints".into(),
            ));
        }
        let mut plan = plan_retention(keep, &listed, &journal);
        let mut pruned = Pruned::default();
        if !plan.retire.is_empty() {
            let publisher = self.live_publisher()?;
            let mut client = self.pool.get().await?;
            let tx = client.transaction().await?;
            // Every thread holding a live checkpoint, so the plan is made
            // again from what the journal says under the locks: a restore
            // or another pass may have committed since it was read.
            let mut threads: Vec<Uuid> = journal
                .iter()
                .filter(|entry| entry.standing == Standing::Live)
                .map(|entry| entry.thread)
                .collect();
            threads.sort();
            threads.dedup();
            lock_ancestries(&tx, &threads).await?;
            let current = journaled(&tx, machine).await?;
            plan = plan_retention(keep, &listed, &current);
            let mut events = Vec::new();
            for id in &plan.retire {
                let Some(entry) = current
                    .iter()
                    .find(|entry| entry.id == *id && threads.contains(&entry.thread))
                else {
                    continue;
                };
                let event = insert_event(
                    &tx,
                    entry.thread,
                    &Principal::System,
                    "provider.checkpoint.retired",
                    json!({
                        "checkpoint": id, "machine": machine,
                        "reason": "retention", "keep": keep,
                    }),
                )
                .await?;
                events.push((entry.thread, event));
                pruned.retired.push(*id);
            }
            // Only what is retired in the journal, or was never published,
            // is released.
            plan.release.retain(|(id, _)| {
                pruned.retired.contains(id)
                    || current
                        .iter()
                        .find(|entry| entry.id == *id)
                        .is_none_or(|entry| entry.standing != Standing::Live)
            });
            tx.commit().await?;
            if let Some(publisher) = publisher {
                for (thread, event) in events {
                    publisher.publish(thread, Live::Event(event));
                }
            }
        }
        for (id, guid) in &plan.release {
            let snapshot = format!("{name}@checkpoint-{}", id.simple());
            let released = control
                .rpc()
                .call(
                    &host,
                    &json!({
                        "op": "release_checkpoint", "name": name,
                        "id": id.simple().to_string(), "guid": guid,
                    }),
                )
                .await
                .and_then(|reply| {
                    serde_json::from_value::<HostReleased>(reply)
                        .map_err(|_| Error::Host("the host returned an invalid release".into()))
                });
            match released {
                Ok(report) if report.released => pruned.released.push(report.snapshot),
                Ok(_) => {}
                Err(error) => {
                    eprintln!("hearth-control: machine {machine}: release {snapshot}: {error}");
                    pruned.failed.push(snapshot);
                }
            }
        }
        Ok(pruned)
    }

    /// Whether the turn's authority is still live.
    async fn authorize(&self, client: &impl GenericClient, turn: CheckpointTurn<'_>) -> Result<()> {
        match turn {
            CheckpointTurn::Native(lease) => self.recheck(client, lease).await,
            CheckpointTurn::Builtin { thread, .. } => {
                telemetry::require_lease(client, thread, &self.owner).await
            }
        }
    }
}

/// The machine whose disk the turn's checkpoint is of.
async fn turn_machine(client: &impl GenericClient, turn: CheckpointTurn<'_>) -> Result<Uuid> {
    match turn {
        CheckpointTurn::Native(lease) => Ok(lease.scope.machine),
        CheckpointTurn::Builtin { thread, .. } => Ok(client
            .query_one("SELECT machine_id FROM threads WHERE id=$1", &[&thread])
            .await?
            .get(0)),
    }
}

async fn journal_head(client: &impl GenericClient, thread: Uuid) -> Result<(i64, String)> {
    let row = client
        .query_one(
            "SELECT seq, encode(hash, 'hex') FROM thread_events
              WHERE thread_id = $1 ORDER BY seq DESC LIMIT 1",
            &[&thread],
        )
        .await?;
    Ok((row.get(0), row.get(1)))
}

/// Every checkpoint published on `machine`, and where it stands.
async fn journaled(client: &impl GenericClient, machine: Uuid) -> Result<Vec<JournaledCheckpoint>> {
    let rows = client
        .query(
            "WITH c AS (SELECT thread_id, kind, payload FROM thread_events
                         WHERE machine_id=$1 AND kind IN ('provider.checkpoint.published',
                               'provider.checkpoint.retired','provider.checkpoint.restored'))
             SELECT (p.payload->>'checkpoint')::uuid, p.thread_id, p.payload->'snapshot'->>'guid',
                    (p.payload->'snapshot'->>'createtxg')::bigint,
                    EXISTS (SELECT 1 FROM c r WHERE r.kind='provider.checkpoint.retired'
                              AND r.payload->>'checkpoint'=p.payload->>'checkpoint'),
                    EXISTS (SELECT 1 FROM c r WHERE r.kind='provider.checkpoint.restored'
                              AND r.payload->'discarded_checkpoints' @> jsonb_build_array(p.payload->>'checkpoint'))
               FROM c p
              WHERE p.kind='provider.checkpoint.published' AND p.payload->>'machine'=$2",
            &[&machine, &machine.to_string()],
        )
        .await?;
    Ok(rows
        .iter()
        .map(|row| JournaledCheckpoint {
            id: row.get(0),
            thread: row.get(1),
            guid: row.get(2),
            createtxg: row.get::<_, i64>(3) as u64,
            standing: if row.get::<_, bool>(4) {
                Standing::Retired
            } else if row.get::<_, bool>(5) {
                Standing::Discarded
            } else {
                Standing::Live
            },
        })
        .collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn snapshot(id: Uuid, guid: &str, createtxg: u64, created_unix: u64) -> HostCheckpoint {
        HostCheckpoint {
            machine: "m".into(),
            snapshot: format!("tank/machines/m@checkpoint-{}", id.simple()),
            guid: guid.into(),
            createtxg,
            created_unix,
            consistency: CheckpointConsistency::Crash,
        }
    }

    fn entry(id: Uuid, guid: &str, createtxg: u64, standing: Standing) -> JournaledCheckpoint {
        JournaledCheckpoint {
            id,
            thread: Uuid::nil(),
            guid: guid.into(),
            createtxg,
            standing,
        }
    }

    const NOW: u64 = 1_800_000_000;

    #[test]
    fn retention_keeps_the_newest_live_checkpoints_and_retires_the_rest_oldest_first() {
        let ids: Vec<Uuid> = (0..5).map(|_| Uuid::new_v4()).collect();
        let host = HostCheckpoints {
            now_unix: NOW,
            checkpoints: ids
                .iter()
                .enumerate()
                .map(|(i, id)| snapshot(*id, &format!("g{i}"), 10 + i as u64, NOW - 60))
                .collect(),
        };
        // Published out of createtxg order: the planner orders by createtxg.
        let journal: Vec<_> = [3, 0, 4, 1, 2]
            .into_iter()
            .map(|i| entry(ids[i], &format!("g{i}"), 10 + i as u64, Standing::Live))
            .collect();
        let plan = plan_retention(2, &host, &journal);
        assert_eq!(
            plan.retire,
            [ids[0], ids[1], ids[2]],
            "the live checkpoints beyond keep are retired, oldest first"
        );
        assert_eq!(
            plan.release,
            [
                (ids[0], "g0".to_string()),
                (ids[1], "g1".to_string()),
                (ids[2], "g2".to_string())
            ]
        );
        assert_eq!(plan_retention(5, &host, &journal), RetentionPlan::default());
    }

    #[test]
    fn retention_releases_spent_checkpoints_and_old_orphans_but_spares_young_ones() {
        let [retired, discarded, young, old, other_guid, live] =
            std::array::from_fn(|_| Uuid::new_v4());
        let host = HostCheckpoints {
            now_unix: NOW,
            checkpoints: vec![
                snapshot(retired, "r", 1, NOW - 10),
                snapshot(discarded, "d", 2, NOW - 10),
                snapshot(old, "o", 3, NOW - UNPUBLISHED_GRACE_SECS),
                snapshot(other_guid, "not-the-published-one", 4, NOW - 10),
                snapshot(young, "y", 5, NOW - UNPUBLISHED_GRACE_SECS + 1),
                snapshot(live, "l", 6, NOW - 10),
            ],
        };
        let journal = vec![
            entry(retired, "r", 1, Standing::Retired),
            entry(discarded, "d", 2, Standing::Discarded),
            entry(other_guid, "g", 4, Standing::Retired),
            entry(live, "l", 6, Standing::Live),
        ];
        let plan = plan_retention(1, &host, &journal);
        assert!(plan.retire.is_empty(), "{plan:?}");
        assert_eq!(
            plan.release,
            [
                (retired, "r".to_string()),
                (discarded, "d".to_string()),
                (old, "o".to_string())
            ],
            "an unpublished snapshot younger than the grace may still be published"
        );
    }

    #[test]
    fn a_live_checkpoint_the_host_no_longer_has_takes_no_place() {
        let [gone, kept, older] = std::array::from_fn(|_| Uuid::new_v4());
        let host = HostCheckpoints {
            now_unix: NOW,
            checkpoints: vec![snapshot(older, "a", 1, NOW), snapshot(kept, "b", 2, NOW)],
        };
        let journal = vec![
            entry(older, "a", 1, Standing::Live),
            entry(kept, "b", 2, Standing::Live),
            entry(gone, "c", 3, Standing::Live),
        ];
        let plan = plan_retention(2, &host, &journal);
        assert_eq!(plan, RetentionPlan::default());
    }
}
