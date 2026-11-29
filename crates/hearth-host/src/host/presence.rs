//! Inspect resource presence and fence absent identities after interrupted creates.
use std::fs::{self, File};
use std::io::ErrorKind;

use super::{Host, replace_file};
use crate::sys::Sys;
use crate::{Result, names};

impl<S: Sys> Host<S> {
    /// Whether a native name still has state or an exact ZFS dataset.
    ///
    /// This does not recover, adopt or remove interrupted resources. A missing
    /// machine record is insufficient to establish absence after failed create.
    ///
    /// # Errors
    /// Returns an error for an invalid name, failed state inspection or failed
    /// authoritative pool inventory. Inspection failure never means absence.
    pub fn machine_resource_present(&self, name: &str) -> Result<bool> {
        names::validate("machine", name)?;
        let _lock = self.lock()?;
        self.machine_resource_present_locked(name)
    }

    fn machine_resource_present_locked(&self, name: &str) -> Result<bool> {
        match fs::symlink_metadata(self.layout.machine_dir(name)) {
            Ok(_) => return Ok(true),
            Err(error) if error.kind() == ErrorKind::NotFound => {}
            Err(error) => return Err(error.into()),
        }
        let inventory = self.sh("zfs", &["list", "-H", "-o", "name", "-r", &self.cfg.pool])?;
        let dataset = self.machine_dataset(name);
        Ok(inventory.lines().any(|entry| entry == dataset))
    }

    /// Fence an absent name against delayed create/clone RPCs. Existing or
    /// partially created resources are left untouched. The lock also fences
    /// creates already executing on this host.
    pub fn retire_absent_machine(&self, name: &str) -> Result<bool> {
        names::validate("machine", name)?;
        let _lock = self.lock()?;
        if self.machine_resource_present_locked(name)? {
            return Ok(false);
        }
        let dir = self.layout.root().join("retired-machines");
        fs::create_dir_all(&dir)?;
        File::open(self.layout.root())?.sync_all()?;
        replace_file(&dir.join(name), "retired absent machine identity\n", 0o600)?;
        Ok(true)
    }
}
