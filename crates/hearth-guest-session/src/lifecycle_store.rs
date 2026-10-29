//! Root-owned bounded crash records. A unit-only report is never persisted as completed IPC.
use crate::{rootfs, *};
use serde::{Deserialize, Serialize};
use std::collections::HashSet;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use uuid::Uuid;
const MAX_RECORDS: usize = 4096;
const MAX_BYTES: usize = 32 * 1024 * 1024;
#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct LifecycleRecord {
    pub binding: LaunchBinding,
    pub boot_id: Uuid,
    pub ready: Option<BootstrapReady>,
    pub completed: Option<ExitReport>,
}
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Document {
    version: u32,
    records: Vec<LifecycleRecord>,
}
pub(crate) struct LifecycleStore {
    directory: PathBuf,
    records: Vec<LifecycleRecord>,
}
fn matches(record: &LifecycleRecord, handle: &SessionHandle) -> bool {
    record.binding.thread == handle.thread()
        && record.binding.run == handle.run()
        && record.binding.epoch == handle.epoch()
}
impl LifecycleStore {
    pub(crate) fn open(directory: &Path) -> LaunchResult<Self> {
        let path = directory.join("lifecycle.json");
        let records = if path.try_exists()? {
            let file = rootfs::root_file(&path)?;
            if file.metadata()?.mode() & 0o077 != 0 || file.metadata()?.nlink() != 1 {
                return Err(LaunchError::Invalid("private root lifecycle required"));
            }
            let document: Document = serde_json::from_slice(&rootfs::read_root(&path, MAX_BYTES)?)
                .map_err(|_| LaunchError::Invalid("root lifecycle document"))?;
            if document.version != 1 || document.records.len() > MAX_RECORDS {
                return Err(LaunchError::Invalid("root lifecycle bounds"));
            }
            let mut seen = HashSet::new();
            for record in &document.records {
                let handle = SessionHandle {
                    thread: record.binding.thread,
                    run: record.binding.run,
                    epoch: record.binding.epoch,
                };
                if record.boot_id.is_nil()
                    || !seen.insert((handle.thread(), handle.run(), handle.epoch()))
                    || record.ready.as_ref().is_some_and(|r| r.handle != handle)
                    || record.completed.as_ref().is_some_and(|r| {
                        r.handle != handle
                            || r.status != Status::Stopped
                            || !r.cleanup.cgroup_empty
                            || !r.cleanup.leader_reaped
                            || !r.cleanup.ipc_closed
                    })
                {
                    return Err(LaunchError::Invalid("root lifecycle identity"));
                }
            }
            document.records
        } else {
            Vec::new()
        };
        Ok(Self {
            directory: directory.to_path_buf(),
            records,
        })
    }
    fn persist(&self) -> LaunchResult<()> {
        let bytes = serde_json::to_vec(&Document {
            version: 1,
            records: self.records.clone(),
        })
        .map_err(|_| LaunchError::Invalid("root lifecycle encode"))?;
        if bytes.len() > MAX_BYTES {
            return Err(LaunchError::Invalid("root lifecycle wire bound"));
        }
        let temporary = format!("lifecycle-{}.tmp", Uuid::new_v4().simple());
        let path = rootfs::write_exclusive(&self.directory, &temporary, &bytes, 0o600, None)?;
        std::fs::rename(path, self.directory.join("lifecycle.json"))?;
        rootfs::root_dir(&self.directory)?.sync_all()?;
        Ok(())
    }
    pub(crate) fn ensure_capacity(&self, binding: &LaunchBinding) -> LaunchResult<()> {
        if !self.records.iter().any(|r| &r.binding == binding) && self.records.len() >= MAX_RECORDS
        {
            return Err(LaunchError::Contract(Error::Capacity));
        }
        Ok(())
    }
    pub(crate) fn register(&mut self, binding: &LaunchBinding, boot: Uuid) -> LaunchResult<()> {
        let handle = SessionHandle {
            thread: binding.thread,
            run: binding.run,
            epoch: binding.epoch,
        };
        if let Some(record) = self.records.iter().find(|r| matches(r, &handle)) {
            if record.binding != *binding {
                return Err(Error::ImmutableBinding.into());
            }
            return Ok(());
        }
        self.ensure_capacity(binding)?;
        self.records.push(LifecycleRecord {
            binding: binding.clone(),
            boot_id: boot,
            ready: None,
            completed: None,
        });
        if let Err(error) = self.persist() {
            self.records.pop();
            return Err(error);
        }
        Ok(())
    }
    pub(crate) fn record(&self, uid: u32, handle: &SessionHandle) -> LaunchResult<LifecycleRecord> {
        let record = self
            .records
            .iter()
            .find(|r| matches(r, handle))
            .ok_or(Error::UnknownSession)?;
        if record.binding.uid.get() != uid {
            return Err(Error::WrongPeer.into());
        }
        Ok(record.clone())
    }
    pub(crate) fn complete(&self, handle: &SessionHandle) -> bool {
        self.records
            .iter()
            .any(|r| matches(r, handle) && r.completed.is_some())
    }
    pub(crate) fn ready(
        &mut self,
        handle: &SessionHandle,
        ready: &BootstrapReady,
    ) -> LaunchResult<()> {
        let index = self
            .records
            .iter()
            .position(|r| matches(r, handle))
            .ok_or(Error::UnknownSession)?;
        if ready.handle != *handle
            || self.records[index].ready.is_some()
            || self.records[index].completed.is_some()
        {
            return Err(Error::Replay.into());
        }
        self.records[index].ready = Some(ready.clone());
        if let Err(error) = self.persist() {
            self.records[index].ready = None;
            return Err(error);
        }
        Ok(())
    }
    pub(crate) fn stopped(&mut self, report: &ExitReport) -> LaunchResult<()> {
        if report.status != Status::Stopped
            || !report.cleanup.cgroup_empty
            || !report.cleanup.leader_reaped
            || !report.cleanup.ipc_closed
        {
            return Err(Error::StopUnproven.into());
        }
        let index = self
            .records
            .iter()
            .position(|r| matches(r, &report.handle))
            .ok_or(Error::UnknownSession)?;
        if let Some(old) = &self.records[index].completed {
            if serde_json::to_vec(old).ok() != serde_json::to_vec(report).ok() {
                return Err(Error::ImmutableBinding.into());
            }
            return Ok(());
        }
        self.records[index].completed = Some(report.clone());
        if let Err(error) = self.persist() {
            self.records[index].completed = None;
            return Err(error);
        }
        Ok(())
    }
}
