//! `hearth-host rpc`: the control plane's interface to a host.
//!
//! The control plane connects over SSH with a key that may only run
//! `hearth-host rpc` (a forced command), writes one JSON request to stdin and
//! reads one JSON response from stdout:
//!
//! ```text
//! {"op":"start","name":"m-0123456789ab"}
//! {"ok":true,"result":{ ...machine... }}
//! {"op":"start","name":"m-0123456789ab","accounts":[{"name":"alice","uid":2000}]}
//! {"ok":true,"result":{ ...machine..., "accounts":{"policy":"unprivileged-v1","active":["alice"],"locked":[],"homes_created":["alice"]}}}
//! {"ok":false,"error":"machine m-0123456789ab is already running"}
//! ```
//!
//! Unknown operations and unknown fields are refused, so a caller can never
//! believe an option took effect when it was ignored.

use serde::Deserialize;
use serde_json::{Value, json};

use crate::cert::CertAccess;
use crate::host::accounts::Account;
use crate::host::{CreateRequest, Host, Resize, StopOutcome};
use crate::sys::Sys;
use crate::{Error, Result};

/// Requests larger than this are refused before parsing.
pub const MAX_REQUEST_BYTES: usize = 64 * 1024;

#[derive(Debug, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case", deny_unknown_fields)]
pub enum Request {
    Create {
        name: String,
        image: String,
        vcpus: u8,
        mem_mib: u32,
        #[serde(default)]
        disk_gib: Option<u32>,
        #[serde(default)]
        cert_access: Option<CertAccess>,
        /// For a private image: the artifact it was materialized from.
        #[serde(default)]
        artifact: Option<String>,
    },
    Start {
        name: String,
        /// The people who may reach the machine now. Given, they are written
        /// into the disk before it boots; absent, accounts are left as they are.
        #[serde(default)]
        accounts: Option<Vec<Account>>,
    },
    ReconcileLaunch {
        name: String,
    },
    Stop {
        name: String,
    },
    Resize {
        name: String,
        #[serde(default)]
        vcpus: Option<u8>,
        #[serde(default)]
        mem_mib: Option<u32>,
        #[serde(default)]
        disk_gib: Option<u32>,
    },
    Clone {
        source: String,
        target: String,
        #[serde(default)]
        cert_access: Option<CertAccess>,
    },
    /// A clone for one trial: the source may be running
    /// (`Host::trial_clone`).
    TrialClone {
        source: String,
        target: String,
        #[serde(default)]
        cert_access: Option<CertAccess>,
    },
    Delete {
        name: String,
    },
    /// Snapshot the disk as checkpoint `id` (32 hex digits); retry-safe.
    Checkpoint {
        name: String,
        id: String,
    },
    /// Swap the stopped disk for a clone of checkpoint `id`, published with
    /// `guid`, keeping the replaced disk as restore `restore`, its head taken
    /// as checkpoint `before`.
    Restore {
        name: String,
        id: String,
        guid: String,
        restore: String,
        before: String,
    },
    /// The disk's checkpoint snapshots, oldest first, with the host's clock.
    Checkpoints {
        name: String,
    },
    /// Destroy checkpoint `id` if it is still the snapshot with `guid`.
    ReleaseCheckpoint {
        name: String,
        id: String,
        guid: String,
    },
    /// Append a bounded part of a content-addressed script snapshot.
    ScriptSnapshotAppend {
        sha256: String,
        offset: u64,
        data: String,
    },
    /// Verify and publish an uploaded snapshot.
    ScriptSnapshotFinish {
        sha256: String,
    },
    /// Read a bounded portion of a published snapshot.
    ScriptSnapshotRead {
        sha256: String,
        offset: u64,
        limit: usize,
    },
    ScriptSnapshotInventory {
        #[serde(default)]
        after: Option<String>,
        limit: usize,
    },
    ScriptSnapshotRemove {
        sha256: String,
    },
    ScriptSnapshotRemoveFenced {
        sha256: String,
        generation: u64,
    },
    /// Drop the disk restore `restore` kept, unless it holds a checkpoint
    /// that is not in `retired`.
    DropKept {
        name: String,
        restore: String,
        retired: Vec<String>,
    },
    Show {
        name: String,
    },
    /// Read-only presence of state or an exact dataset, including partial create.
    ResourcePresence {
        name: String,
    },
    /// Atomically fence a name only if no state or dataset exists.
    RetireAbsentMachine {
        name: String,
    },
    // Operations without fields are empty structs, not unit variants: serde
    // ignores unknown fields on a unit variant even with deny_unknown_fields.
    List {},
    Images {},
    /// The receipt of a materialized artifact.
    Receipt {
        artifact: String,
    },
    /// CPUs, memory and pool size, for the control plane's placement.
    Info {},
    /// What each machine uses now, and this host's build.
    Usage {},
    /// Replace the names approved through the control plane.
    EgressAllow {
        names: Vec<String>,
    },
    /// Read the egress request log: complete lines from `from` in `file`.
    EgressLog {
        #[serde(default)]
        file: Option<String>,
        #[serde(default)]
        from: u64,
    },
    /// Phase timings of the last create and start of `name`; read-only.
    Timings {
        name: String,
    },
    /// The drive cache mode this host requests; read-only.
    CacheMode {},
}

