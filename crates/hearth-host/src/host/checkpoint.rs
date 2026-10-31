//! A checkpoint is a ZFS snapshot of a machine's disk. It holds the bytes;
//! the control plane's journal holds its identity and authority. Taking one
//! grants nothing: restore must fence old authority and treat interrupted
//! work as uncertain.
//!
//! A restore destroys nothing. It swaps the disk for a clone of the
//! checkpoint and keeps the disk it replaced, as `<pool>/kept/<machine>/<id>`,
//! after taking its head as a checkpoint too, so a restore can be undone.
//! Kept disks sit outside `machines/`, where replication and the scheduled
//! snapshot classes do not look. Checkpoints therefore live on the machine's
//! disk or on one of its kept disks; they are found by name across all of
//! them (docs/plans/undoable-restore.md).
use super::{DEVICE_TIMEOUT, Host};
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
    /// The `zfs snapshot -o` setting that records it on the snapshot.
    pub(super) fn property(self) -> String {
        format!("{CONSISTENCY_PROPERTY}={}", self.as_str())
    }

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

/// A disk swapped for a clone of a checkpoint. The disk it replaced is kept
/// with every snapshot it had, and its head is checkpoint `before`: restoring
/// that undoes this restore.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Restored {
    pub checkpoint: Checkpoint,
    pub before: Checkpoint,
    /// The replaced disk: `<pool>/kept/<machine>/<restore>`.
    pub kept: String,
}

/// A machine's checkpoint snapshots across its disk and its kept disks,
/// oldest first, and the host's clock, so the control plane can judge a
/// snapshot's age without comparing clocks.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Checkpoints {
    pub now_unix: u64,
    pub checkpoints: Vec<Checkpoint>,
    /// Checkpoint snapshots a clone was made from. A plain destroy refuses
    /// them until that clone is gone.
    pub held: Vec<String>,
    pub kept: Vec<Kept>,
}

/// A disk an earlier restore kept.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Kept {
    pub dataset: String,
    pub restore: String,
    /// The checkpoint snapshots dropping it destroys: those newer than every
    /// snapshot of it a clone was made from. The older ones move to the
    /// newest such clone.
    pub doomed: Vec<String>,
}

