//! Read-only resource presence, including interrupted creates without a record.
use std::fs;
use std::io::ErrorKind;

use super::Host;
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
        match fs::symlink_metadata(self.layout.machine_dir(name)) {
            Ok(_) => return Ok(true),
            Err(error) if error.kind() == ErrorKind::NotFound => {}
            Err(error) => return Err(error.into()),
        }
        let inventory = self.sh("zfs", &["list", "-H", "-o", "name", "-r", &self.cfg.pool])?;
        let dataset = self.machine_dataset(name);
        Ok(inventory.lines().any(|entry| entry == dataset))
    }
}
