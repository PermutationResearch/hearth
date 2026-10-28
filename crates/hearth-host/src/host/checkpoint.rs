//! A checkpoint is a ZFS snapshot of a machine's disk. It holds the bytes;
//! the control plane's journal holds its identity and authority. Taking one
//! grants nothing: restore must fence old authority and treat interrupted
//! work as uncertain.
use super::Host;
use crate::sys::Sys;
use crate::{Error, Result, bail};
use serde::{Deserialize, Serialize};

/// Recorded on the snapshot, so a retried request reports what was taken.
const CONSISTENCY_PROPERTY: &str = "hearth:checkpoint-consistency";

/// What a checkpoint's bytes can be trusted to hold.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Consistency {
    /// The machine was stopped with no disk writer: the disk at rest.
    Stopped,
    /// The machine may have been writing: what a power cut would leave.
    Crash,
}

impl Consistency {
    fn as_str(self) -> &'static str {
        match self {
            Consistency::Stopped => "stopped",
            Consistency::Crash => "crash",
        }
    }
}

/// A snapshot's identity. `guid` survives `zfs send`; `createtxg` orders
/// snapshots of one dataset.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Checkpoint {
    pub machine: String,
    pub snapshot: String,
    pub guid: String,
    pub createtxg: u64,
    pub created_unix: u64,
    pub consistency: Consistency,
}

/// A checkpoint id is the control plane's: 32 lowercase hex digits.
fn validate_id(id: &str) -> Result<()> {
    if id.len() != 32 || !id.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f')) {
        bail!("checkpoint id must be 32 lowercase hex digits");
    }
    Ok(())
}

impl<S: Sys> Host<S> {
    /// Snapshot `name`'s disk as checkpoint `id`. Retrying an id returns the
    /// snapshot already taken, so a lost reply never makes a second one.
    pub fn checkpoint(&self, name: &str, id: &str) -> Result<Checkpoint> {
        validate_id(id)?;
        let _lock = self.lock()?;
        self.require_filesystem_ready()?;
        let machine = self.refresh(self.load(name)?)?;
        // The host's own unfinished disk changes are not a state to keep.
        self.require_complete_accounts(name)?;
        self.require_complete_growth(name)?;
        let snapshot = format!("{}@checkpoint-{id}", self.machine_dataset(name));
        if let Some(found) = self.read_checkpoint(name, &snapshot)? {
            return Ok(found);
        }
        let consistency = if !machine.is_running() && self.require_idle_disk(&machine).is_ok() {
            Consistency::Stopped
        } else {
            Consistency::Crash
        };
        let property = format!("{CONSISTENCY_PROPERTY}={}", consistency.as_str());
        self.sh("zfs", &["snapshot", "-o", &property, &snapshot])?;
        self.read_checkpoint(name, &snapshot)?
            .ok_or_else(|| Error::msg(format!("snapshot {snapshot} vanished after creation")))
    }

    fn read_checkpoint(&self, name: &str, snapshot: &str) -> Result<Option<Checkpoint>> {
        let properties = format!("guid,createtxg,creation,{CONSISTENCY_PROPERTY}");
        let out = self.sys.run(
            "zfs",
            &["get", "-Hp", "-o", "property,value", &properties, snapshot],
        )?;
        if !out.success() {
            if out.stderr.contains("dataset does not exist") {
                return Ok(None);
            }
            bail!(
                "zfs get {snapshot} failed (exit {}): {}",
                out.code,
                out.stderr.trim()
            );
        }
        let value = |property: &str| {
            out.stdout
                .lines()
                .filter_map(|line| line.split_once('\t'))
                .find(|(name, _)| *name == property)
                .map(|(_, value)| value.trim())
                .ok_or_else(|| Error::msg(format!("zfs get {snapshot} did not report {property}")))
        };
        let number = |property: &str| -> Result<u64> {
            value(property)?
                .parse()
                .map_err(|_| Error::msg(format!("zfs get {snapshot}: {property} is not a number")))
        };
        let consistency = match value(CONSISTENCY_PROPERTY)? {
            "stopped" => Consistency::Stopped,
            "crash" => Consistency::Crash,
            other => bail!(
                "snapshot {snapshot} is not a Hearth checkpoint ({CONSISTENCY_PROPERTY}={other})"
            ),
        };
        Ok(Some(Checkpoint {
            machine: name.to_string(),
            snapshot: snapshot.to_string(),
            guid: number("guid")?.to_string(),
            createtxg: number("createtxg")?,
            created_unix: number("creation")?,
            consistency,
        }))
    }
}
