//! Stage only owned jail resources; retain uncertain state for reconciliation.

use std::fs::{self, File};
use std::os::unix::fs::PermissionsExt;
use std::path::Path;

use super::{Host, replace_file};
use crate::firecracker;
use crate::jail::{JailConfig, JailedLaunch, LaunchMode};
use crate::model::{Image, Machine};
use crate::store::write_json_atomic;
use crate::sys::Sys;
use crate::{Error, Result, bail};

impl<S: Sys> Host<S> {
    pub(super) fn validate_launch(&self) -> Result<Option<JailConfig>> {
        match &self.launch {
            LaunchMode::UnsafeDirectDevelopment => Ok(None),
            LaunchMode::Jailed(config) => {
                config.validate(&self.cfg.firecracker)?;
                self.sys.validate_jailer(config, &self.cfg.firecracker)?;
                Ok(Some(config.clone()))
            }
        }
    }

    pub(super) fn prepare_jail(
        &self,
        machine: &Machine,
        image: &Image,
        config: &JailConfig,
    ) -> Result<JailedLaunch> {
        let name = &machine.name;
        self.cleanup_jail(name)?;
        self.sys
            .jail_quiescent(config, &self.cfg.firecracker, name)?;
        let entry = config.entry(&self.cfg.firecracker, name)?;
        let parent = entry.parent().unwrap();
        fs::create_dir_all(parent)?;
        fs::set_permissions(parent, fs::Permissions::from_mode(0o700))?;
        fs::create_dir(&entry)?;
        fs::set_permissions(&entry, fs::Permissions::from_mode(0o700))?;
        replace_file(&entry.join(".hearth-owned"), &ownership(name), 0o600)?;
        let root = entry.join("root");
        fs::create_dir(&root)?;
        fs::set_permissions(&root, fs::Permissions::from_mode(0o755))?;
        let kernel = root.join("kernel");
        fs::copy(&image.kernel_path, &kernel)?;
        fs::set_permissions(&kernel, fs::Permissions::from_mode(0o444))?;
        File::open(&kernel)?.sync_all()?;
        // The vsock socket sits next to the API socket, inside the jail root.
        let vm = firecracker::vm_config(
            machine,
            Path::new("/kernel"),
            Path::new("/rootfs"),
            &self.layout.vsock_socket(name),
            self.discard,
            self.guest_egress(),
            self.block_cache,
        );
        write_json_atomic(&root.join("vm.json"), &vm)?;
        fs::set_permissions(root.join("vm.json"), fs::Permissions::from_mode(0o444))?;
        let (uid, gid) = config.identity(machine.slot)?;
        self.sys.stage_block_device(
            &self.device(&self.machine_dataset(name)),
            &root.join("rootfs"),
            uid,
            gid,
        )?;
        let api = self.layout.api_socket(name);
        let relative = api
            .strip_prefix("/")
            .map_err(|_| Error::msg("jailed machine state root must be absolute"))?;
        let api_dir = root.join(relative).parent().unwrap().to_path_buf();
        fs::create_dir_all(&api_dir)?;
        // A private caller umask must not block the jailed UID from reaching
        // its API directory. Keep traversal changes inside the empty chroot;
        // the jail entry and the API leaf retain their existing access policy.
        for parent in api_dir
            .ancestors()
            .skip(1)
            .take_while(|path| path.starts_with(&root))
        {
            fs::set_permissions(parent, fs::Permissions::from_mode(0o755))?;
        }
        self.sys.chown(&api_dir, uid, gid)?;
        File::open(&root)?.sync_all()?;
        File::open(&entry)?.sync_all()?;
        Ok(JailedLaunch {
            jail: config.clone(),
            firecracker: self.cfg.firecracker.clone(),
            id: name.clone(),
            uid,
            gid,
            memory_bytes: (u64::from(machine.mem_mib) + u64::from(config.memory_overhead_mib))
                << 20,
            api_socket: api,
        })
    }

    pub(super) fn ensure_jail_idle(&self, name: &str) -> Result<()> {
        if let LaunchMode::Jailed(config) = &self.launch {
            config.validate(&self.cfg.firecracker)?;
            self.sys
                .jail_quiescent(config, &self.cfg.firecracker, name)?;
        }
        Ok(())
    }

    pub(super) fn cleanup_jail(&self, name: &str) -> Result<()> {
        let LaunchMode::Jailed(config) = &self.launch else {
            return Ok(());
        };
        let entry = config.entry(&self.cfg.firecracker, name)?;
        match fs::symlink_metadata(&entry) {
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(()),
            Err(err) => return Err(err.into()),
            Ok(meta) if !meta.is_dir() || meta.file_type().is_symlink() => {
                bail!("refusing unowned jail path {}", entry.display())
            }
            Ok(_) => {}
        }
        config.validate(&self.cfg.firecracker)?;
        self.sys
            .jail_quiescent(config, &self.cfg.firecracker, name)?;
        let marker = entry.join(".hearth-owned");
        let meta = fs::symlink_metadata(&marker)?;
        if !meta.is_file()
            || meta.file_type().is_symlink()
            || fs::read_to_string(&marker)? != ownership(name)
        {
            bail!("refusing to remove unowned jail {}", entry.display());
        }
        self.sys.cleanup_jail_cgroup(config, name)?;
        fs::remove_dir_all(&entry)?;
        File::open(entry.parent().unwrap())?.sync_all()?;
        Ok(())
    }
}

fn ownership(name: &str) -> String {
    format!("hearth-jail-v1\nmachine={name}\n")
}
