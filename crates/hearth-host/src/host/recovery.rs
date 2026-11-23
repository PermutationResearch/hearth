//! Conservative recovery of actual process, mount and volume ownership.

use std::fs::{self, File};

use super::{DEVICE_TIMEOUT, Host, MAX_DISK_GIB, path_str, replace_file};
use crate::model::{Machine, Power, StopKind};
use crate::sys::Sys;
use crate::{Error, Result, bail};

impl<S: Sys> Host<S> {
    /// A record that says running while its VMM is gone (crash, host reboot)
    /// becomes stopped/crashed, and its TAP device is cleaned up.
    pub(super) fn refresh(&self, mut machine: Machine) -> Result<Machine> {
        let pids = self.sys.matching_processes(&self.marker(&machine.name))?;
        if pids.len() > 1 {
            bail!(
                "machine {} has multiple VMM writers; reconciliation required",
                machine.name
            );
        }
        if let Some(&pid) = pids.first() {
            if machine.power != (Power::Running { pid }) {
                machine.power = Power::Running { pid };
                self.save(&machine)?;
            }
            return Ok(machine);
        }
        if matches!(machine.power, Power::Running { .. }) {
            self.tap_down(machine.slot)?;
            self.cleanup_jail(&machine.name)?;
            let _ = fs::remove_file(self.layout.api_socket(&machine.name));
            machine.power = Power::Stopped {
                last_stop: Some(StopKind::Crashed),
            };
            self.save(&machine)?;
        }
        Ok(machine)
    }

    pub(super) fn actual_disk_gib(&self, dataset: &str) -> Result<u32> {
        let bytes: u64 = self
            .sh(
                "zfs",
                &["get", "-H", "-p", "-o", "value", "volsize", dataset],
            )?
            .trim()
            .parse()
            .map_err(|_| {
                Error::msg(format!("cannot determine actual volume size for {dataset}"))
            })?;
        let gib = bytes.div_ceil(1 << 30);
        if gib == 0 || gib > u64::from(MAX_DISK_GIB) {
            bail!("unsupported actual volume size for {dataset}: {bytes} bytes");
        }
        Ok(gib as u32)
    }

    pub(super) fn require_idle_disk(&self, machine: &Machine) -> Result<()> {
        self.require_complete_filesystem()?;
        let name = &machine.name;
        if self
            .layout
            .machine_dir(name)
            .join("launch-incomplete")
            .exists()
        {
            bail!(
                "machine {name} has an incomplete launch; run machine reconcile after stopping all writers"
            );
        }
        self.require_quiescent_disk(machine)
    }

    pub(super) fn require_quiescent_disk(&self, machine: &Machine) -> Result<()> {
        let name = &machine.name;
        if !self.sys.matching_processes(&self.marker(name))?.is_empty() {
            bail!("machine {name} still has a VMM writer");
        }
        self.ensure_jail_idle(name)?;
        let device = self.device(&self.machine_dataset(name));
        let mountpoint = self.layout.mount_point(name);
        for args in [
            vec![
                "--noheadings",
                "--output",
                "TARGET",
                "--source",
                path_str(&device)?,
            ],
            vec![
                "--noheadings",
                "--output",
                "TARGET",
                "--mountpoint",
                path_str(&mountpoint)?,
            ],
        ] {
            let out = self.sys.run("findmnt", &args)?;
            if out.code != 0 && out.code != 1 {
                bail!(
                    "cannot establish mount ownership for {name}: {}",
                    out.stderr.trim()
                );
            }
            if !out.stdout.trim().is_empty() {
                bail!("machine {name} disk remains mounted; reconciliation required");
            }
        }
        Ok(())
    }

    /// Explicitly resolve interrupted launch intent, never terminate or adopt a
    /// live writer. The global host lock fences every supported lifecycle path.
    pub fn reconcile_launch(&self, name: &str) -> Result<Machine> {
        let _lock = self.lock()?;
        let machine = self.load(name)?;
        self.reconcile_launch_locked(machine)
    }

    /// The caller holds the host lock. Reuse the same proof for an explicit
    /// reconcile and for stopping a machine whose launch was interrupted.
    pub(super) fn reconcile_launch_locked(&self, mut machine: Machine) -> Result<Machine> {
        let name = &machine.name;
        let marker = self.layout.machine_dir(name).join("launch-incomplete");
        let metadata = fs::symlink_metadata(&marker)?;
        if !metadata.is_file() || metadata.file_type().is_symlink() {
            bail!("invalid interrupted launch marker for {name}");
        }
        self.require_complete_filesystem()?;
        self.require_quiescent_disk(&machine)?;
        self.tap_down(machine.slot)?;
        self.ensure_tap_absent(machine.slot)?;
        self.cleanup_jail(name)?;
        self.require_quiescent_disk(&machine)?;
        machine.power = Power::Stopped {
            last_stop: Some(StopKind::Crashed),
        };
        self.save(&machine)?;
        fs::remove_file(&marker)?;
        File::open(self.layout.machine_dir(name))?.sync_all()?;
        Ok(machine)
    }

    pub(super) fn require_complete_growth(&self, name: &str) -> Result<()> {
        if self
            .layout
            .machine_dir(name)
            .join("growth-incomplete")
            .exists()
        {
            bail!(
                "machine {name} has incomplete disk growth; resize to the actual volume size to repair its filesystem before starting or cloning"
            );
        }
        Ok(())
    }

    pub(super) fn grow_disk(&self, dataset: &str, gib: u32) -> Result<()> {
        self.require_filesystem_ready()?;
        let actual = self.actual_disk_gib(dataset)?;
        if gib < actual {
            bail!("disk can only grow: actual volume is {actual} GiB, asked for {gib} GiB");
        }
        let machine_prefix = format!("{}/machines/", self.cfg.pool);
        let marker = dataset
            .strip_prefix(&machine_prefix)
            .map(|name| self.layout.machine_dir(name).join("growth-incomplete"));
        if let Some(path) = &marker {
            replace_file(path, "disk growth incomplete\n", 0o600)?;
        }
        if gib > actual {
            self.sh("zfs", &["set", &format!("volsize={gib}G"), dataset])?;
        }
        let dev = self.device(dataset);
        self.sys.wait_for_path(&dev, DEVICE_TIMEOUT)?;
        self.fill_filesystem(path_str(&dev)?)?;
        if let Some(path) = marker {
            fs::remove_file(&path)?;
            File::open(path.parent().unwrap())?.sync_all()?;
        }
        Ok(())
    }

    /// Check the ext4 filesystem on `dev_s`, then grow it to the device size.
    pub(super) fn fill_filesystem(&self, dev_s: &str) -> Result<()> {
        self.apply_filesystem(
            std::path::Path::new(dev_s),
            crate::filesystem::Operation::Grow {},
            &self.layout.mount_point("grow-fixture"),
        )?;
        Ok(())
    }
}