/// Parse one request, run it, and render the response. Never panics on bad
/// input; every failure becomes `{"ok":false,"error":…}`.
pub fn handle_json<S: Sys>(host: &Host<S>, input: &str) -> String {
    let response = if input.len() > MAX_REQUEST_BYTES {
        Err(Error::msg(format!(
            "request is larger than {MAX_REQUEST_BYTES} bytes"
        )))
    } else {
        serde_json::from_str::<Request>(input)
            .map_err(|e| Error::msg(format!("invalid request: {e}")))
            .and_then(|req| handle(host, req))
    };
    let body = match response {
        Ok(result) => json!({ "ok": true, "result": result }),
        Err(err) => json!({ "ok": false, "error": err.message() }),
    };
    body.to_string()
}

pub fn handle<S: Sys>(host: &Host<S>, req: Request) -> Result<Value> {
    let view =
        |m: &crate::model::Machine| -> Result<Value> { Ok(serde_json::to_value(host.view(m))?) };
    match req {
        Request::Create {
            name,
            image,
            vcpus,
            mem_mib,
            disk_gib,
            cert_access,
            artifact,
        } => view(&host.create(&CreateRequest {
            name,
            image,
            vcpus,
            mem_mib,
            disk_gib,
            cert_access,
            artifact,
        })?),
        Request::Start { name, accounts } => {
            let (machine, applied) = host.start_with(&name, accounts.as_deref())?;
            let mut result = view(&machine)?;
            if let (Some(applied), Some(object)) = (applied, result.as_object_mut()) {
                object.insert("accounts".into(), serde_json::to_value(applied)?);
            }
            Ok(result)
        }
        Request::ReconcileLaunch { name } => view(&host.reconcile_launch(&name)?),
        Request::Stop { name } => {
            let outcome = match host.stop(&name)? {
                StopOutcome::Clean => "clean",
                StopOutcome::Forced => "forced",
                StopOutcome::AlreadyStopped => "already_stopped",
            };
            Ok(json!({ "outcome": outcome, "machine": view(&host.show(&name)?)? }))
        }
        Request::Resize {
            name,
            vcpus,
            mem_mib,
            disk_gib,
        } => view(&host.resize(
            &name,
            &Resize {
                vcpus,
                mem_mib,
                disk_gib,
            },
        )?),
        Request::Clone {
            source,
            target,
            cert_access,
        } => view(&host.clone_machine(&source, &target, cert_access)?),
        Request::TrialClone {
            source,
            target,
            cert_access,
        } => view(&host.trial_clone(&source, &target, cert_access)?),
        Request::Delete { name } => {
            host.delete(&name)?;
            Ok(json!({ "deleted": name }))
        }
        Request::Checkpoint { name, id } => Ok(serde_json::to_value(host.checkpoint(&name, &id)?)?),
        Request::Restore {
            name,
            id,
            guid,
            restore,
            before,
        } => Ok(serde_json::to_value(
            host.restore(&name, &id, &guid, &restore, &before)?,
        )?),
        Request::Checkpoints { name } => Ok(serde_json::to_value(host.checkpoints(&name)?)?),
        Request::Timings { name } => host.timings(&name),
        Request::CacheMode {} => Ok(json!({ "block_cache": host.block_cache().as_str() })),
        Request::DropKept {
            name,
            restore,
            retired,
        } => Ok(serde_json::to_value(
            host.drop_kept(&name, &restore, &retired)?,
        )?),
        Request::ReleaseCheckpoint { name, id, guid } => Ok(serde_json::to_value(
            host.release_checkpoint(&name, &id, &guid)?,
        )?),
        Request::ScriptSnapshotAppend {
            sha256,
            offset,
            data,
        } => Ok(json!({"bytes":host.script_snapshot_append(&sha256, offset, &data)?})),
        Request::ScriptSnapshotFinish { sha256 } => {
            Ok(json!({"bytes":host.script_snapshot_finish(&sha256)?}))
        }
        Request::ScriptSnapshotRead {
            sha256,
            offset,
            limit,
        } => Ok(serde_json::to_value(
            host.script_snapshot_read(&sha256, offset, limit)?,
        )?),
        Request::ScriptSnapshotInventory { after, limit } => Ok(serde_json::to_value(
            host.script_snapshot_inventory(after.as_deref(), limit)?,
        )?),
        Request::ScriptSnapshotRemove { .. } => {
            Err(Error::msg("unfenced snapshot removal is unavailable"))
        }
        Request::ScriptSnapshotRemoveFenced { sha256, generation } => {
            host.script_snapshot_remove_fenced(&sha256, generation)?;
            Ok(json!({}))
        }
        Request::Show { name } => view(&host.show(&name)?),
        Request::ResourcePresence { name } => Ok(json!(host.machine_resource_present(&name)?)),
        Request::RetireAbsentMachine { name } => Ok(json!(host.retire_absent_machine(&name)?)),
        Request::List {} => {
            let machines = host.list()?;
            Ok(Value::Array(
                machines.iter().map(view).collect::<Result<_>>()?,
            ))
        }
        Request::Images {} => Ok(serde_json::to_value(host.images()?)?),
        Request::Receipt { artifact } => Ok(serde_json::to_value(host.receipt(&artifact)?)?),
        Request::Info {} => Ok(serde_json::to_value(host.info()?)?),
        Request::Usage {} => Ok(serde_json::to_value(host.usage()?)?),
        Request::EgressAllow { names } => Ok(serde_json::to_value(host.egress_allow(&names)?)?),
        Request::EgressLog { file, from } => Ok(serde_json::to_value(
            host.egress_log(file.as_deref(), from)?,
        )?),
    }
}
