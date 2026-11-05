//! Durable publication of a script child call under a leased parent.
use super::*;
use hearth_script_experiment::{Call, Machine, protocol::hex};

/// Inputs to the child publication transaction. Tool authorization is separate.
pub struct ScriptChild<'a> {
    pub parent: &'a str,
    pub run_seq: i64,
    /// Optional external-driver cursor; built-in calls may omit it.
    pub step_index: Option<u64>,
    pub call: &'a Call,
    pub snapshot: &'a [u8],
}

pub(super) struct SnapshotReservation {
    pub id: Uuid,
    pub host: Uuid,
}

pub(super) enum PublicationOrigin<'a> {
    Parent(&'a str),
    #[cfg(feature = "synthetic-provider")]
    Synthetic(&'a str),
}

/// Stable identity of an individual invocation within an exec parent.
pub fn child_id(parent: &str, invocation: u64) -> String {
    format!(
        "script-{}-{invocation}",
        hex(&Sha256::digest(parent.as_bytes()))
    )
}

/// Bind a script cell to its thread and parent without exceeding the wire limit.
pub fn cell_id(thread: Uuid, parent: &str) -> u64 {
    let mut digest = Sha256::new();
    digest.update(thread.as_bytes());
    digest.update(parent.as_bytes());
    let bytes = digest.finalize();
    let mut prefix = [0u8; 8];
    prefix.copy_from_slice(&bytes[..8]);
    (u64::from_be_bytes(prefix) & ((1_u64 << 53) - 1)).max(1)
}

/// Validate a snapshot's cell and pending call before it can be published.
pub fn validate_child_snapshot(snapshot: &[u8], call: &Call, cell: u64) -> Result<[u8; 32]> {
    validate_child_snapshot_versioned(snapshot, call, cell).map(|(digest, _)| digest)
}

fn validate_child_snapshot_versioned(
    snapshot: &[u8],
    call: &Call,
    cell: u64,
) -> Result<([u8; 32], u32)> {
    if snapshot.is_empty() || snapshot.len() > 8 * 1024 * 1024 {
        return Err(Error::Invalid("invalid script snapshot size".into()));
    }
    let digest: [u8; 32] = Sha256::digest(snapshot).into();
    let (machine, version) = Machine::restore_versioned(snapshot, &digest)
        .map_err(|error| Error::Invalid(error.into()))?;
    machine
        .require_cell(cell)
        .map_err(|error| Error::Invalid(error.into()))?;
    if machine.pending_call() != Some(call) {
        return Err(Error::Invalid(
            "snapshot does not contain the proposed child".into(),
        ));
    }
    Ok((digest, version))
}

/// Restore the pending call only if the snapshot matches its journaled version and cell.
pub fn restore_journaled_child(
    snapshot: &[u8],
    digest: &[u8; 32],
    version: u32,
    cell: u64,
) -> Result<Call> {
    let (machine, actual_version) = Machine::restore_versioned(snapshot, digest)
        .map_err(|error| Error::Invalid(error.into()))?;
    if actual_version != version {
        return Err(Error::Conflict(
            "script snapshot version does not match its journal".into(),
        ));
    }
    machine
        .require_cell(cell)
        .map_err(|error| Error::Invalid(error.into()))?;
    machine
        .pending_call()
        .cloned()
        .ok_or_else(|| Error::Conflict("script snapshot has no pending child".into()))
}

/// Recover the exact value committed for a child without guessing its type.
pub(super) fn result_from_journal(payload: &Value) -> Result<Value> {
    let output = payload["output"]
        .as_str()
        .ok_or_else(|| Error::Conflict("script child result has no output".into()))?;
    match payload.get("script_output_format") {
        Some(Value::String(format)) if format == "text" => Ok(Value::String(output.to_owned())),
        Some(Value::String(format)) if format == "json" => serde_json::from_str(output)
            .map_err(|_| Error::Conflict("script child structured output is invalid".into())),
        None => {
            // Older journal entries carry only a string. JSON-looking text and
            // serialized JSON have identical bytes and cannot be distinguished.
            if serde_json::from_str::<Value>(output).is_ok() {
                return Err(Error::Conflict(
                    "legacy script output has ambiguous type; manual reconciliation required"
                        .into(),
                ));
            }
            Ok(Value::String(output.to_owned()))
        }
        _ => Err(Error::Conflict(
            "script child output format is invalid".into(),
        )),
    }
}

impl Threads {
    pub(super) async fn reserve_script_publication(
        &self,
        thread: &Thread,
        origin: PublicationOrigin<'_>,
        run_seq: i64,
        invocation: u64,
        hash: &str,
    ) -> Result<SnapshotReservation> {
        let (owner_thread, owner) = RUN_OWNER
            .try_with(Clone::clone)
            .map_err(|_| Error::Denied("script publication requires a run lease".into()))?;
        if owner_thread != thread.id {
            return Err(Error::Denied(
                "script publication belongs to another run".into(),
            ));
        }
        let reservation = Uuid::new_v4();
        let mut client = self.inner.pool.get().await?;
        let tx = client.transaction().await?;
        tx.execute(
            "SELECT pg_advisory_xact_lock_shared(hashtextextended('hearth-script-snapshot-gc', 0))",
            &[],
        )
        .await?;
        lock(&tx, thread.id).await?;
        let parent = match origin {
            PublicationOrigin::Parent(parent) => {
                let exists: bool = tx.query_one("SELECT EXISTS (SELECT 1 FROM thread_tool_calls WHERE thread_id=$1 AND call_id=$2 AND run_seq=$3 AND tool='exec' AND state='running')", &[&thread.id, &parent, &run_seq]).await?.get(0);
                if !exists {
                    return Err(Error::Conflict("script parent is not running".into()));
                }
                parent
            }
            #[cfg(feature = "synthetic-provider")]
            PublicationOrigin::Synthetic(label) => label,
        };
        let host: Uuid = tx.query_opt("SELECT m.host_id FROM threads t JOIN machines m ON m.id=t.machine_id WHERE t.id=$1 AND t.state='running'", &[&thread.id]).await?
            .ok_or_else(|| Error::Conflict("script thread is not running on an available machine".into()))?.get(0);
        let invocation =
            i64::try_from(invocation).map_err(|_| Error::Invalid("invalid invocation".into()))?;
        tx.execute("INSERT INTO script_snapshot_publications (id,thread_id,parent_call_id,run_seq,invocation,lease_owner,host_id,sha256) VALUES ($1,$2,$3,$4,$5,$6,$7,$8)", &[&reservation, &thread.id, &parent, &run_seq, &invocation, &owner, &host, &hash]).await?;
        tx.commit().await?;
        Ok(SnapshotReservation {
            id: reservation,
            host,
        })
    }

    pub(super) async fn discard_script_publication(&self, id: Uuid) {
        if let Ok(client) = self.inner.pool.get().await {
            let _ = client
                .execute(
                    "DELETE FROM script_snapshot_publications WHERE id=$1",
                    &[&id],
                )
                .await;
        }
    }

    /// Publish the bytes on the machine host, then atomically journal a child.
    /// This requires the caller's current thread run lease. The returned call
    /// is only a proposal: the ordinary resolver must still admit it.
    pub async fn journal_script_child(
        &self,
        thread: &Thread,
        child: ScriptChild<'_>,
    ) -> Result<String> {
        let (owner_thread, _) = RUN_OWNER
            .try_with(Clone::clone)
            .map_err(|_| Error::Denied("script publication requires a run lease".into()))?;
        if owner_thread != thread.id {
            return Err(Error::Denied(
                "script publication belongs to another run".into(),
            ));
        }
        let [arguments] = child.call.arguments.as_slice() else {
            return Err(Error::Invalid(
                "script tool calls require one object argument".into(),
            ));
        };
        if !arguments.is_object()
            || child.call.name == "exec"
            || child.call.id == 0
            || child.call.id > (1_u64 << 53) - 1
            || child.snapshot.is_empty()
            || child.snapshot.len() > 8 * 1024 * 1024
        {
            return Err(Error::Invalid("invalid script child proposal".into()));
        }
        let spec = self
            .specs_for(thread)
            .into_iter()
            .find(|spec| spec.name == child.call.name)
            .ok_or_else(|| {
                Error::Invalid("script requested a tool outside its admitted catalog".into())
            })?;
        if let Some(gateway) = self.gateway_for(thread, &child.call.name)
            && !gateway.validate(
                super::script_gateway::GatewayScope::thread(thread),
                &child.call.name,
                arguments,
            )
        {
            return Err(Error::Invalid(
                "script gateway arguments are invalid".into(),
            ));
        }
        let bytes = child.snapshot.to_vec();
        let proposed = child.call.clone();
        let cell = cell_id(thread.id, child.parent);
        let (digest, snapshot_version) = tokio::task::spawn_blocking(move || {
            validate_child_snapshot_versioned(&bytes, &proposed, cell)
        })
        .await
        .map_err(|error| Error::Internal(format!("snapshot validator failed: {error}")))??;
        let hash = hex(&digest);
        let access = self
            .inner
            .access
            .get()
            .and_then(Weak::upgrade)
            .ok_or_else(|| Error::Internal("the thread service has no machine access".into()))?;
        let (team, machine) = self.names(thread).await?;
        let id = child_id(child.parent, child.call.id);
        let reservation = self
            .reserve_script_publication(
                thread,
                PublicationOrigin::Parent(child.parent),
                child.run_seq,
                child.call.id,
                &hash,
            )
            .await?;
        let result: Result<(StoredEvent, StoredEvent)> = async {
            let reference = access
                .publish_script_snapshot(&thread.starter(), &team, &machine, child.snapshot)
                .await?;
            if reference.sha256 != hash || reference.bytes != child.snapshot.len() as u64 {
                return Err(Error::Internal(
                    "script snapshot publication differs from its bytes".into(),
                ));
            }
            if reference.host != reservation.host {
                return Err(Error::Conflict("script snapshot host changed during publication".into()));
            }
            let mut client = self.inner.pool.get().await?;
            let tx = client.transaction().await?;
            lock(&tx, thread.id).await?;
            let parent = tx
                .query_opt(
                    "SELECT 1 FROM thread_tool_calls c JOIN threads t ON t.id=c.thread_id
                WHERE c.thread_id=$1 AND c.call_id=$2 AND c.run_seq=$3 AND c.tool='exec'
                  AND c.state='running' AND t.state='running'",
                    &[&thread.id, &child.parent, &child.run_seq],
                )
                .await?;
            if parent.is_none() {
                return Err(Error::Conflict("script parent is not running".into()));
            }
            let snapshot = insert_event(&tx, thread.id, &Principal::System, "script.snapshot.published", json!({
                "run_seq":child.run_seq, "index":child.step_index, "parent_call_id":child.parent, "call_id":id,
                "invocation":child.call.id, "machine_id":thread.machine_id, "snapshot_version":snapshot_version,
                "host":reference.host, "sha256":hash, "store_key":hash, "bytes":reference.bytes,
            })).await?;
            let proposal = insert_event(
                &tx,
                thread.id,
                &Principal::System,
                "script.child.proposed",
                json!({
                    "parent_call_id":child.parent, "call_id":id, "invocation":child.call.id,
                    "tool":child.call.name, "arguments":arguments,
                }),
            )
            .await?;
            tx.execute("INSERT INTO thread_tool_calls (thread_id, call_id, run_seq, reply_seq, position, tool, arguments, class)
                VALUES ($1,$2,$3,$4,0,$5,$6,$7)",
                &[&thread.id, &id, &child.run_seq, &proposal.seq, &child.call.name, &arguments, &spec.class.as_str()]).await?;
            let removed = tx.execute("DELETE FROM script_snapshot_publications WHERE id=$1", &[&reservation.id]).await?;
            if removed != 1 {
                return Err(Error::Conflict("script snapshot publication reservation is missing".into()));
            }
            tx.commit().await?;
            Ok((snapshot, proposal))
        }.await;
        let (snapshot, proposal) = match result {
            Ok(events) => events,
            Err(error) => {
                // If cleanup cannot reach Postgres, retain the reservation for
                // future reconciliation rather than risk deleting a live blob.
                self.discard_script_publication(reservation.id).await;
                return Err(error);
            }
        };
        self.publish(thread.id, Live::Event(snapshot));
        self.publish(thread.id, Live::Event(proposal));
        Ok(id)
    }
}

/// Durable status of a child at the point it was recovered.
#[derive(Debug, PartialEq)]
pub enum ScriptChildState {
    Proposed,
    PendingApproval,
    Approved,
    Running,
    Done(Value),
    Denied,
    Failed,
    Uncertain,
    Cancelled,
}

/// The latest journaled child and the exact snapshot that produced it.
#[derive(Debug, PartialEq)]
pub struct RecoveredScriptChild {
    pub call_id: String,
    pub call: Call,
    pub snapshot: Vec<u8>,
    pub sha256: [u8; 32],
    pub state: ScriptChildState,
}

impl Threads {
    /// Recover the newest child under a live parent and current run lease.
    /// `None` means no child has ever been committed for this parent.
    pub async fn recover_script_child(
        &self,
        thread: &Thread,
        parent: &str,
        run_seq: i64,
    ) -> Result<Option<RecoveredScriptChild>> {
        let (owner_thread, _) = RUN_OWNER
            .try_with(Clone::clone)
            .map_err(|_| Error::Denied("script recovery requires a run lease".into()))?;
        if owner_thread != thread.id {
            return Err(Error::Denied(
                "script recovery belongs to another run".into(),
            ));
        }
        let prefix = format!("script-{}-", hex(&Sha256::digest(parent.as_bytes())));
        let mut client = self.inner.pool.get().await?;
        let tx = client.transaction().await?;
        lock(&tx, thread.id).await?;
        let running = tx
            .query_opt(
                "SELECT 1 FROM thread_tool_calls c JOIN threads t ON t.id=c.thread_id
            WHERE c.thread_id=$1 AND c.call_id=$2 AND c.run_seq=$3 AND c.tool='exec'
              AND c.state='running' AND t.state='running'",
                &[&thread.id, &parent, &run_seq],
            )
            .await?;
        if running.is_none() {
            return Err(Error::Conflict("script parent is not running".into()));
        }
        let child = tx.query_opt("SELECT c.call_id, c.tool, c.arguments, c.state, c.reply_seq,
                    e.kind, e.actor_kind, e.payload
               FROM thread_tool_calls c LEFT JOIN thread_events e ON e.thread_id=c.thread_id AND e.seq=c.reply_seq
              WHERE c.thread_id=$1 AND c.run_seq=$2 AND left(c.call_id, length($3))=$3
              ORDER BY c.reply_seq DESC LIMIT 1", &[&thread.id, &run_seq, &prefix]).await?;
        let Some(child) = child else {
            let orphan: bool = tx.query_one("SELECT EXISTS (SELECT 1 FROM thread_events WHERE thread_id=$1
                AND kind='script.snapshot.published' AND payload->>'parent_call_id'=$2 AND payload->>'run_seq'=$3)",
                &[&thread.id, &parent, &run_seq.to_string()]).await?.get(0);
            if orphan {
                return Err(Error::Conflict(
                    "script snapshot has no journaled child".into(),
                ));
            }
            tx.commit().await?;
            return Ok(None);
        };
        let id: String = child.get(0);
        let tool: String = child.get(1);
        let arguments: Value = child.get(2);
        let state: String = child.get(3);
        let proposal_seq: i64 = child.get(4);
        let proposal_kind: Option<String> = child.get(5);
        let actor: Option<String> = child.get(6);
        let proposal: Option<Value> = child.get(7);
        let proposal =
            proposal.ok_or_else(|| Error::Conflict("script child proposal is missing".into()))?;
        let invocation = proposal["invocation"]
            .as_u64()
            .filter(|id| *id > 0 && *id < (1_u64 << 53))
            .ok_or_else(|| Error::Conflict("script child invocation is invalid".into()))?;
        if proposal_kind.as_deref() != Some("script.child.proposed")
            || actor.as_deref() != Some("system")
            || proposal["parent_call_id"].as_str() != Some(parent)
            || proposal["call_id"].as_str() != Some(id.as_str())
            || proposal["tool"].as_str() != Some(tool.as_str())
            || proposal["arguments"] != arguments
            || !arguments.is_object()
            || id != child_id(parent, invocation)
        {
            return Err(Error::Conflict(
                "script child proposal does not match its journal".into(),
            ));
        }
        let snapshot_row = tx.query_opt("SELECT seq, actor_kind, payload FROM thread_events WHERE thread_id=$1 AND kind='script.snapshot.published'
              AND payload->>'call_id'=$2 ORDER BY seq DESC LIMIT 1", &[&thread.id, &id]).await?
            .ok_or_else(|| Error::Conflict("script child has no journaled snapshot".into()))?;
        let snapshot_seq: i64 = snapshot_row.get(0);
        let snapshot_actor: String = snapshot_row.get(1);
        let snapshot: Value = snapshot_row.get(2);
        let hash = snapshot["sha256"]
            .as_str()
            .ok_or_else(|| Error::Conflict("script snapshot digest is missing".into()))?;
        let digest =
            hearth_script_experiment::protocol::decode_digest(hash).map_err(Error::Invalid)?;
        let host = snapshot["host"]
            .as_str()
            .and_then(|value| Uuid::parse_str(value).ok())
            .ok_or_else(|| Error::Conflict("script snapshot host is invalid".into()))?;
        let size = snapshot["bytes"]
            .as_u64()
            .filter(|size| *size > 0 && *size <= 8 * 1024 * 1024)
            .ok_or_else(|| Error::Conflict("script snapshot size is invalid".into()))?;
        let snapshot_version = snapshot["snapshot_version"]
            .as_u64()
            .and_then(|version| u32::try_from(version).ok())
            .ok_or_else(|| Error::Conflict("script snapshot version is invalid".into()))?;
        if snapshot_actor != "system"
            || snapshot_seq >= proposal_seq
            || snapshot["parent_call_id"].as_str() != Some(parent)
            || snapshot["call_id"].as_str() != Some(id.as_str())
            || snapshot["run_seq"].as_i64() != Some(run_seq)
            || snapshot["machine_id"].as_str() != Some(thread.machine_id.to_string().as_str())
            || snapshot["invocation"].as_u64() != Some(invocation)
            || snapshot["store_key"].as_str() != Some(hash)
        {
            return Err(Error::Conflict(
                "script snapshot binding does not match its child".into(),
            ));
        }
        let result = if state == "done" {
            let row = tx
                .query_opt(
                    "SELECT actor_kind, payload FROM thread_events WHERE thread_id=$1 AND seq>$3
                AND kind='tool.result' AND payload->>'call_id'=$2 ORDER BY seq DESC LIMIT 1",
                    &[&thread.id, &id, &proposal_seq],
                )
                .await?
                .ok_or_else(|| Error::Conflict("script child result is missing".into()))?;
            let actor: String = row.get(0);
            let payload: Value = row.get(1);
            if actor != "system"
                || payload["state"] != "done"
                || payload["is_error"] != false
                || payload["reconciliation_required"] != false
                || payload["tool"].as_str() != Some(tool.as_str())
            {
                return Err(Error::Conflict(
                    "script child result does not match its committed call".into(),
                ));
            }
            Some(result_from_journal(&payload)?)
        } else {
            None
        };
        tx.commit().await?;
        drop(client);
        let reference = crate::hostrpc::script_snapshot::SnapshotReference {
            host,
            sha256: hash.to_owned(),
            bytes: size,
        };
        let access = self
            .inner
            .access
            .get()
            .and_then(Weak::upgrade)
            .ok_or_else(|| Error::Internal("the thread service has no machine access".into()))?;
        let (team, machine) = self.names(thread).await?;
        let bytes = access
            .load_script_snapshot(&thread.starter(), &team, &machine, &reference)
            .await?;
        let checked = bytes.clone();
        let cell = cell_id(thread.id, parent);
        let call = tokio::task::spawn_blocking(move || {
            restore_journaled_child(&checked, &digest, snapshot_version, cell)
        })
        .await
        .map_err(|error| Error::Internal(format!("snapshot validator failed: {error}")))??;
        if call.id != invocation || call.name != tool || call.arguments.as_slice() != [arguments] {
            return Err(Error::Conflict(
                "script snapshot does not match its journaled call".into(),
            ));
        }
        let mut client = self.inner.pool.get().await?;
        let tx = client.transaction().await?;
        lock(&tx, thread.id).await?;
        let still_current = tx.query_opt("SELECT 1 FROM thread_tool_calls c JOIN thread_tool_calls p ON p.thread_id=c.thread_id
              JOIN threads t ON t.id=c.thread_id WHERE c.thread_id=$1 AND c.call_id=$2 AND c.run_seq=$3 AND c.state=$4
              AND p.call_id=$5 AND p.run_seq=$3 AND p.tool='exec' AND p.state='running' AND t.state='running'",
              &[&thread.id, &id, &run_seq, &state, &parent]).await?.is_some();
        if !still_current {
            return Err(Error::Conflict(
                "script state changed while loading snapshot".into(),
            ));
        }
        tx.commit().await?;
        let state = match state.as_str() {
            "proposed" => ScriptChildState::Proposed,
            "pending_approval" => ScriptChildState::PendingApproval,
            "approved" => ScriptChildState::Approved,
            "running" => ScriptChildState::Running,
            "done" => ScriptChildState::Done(
                result.ok_or_else(|| Error::Conflict("script child result is missing".into()))?,
            ),
            "denied" => ScriptChildState::Denied,
            "failed" => ScriptChildState::Failed,
            "uncertain" => ScriptChildState::Uncertain,
            "cancelled" => ScriptChildState::Cancelled,
            _ => return Err(Error::Conflict("unknown script child state".into())),
        };
        Ok(Some(RecoveredScriptChild {
            call_id: id,
            call,
            snapshot: bytes,
            sha256: digest,
            state,
        }))
    }
}

#[cfg(test)]
mod result_tests {
    use super::result_from_journal;
    use serde_json::json;

    #[test]
    fn committed_output_format_preserves_scalar_types() {
        assert_eq!(
            result_from_journal(&json!({"output":"123", "script_output_format":"text"})).unwrap(),
            json!("123")
        );
        assert_eq!(
            result_from_journal(&json!({"output":"123", "script_output_format":"json"})).unwrap(),
            json!(123)
        );
    }

    #[test]
    fn legacy_ambiguous_output_requires_reconciliation() {
        assert!(result_from_journal(&json!({"output":"123"})).is_err());
        assert_eq!(
            result_from_journal(&json!({"output":"deployed"})).unwrap(),
            json!("deployed")
        );
    }
}
