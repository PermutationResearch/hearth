//! Explicit operator configuration for Firecracker's same-version jailer.

use std::path::{Component, Path, PathBuf};

use crate::net::Slot;
use crate::{Result, bail};

#[derive(Clone, Debug)]
pub struct JailConfig {
    pub jailer: PathBuf,
    pub base: PathBuf,
    /// Reserved host UID/GID ranges; each VM uses base + network slot.
    pub uid_base: u32,
    pub gid_base: u32,
    /// Existing, delegated cgroup-v2 parent with memory and pids enabled.
    pub cgroup_parent: String,
    /// Operator limits, pending platform-specific capacity qualification.
    pub memory_overhead_mib: u32,
    pub pids_max: u32,
}

impl JailConfig {
    pub fn unconfigured(base: PathBuf) -> Self {
        Self {
            jailer: "/usr/bin/jailer".into(),
            base,
            uid_base: 0,
            gid_base: 0,
            cgroup_parent: "hearth".into(),
            memory_overhead_mib: 256,
            pids_max: 128,
        }
    }

    pub fn validate(&self, firecracker: &Path) -> Result<()> {
        for (what, path) in [
            ("jailer", self.jailer.as_path()),
            ("Firecracker", firecracker),
            ("jail base", self.base.as_path()),
        ] {
            if !clean_absolute(path) || path == Path::new("/") {
                bail!("{what} must be an absolute path without traversal");
            }
        }
        if self.uid_base < 65_536 || self.gid_base < 65_536 {
            bail!(
                "jailed launch requires reserved --jail-uid-base and --jail-gid-base of at least 65536; no unjailed fallback is allowed"
            );
        }
        self.identity(Slot::try_from(crate::net::MAX_SLOT)?)?;
        let parent = Path::new(&self.cgroup_parent);
        if self.cgroup_parent.is_empty()
            || parent.is_absolute()
            || !parent
                .components()
                .all(|c| matches!(c, Component::Normal(_)))
        {
            bail!("jail cgroup parent must be a nonempty relative path without traversal");
        }
        if self.memory_overhead_mib == 0
            || self.memory_overhead_mib > 65_536
            || self.pids_max == 0
            || self.pids_max > 65_536
        {
            bail!("jail overhead and pids limits must be positive and at most 65536");
        }
        Ok(())
    }

    pub fn identity(&self, slot: Slot) -> Result<(u32, u32)> {
        let uid = self.uid_base.checked_add(u32::from(slot.get()));
        let gid = self.gid_base.checked_add(u32::from(slot.get()));
        match (uid, gid) {
            (Some(uid), Some(gid))
                if uid != 0 && gid != 0 && uid != u32::MAX && gid != u32::MAX =>
            {
                Ok((uid, gid))
            }
            _ => bail!("jail UID/GID range overflows or includes root"),
        }
    }

    pub fn entry(&self, firecracker: &Path, id: &str) -> Result<PathBuf> {
        crate::names::validate("jail", id)?;
        let Some(binary) = firecracker.file_name() else {
            bail!("Firecracker path has no filename");
        };
        Ok(self.base.join(binary).join(id))
    }

    pub fn cgroup(&self, id: &str) -> Result<PathBuf> {
        crate::names::validate("jail", id)?;
        Ok(Path::new("/sys/fs/cgroup")
            .join(&self.cgroup_parent)
            .join(id))
    }
}

pub fn clean_absolute(path: &Path) -> bool {
    path.is_absolute()
        && path
            .components()
            .all(|c| matches!(c, Component::RootDir | Component::Normal(_)))
}

#[derive(Clone, Debug)]
pub enum LaunchMode {
    Jailed(JailConfig),
    /// Explicitly unsafe development seam. Never selected as a fallback.
    UnsafeDirectDevelopment,
}

#[derive(Clone, Debug)]
pub struct JailedLaunch {
    pub jail: JailConfig,
    pub firecracker: PathBuf,
    pub id: String,
    pub uid: u32,
    pub gid: u32,
    pub memory_bytes: u64,
    /// The unique original absolute path is also valid *inside* the jail.
    /// Keeping it in argv preserves process ownership across jailer -> exec.
    pub api_socket: PathBuf,
}

impl JailedLaunch {
    pub fn argv(&self) -> Vec<String> {
        vec![
            "--id".into(),
            self.id.clone(),
            "--exec-file".into(),
            self.firecracker.display().to_string(),
            "--uid".into(),
            self.uid.to_string(),
            "--gid".into(),
            self.gid.to_string(),
            "--chroot-base-dir".into(),
            self.jail.base.display().to_string(),
            "--cgroup-version".into(),
            "2".into(),
            "--parent-cgroup".into(),
            self.jail.cgroup_parent.clone(),
            "--cgroup".into(),
            format!("memory.max={}", self.memory_bytes),
            "--cgroup".into(),
            "memory.swap.max=0".into(),
            "--cgroup".into(),
            format!("pids.max={}", self.jail.pids_max),
            "--".into(),
            "--api-sock".into(),
            self.api_socket.display().to_string(),
            "--config-file".into(),
            "/vm.json".into(),
        ]
    }
}
