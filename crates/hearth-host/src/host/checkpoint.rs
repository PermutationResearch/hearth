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

/// A disk rolled back to a checkpoint, and every newer snapshot and bookmark
/// of it that the rollback destroyed.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Restored {
    pub checkpoint: Checkpoint,
    pub discarded: Vec<String>,
}

/// A machine's checkpoint snapshots, oldest first, and the host's clock, so
/// the control plane can judge a snapshot's age without comparing clocks.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Checkpoints {
    pub now_unix: u64,
    pub checkpoints: Vec<Checkpoint>,
}

/// A released checkpoint: `released` is false when it was already gone.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Released {
    pub snapshot: String,
    pub released: bool,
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

    /// Roll `name`'s disk back to checkpoint `id`, which the control plane
    /// published with `guid`. The machine must be stopped with no disk
    /// writer. Newer snapshots are destroyed and reported; one with a clone
    /// refuses the restore, since clones are never destroyed (`-R`). A retry
    /// after success discards nothing more.
    pub fn restore(&self, name: &str, id: &str, guid: &str) -> Result<Restored> {
        validate_id(id)?;
        let _lock = self.lock()?;
        self.require_filesystem_ready()?;
        let machine = self.refresh(self.load(name)?)?;
        if machine.is_running() {
            bail!("machine {name} is running; stop it before restoring its disk");
        }
        self.require_idle_disk(&machine)?;
        self.require_complete_accounts(name)?;
        self.require_complete_growth(name)?;
        let dataset = self.machine_dataset(name);
        let snapshot = format!("{dataset}@checkpoint-{id}");
        let checkpoint = self
            .read_checkpoint(name, &snapshot)?
            .ok_or_else(|| Error::msg(format!("machine {name} has no checkpoint {id}")))?;
        if checkpoint.guid != guid {
            bail!(
                "snapshot {snapshot} is not the published checkpoint (guid {}, published {guid})",
                checkpoint.guid
            );
        }
        // The control plane's quota and the host's record hold today's size.
        let volsize = |target: &str| -> Result<String> {
            Ok(self
                .sh("zfs", &["get", "-Hp", "-o", "value", "volsize", target])?
                .trim()
                .to_string())
        };
        if volsize(&snapshot)? != volsize(&dataset)? {
            bail!("machine {name}'s disk was resized after checkpoint {id}; it cannot be restored");
        }
        let before = self.snapshots_of(&dataset)?;
        self.sh("zfs", &["rollback", "-r", &snapshot])?;
        let after = self.snapshots_of(&dataset)?;
        let discarded = before
            .into_iter()
            .filter(|name| !after.contains(name))
            .collect();
        Ok(Restored {
            checkpoint,
            discarded,
        })
    }

    /// `name`'s checkpoint snapshots, oldest first. Other snapshots of the
    /// disk (scheduled, replication, clone origins) are not listed.
    pub fn checkpoints(&self, name: &str) -> Result<Checkpoints> {
        let _lock = self.lock()?;
        self.require_filesystem_ready()?;
        self.load(name)?;
        let dataset = self.machine_dataset(name);
        let prefix = format!("{dataset}@checkpoint-");
        let mut checkpoints = Vec::new();
        for snapshot in self.snapshots_of(&dataset)? {
            let Some(id) = snapshot.strip_prefix(&prefix) else {
                continue;
            };
            if validate_id(id).is_err() {
                continue;
            }
            if let Some(checkpoint) = self.read_checkpoint(name, &snapshot)? {
                checkpoints.push(checkpoint);
            }
        }
        Ok(Checkpoints {
            now_unix: super::now_unix(),
            checkpoints,
        })
    }

    /// Destroy `name`'s checkpoint `id` if it is still the snapshot with
    /// `guid`. A plain `zfs destroy`: a clone or a hold refuses it, and no
    /// other snapshot goes with it. A retry after success destroys nothing.
    pub fn release_checkpoint(&self, name: &str, id: &str, guid: &str) -> Result<Released> {
        validate_id(id)?;
        let _lock = self.lock()?;
        self.require_filesystem_ready()?;
        self.load(name)?;
        let snapshot = format!("{}@checkpoint-{id}", self.machine_dataset(name));
        let Some(checkpoint) = self.read_checkpoint(name, &snapshot)? else {
            return Ok(Released {
                snapshot,
                released: false,
            });
        };
        if checkpoint.guid != guid {
            bail!(
                "snapshot {snapshot} is not the checkpoint to release (guid {}, expected {guid})",
                checkpoint.guid
            );
        }
        self.sh("zfs", &["destroy", &snapshot])?;
        Ok(Released {
            snapshot,
            released: true,
        })
    }

    /// The dataset's own snapshots and bookmarks, oldest first.
    fn snapshots_of(&self, dataset: &str) -> Result<Vec<String>> {
        let out = self.sh(
            "zfs",
            &[
                "list",
                "-H",
                "-t",
                "snapshot,bookmark",
                "-d",
                "1",
                "-s",
                "createtxg",
                "-o",
                "name",
                dataset,
            ],
        )?;
        Ok(out
            .lines()
            .map(str::trim)
            .filter(|line| !line.is_empty())
            .map(String::from)
            .collect())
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
