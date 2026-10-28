//! A checkpoint's bytes are a ZFS snapshot of the session machine's disk; the
//! journal records its identity and the journal head it was taken under.
//! Publishing grants no restore or resume authority: restore must fence the
//! old epoch and treat interrupted work as uncertain.
use super::*;
use crate::hostrpc::HostRpc;
use crate::registry;
use crate::service::Control;
use serde::{Deserialize, Serialize};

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

/// The host's report of a restore (op `restore`): the checkpoint the disk is
/// back at, and every newer snapshot and bookmark the rollback destroyed.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub(in crate::threads) struct HostRestored {
    pub checkpoint: HostCheckpoint,
    pub discarded: Vec<String>,
}

/// A host snapshot the journal names, taken while the thread's journal head
/// was `journal_seq` (hash `journal_sha256`). Disk writes the journal does
/// not record may follow the head unless the snapshot is `stopped`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct PublishedCheckpoint {
    pub id: Uuid,
    pub journal_seq: i64,
    pub journal_sha256: String,
    pub snapshot: HostCheckpoint,
    /// The `provider.checkpoint.published` event.
    pub event_seq: i64,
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
        let scope = &lease.scope;
        let id = Uuid::new_v4();
        let (watermark, host, name) = {
            let client = self.pool.get().await?;
            self.recheck(&client, lease).await?;
            let watermark = journal_head(&client, scope.thread).await?;
            let machine = registry::machine_by_id(&client, scope.machine)
                .await?
                .ok_or_else(|| Error::NotFound("the session's machine no longer exists".into()))?;
            let host = registry::host_by_id(&client, machine.host_id)
                .await?
                .ok_or_else(|| {
                    Error::Internal("the session's machine points at a missing host".into())
                })?;
            (watermark, host, machine.host_machine_name)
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
        lock(&tx, scope.thread).await?;
        self.recheck(&tx, lease).await?;
        // An event after the watermark may or may not be on the disk.
        if journal_head(&tx, scope.thread).await? != watermark {
            return Err(Error::Conflict(
                "the journal moved while the checkpoint was taken; it was not published".into(),
            ));
        }
        let event = insert_event(
            &tx,
            scope.thread,
            &Principal::System,
            "provider.checkpoint.published",
            json!({
                "checkpoint": id, "session": scope.session, "run": scope.run,
                "epoch": scope.epoch, "machine": scope.machine,
                "journal_seq": watermark.0, "journal_sha256": watermark.1,
                "snapshot": snapshot,
            }),
        )
        .await?;
        tx.commit().await?;
        let event_seq = event.seq;
        if let Some(publisher) = publisher {
            publisher.publish(scope.thread, Live::Event(event));
        }
        Ok(PublishedCheckpoint {
            id,
            journal_seq: watermark.0,
            journal_sha256: watermark.1,
            snapshot,
            event_seq,
        })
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