/// A dropped kept disk: `dropped` is false when it was already gone.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Dropped {
    pub kept: String,
    pub dropped: bool,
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
        if let Some(found) = self.find_checkpoint(name, id)? {
            return Ok(found);
        }
        // A disk without its identity is not a state to keep either.
        if !machine.is_running() {
            self.write_pending_identity(&machine)?;
        } else if self.pending_identity(&machine)?.is_some() {
            bail!("machine {name} is running without its identity written; stop it first");
        }
        let consistency = if !machine.is_running() && self.require_idle_disk(&machine).is_ok() {
            Consistency::Stopped
        } else {
            Consistency::Crash
        };
        if consistency == Consistency::Crash {
            self.flush_device(&self.machine_dataset(name))?;
        }
        let property = format!("{CONSISTENCY_PROPERTY}={}", consistency.as_str());
        self.sh("zfs", &["snapshot", "-o", &property, &snapshot])?;
        self.read_checkpoint(name, &snapshot)?
            .ok_or_else(|| Error::msg(format!("snapshot {snapshot} vanished after creation")))
    }

    /// Push the writes cached for `dataset`'s device into ZFS, so a snapshot
    /// taken next holds them. Firecracker's drive keeps its default `Unsafe`
    /// cache, which ignores the guest's flushes: blocks a guest wrote and
    /// synced can still sit in the host's page cache for the device, where a
    /// snapshot does not see them (on hearthtest, a file synced just before
    /// was missing from every unflushed snapshot of a running machine).
    pub(super) fn flush_device(&self, dataset: &str) -> Result<()> {
        let device = self.device(dataset);
        let device = device
            .to_str()
            .ok_or_else(|| Error::msg("device path is not UTF-8"))?;
        self.sh("blockdev", &["--flushbufs", device])?;
        Ok(())
    }

    /// Swap `name`'s disk for a clone of checkpoint `id`, which the control
    /// plane published with `guid`. The machine must be stopped with no disk
    /// writer. The disk it replaces is first taken as checkpoint `before`,
    /// then kept as `<pool>/kept/<name>/<restore>`: nothing is destroyed. A
    /// retry with the same `restore` finishes or reports that swap and never
    /// starts a second one.
    pub fn restore(
        &self,
        name: &str,
        id: &str,
        guid: &str,
        restore: &str,
        before: &str,
    ) -> Result<Restored> {
        for value in [id, restore, before] {
            validate_id(value)?;
        }
        if before == id {
            bail!("the checkpoint of the replaced disk needs an id of its own");
        }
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
        let restoring = format!("{dataset}.restoring");
        let kept = self.kept_dataset(name, restore);
        let target = self.published_checkpoint(name, id, guid)?;
        if !self.volume_exists(&kept)? {
            // The control plane's quota and the host's record hold today's size.
            let volsize = |target: &str| -> Result<String> {
                Ok(self
                    .sh("zfs", &["get", "-Hp", "-o", "value", "volsize", target])?
                    .trim()
                    .to_string())
            };
            if volsize(&target.snapshot)? != volsize(&dataset)? {
                bail!(
                    "machine {name}'s disk was resized after checkpoint {id}; it cannot be restored"
                );
            }
            let head = format!("{dataset}@checkpoint-{before}");
            if self.read_checkpoint(name, &head)?.is_none() {
                let property = format!("{CONSISTENCY_PROPERTY}={}", Consistency::Stopped.as_str());
                self.sh("zfs", &["snapshot", "-o", &property, &head])?;
            }
            match self.origin_of(&restoring)? {
                None => {
                    self.clone_volume(&target.snapshot, &restoring)?;
                }
                Some(origin) if origin == target.snapshot => {}
                Some(origin) => bail!(
                    "{restoring} is a clone of {origin}, left by another restore of {name}; inspect it"
                ),
            }
            self.sys.checkpoint("restore-cloned");
            self.create_kept_root(name)?;
            self.sh("zfs", &["rename", &dataset, &kept])?;
            self.sys.checkpoint("restore-kept");
        }
        if self.volume_exists(&restoring)? {
            if self.volume_exists(&dataset)? {
                bail!("both {restoring} and {dataset} exist; inspect them");
            }
            self.sh("zfs", &["rename", &restoring, &dataset])?;
        }
        // Where both checkpoints are now: the target may have moved with
        // the disk it was on.
        let checkpoint = self.published_checkpoint(name, id, guid)?;
        if self.origin_of(&dataset)?.as_deref() != Some(checkpoint.snapshot.as_str()) {
            bail!(
                "restore {restore} of {name} swapped in another checkpoint than {id}; inspect it"
            );
        }
        let before = self
            .read_checkpoint(name, &format!("{kept}@checkpoint-{before}"))?
            .ok_or_else(|| Error::msg(format!("kept disk {kept} has no checkpoint {before}")))?;
        self.sys
            .wait_for_path(&self.device(&dataset), DEVICE_TIMEOUT)?;
        Ok(Restored {
            checkpoint,
            before,
            kept,
        })
    }

    /// `name`'s checkpoint snapshots on its disk and its kept disks, oldest
    /// first, with what holds them. Other snapshots (scheduled, replication,
    /// clone origins) are not listed.
    pub fn checkpoints(&self, name: &str) -> Result<Checkpoints> {
        let _lock = self.lock()?;
        self.require_filesystem_ready()?;
        self.load(name)?;
        let origins = self.clone_origins()?;
        let mut checkpoints = Vec::new();
        let mut kept = Vec::new();
        for dataset in self.disks(name)? {
            let snapshots = self.snapshots_of(&dataset)?;
            let prefix = format!("{dataset}@checkpoint-");
            for snapshot in &snapshots {
                let Some(id) = snapshot.strip_prefix(&prefix) else {
                    continue;
                };
                if validate_id(id).is_err() {
                    continue;
                }
                if let Some(checkpoint) = self.read_checkpoint(name, snapshot)? {
                    checkpoints.push(checkpoint);
                }
            }
            if let Some(restore) = self.kept_restore(name, &dataset) {
                kept.push(Kept {
                    doomed: doomed(&dataset, &snapshots, &origins),
                    dataset,
                    restore,
                });
            }
        }
        checkpoints.sort_by_key(|checkpoint| checkpoint.createtxg);
        let held = checkpoints
            .iter()
            .filter(|checkpoint| {
                origins
                    .iter()
                    .any(|(_, origin)| *origin == checkpoint.snapshot)
            })
            .map(|checkpoint| checkpoint.snapshot.clone())
            .collect();
        Ok(Checkpoints {
            now_unix: super::now_unix(),
            checkpoints,
            held,
            kept,
        })
    }

    /// Destroy `name`'s checkpoint `id` if it is still the snapshot with
    /// `guid`, on its disk or a kept one. A plain `zfs destroy`: a clone or a
    /// hold refuses it, and no other snapshot goes with it. A retry after
    /// success destroys nothing.
    pub fn release_checkpoint(&self, name: &str, id: &str, guid: &str) -> Result<Released> {
        validate_id(id)?;
        let _lock = self.lock()?;
        self.require_filesystem_ready()?;
        self.load(name)?;
        let Some(checkpoint) = self.find_checkpoint(name, id)? else {
            return Ok(Released {
                snapshot: format!("{}@checkpoint-{id}", self.machine_dataset(name)),
                released: false,
            });
        };
        let snapshot = checkpoint.snapshot.clone();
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

    /// Drop the disk restore `restore` kept for `name`. Its newest clone (the
    /// machine, a later kept disk, or a machine cloned from it) is promoted
    /// first, which moves the snapshots that clone needs to it. What is left
    /// is destroyed, unless a checkpoint there is not in `retired`, the ids
    /// the control plane no longer keeps. A retry after success drops nothing.
    pub fn drop_kept(&self, name: &str, restore: &str, retired: &[String]) -> Result<Dropped> {
        validate_id(restore)?;
        for id in retired {
            validate_id(id)?;
        }
        let _lock = self.lock()?;
        self.require_filesystem_ready()?;
        self.load(name)?;
        let kept = self.kept_dataset(name, restore);
        if !self.volume_exists(&kept)? {
            return Ok(Dropped {
                kept,
                dropped: false,
            });
        }
        let origins = self.clone_origins()?;
        let snapshots = self.snapshots_of(&kept)?;
        let prefix = format!("{kept}@checkpoint-");
        for snapshot in doomed(&kept, &snapshots, &origins) {
            let id = snapshot.strip_prefix(&prefix).unwrap_or(&snapshot);
            if !retired.iter().any(|r| r == id) {
                bail!("kept disk {kept} still holds checkpoint {id}, which is not retired");
            }
        }
        self.remove_kept(&kept, &origins)?;
        Ok(Dropped {
            kept,
            dropped: true,
        })
    }

    /// Every disk restores kept for `name`, each after promoting its newest
    /// clone. Machine deletion runs this first, so none outlives it.
    pub(super) fn drop_all_kept(&self, name: &str) -> Result<()> {
        for kept in self.kept_disks(name)? {
            let origins = self.clone_origins()?;
            self.remove_kept(&kept, &origins)?;
        }
        // The empty parent; a leftover child keeps it, and that is reported
        // by the next listing rather than here.
        let _ = self.sys.run("zfs", &["destroy", &self.kept_root(name)]);
        Ok(())
    }

    fn remove_kept(&self, kept: &str, origins: &[(String, String)]) -> Result<()> {
        let snapshots = self.snapshots_of(kept)?;
        if let Some((clone, _)) = newest_clone(kept, &snapshots, origins) {
            self.sh("zfs", &["promote", &clone])?;
        }
        self.retry_busy("zfs", &["destroy", "-r", kept])?;
        Ok(())
    }

    /// Checkpoint `id` wherever it lives among `name`'s disks.
    fn find_checkpoint(&self, name: &str, id: &str) -> Result<Option<Checkpoint>> {
        for dataset in self.disks(name)? {
            if let Some(found) =
                self.read_checkpoint(name, &format!("{dataset}@checkpoint-{id}"))?
            {
                return Ok(Some(found));
            }
        }
        Ok(None)
    }

    /// Checkpoint `id`, refused unless it is the snapshot published with `guid`.
    fn published_checkpoint(&self, name: &str, id: &str, guid: &str) -> Result<Checkpoint> {
        let checkpoint = self
            .find_checkpoint(name, id)?
            .ok_or_else(|| Error::msg(format!("machine {name} has no checkpoint {id}")))?;
        if checkpoint.guid != guid {
            bail!(
                "snapshot {} is not the published checkpoint (guid {}, published {guid})",
                checkpoint.snapshot,
                checkpoint.guid
            );
        }
        Ok(checkpoint)
    }

    /// `name`'s disk, then the disks restores kept for it.
    fn disks(&self, name: &str) -> Result<Vec<String>> {
        let mut disks = vec![self.machine_dataset(name)];
        disks.extend(self.kept_disks(name)?);
        Ok(disks)
    }

    fn kept_root(&self, name: &str) -> String {
        format!("{}/kept/{name}", self.cfg.pool)
    }

    fn kept_dataset(&self, name: &str, restore: &str) -> String {
        format!("{}/{restore}", self.kept_root(name))
    }

    /// The restore id of one of `name`'s kept disks; `None` for its own disk.
    fn kept_restore(&self, name: &str, dataset: &str) -> Option<String> {
        dataset
            .strip_prefix(&format!("{}/", self.kept_root(name)))
            .filter(|restore| validate_id(restore).is_ok())
            .map(String::from)
    }

    fn kept_disks(&self, name: &str) -> Result<Vec<String>> {
        let root = self.kept_root(name);
        let out = self.sys.run(
            "zfs",
            &["list", "-H", "-o", "name", "-t", "volume", "-r", &root],
        )?;
        if !out.success() {
            if out.stderr.contains("dataset does not exist") {
                return Ok(Vec::new());
            }
            bail!(
                "zfs list {root} failed (exit {}): {}",
                out.code,
                out.stderr.trim()
            );
        }
        let mut disks: Vec<String> = out
            .stdout
            .lines()
            .map(str::trim)
            .filter(|line| self.kept_restore(name, line).is_some())
            .map(String::from)
            .collect();
        disks.sort();
        Ok(disks)
    }

    /// `<pool>/kept` and `<pool>/kept/<name>`, unmounted file systems.
    fn create_kept_root(&self, name: &str) -> Result<()> {
        let pool_root = format!("{}/kept", self.cfg.pool);
        for args in [
            vec!["create", "-o", "mountpoint=none", pool_root.as_str()],
            vec!["create", &self.kept_root(name)],
        ] {
            let out = self.sys.run("zfs", &args)?;
            if !out.success() && !out.stderr.contains("already exists") {
                bail!(
                    "zfs {} failed (exit {}): {}",
                    args.join(" "),
                    out.code,
                    out.stderr.trim()
                );
            }
        }
        Ok(())
    }

    fn volume_exists(&self, dataset: &str) -> Result<bool> {
        let out = self.sys.run(
            "zfs",
            &["list", "-H", "-o", "name", "-t", "volume", dataset],
        )?;
        if out.success() {
            return Ok(out.stdout.trim() == dataset);
        }
        if out.stderr.contains("dataset does not exist") {
            return Ok(false);
        }
        bail!(
            "zfs list {dataset} failed (exit {}): {}",
            out.code,
            out.stderr.trim()
        );
    }

    /// The snapshot `dataset` was cloned from, if it is a clone.
    fn origin_of(&self, dataset: &str) -> Result<Option<String>> {
        Ok(self
            .clone_origins()?
            .into_iter()
            .find(|(clone, _)| clone == dataset)
            .map(|(_, origin)| origin))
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

/// The checkpoint snapshots of `dataset` newer than every snapshot of it a
/// clone was made from: dropping it destroys those.
fn doomed(dataset: &str, snapshots: &[String], origins: &[(String, String)]) -> Vec<String> {
    let after = newest_clone(dataset, snapshots, origins).map_or(0, |(_, index)| index + 1);
    let prefix = format!("{dataset}@checkpoint-");
    snapshots[after..]
        .iter()
        .filter(|snapshot| {
            snapshot
                .strip_prefix(&prefix)
                .is_some_and(|id| validate_id(id).is_ok())
        })
        .cloned()
        .collect()
}

/// The clone made from the newest snapshot of `dataset`, and that snapshot's
/// place among `snapshots` (oldest first). Promoting it moves every snapshot
/// up to there, and so frees `dataset` of all its clones.
fn newest_clone(
    dataset: &str,
    snapshots: &[String],
    origins: &[(String, String)],
) -> Option<(String, usize)> {
    origins
        .iter()
        .filter(|(clone, _)| clone != dataset)
        .filter_map(|(clone, origin)| {
            snapshots
                .iter()
                .position(|snapshot| snapshot == origin)
                .map(|index| (clone.clone(), index))
        })
        .max_by_key(|(_, index)| *index)
}
