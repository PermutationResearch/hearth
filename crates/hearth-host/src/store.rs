use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};

use serde::Serialize;
use serde::de::DeserializeOwned;

use crate::Result;

/// Where everything lives under the state root (default `/var/lib/hearth`).
#[derive(Clone, Debug)]
pub struct Layout {
    root: PathBuf,
}

impl Layout {
    pub fn new(root: impl Into<PathBuf>) -> Self {
        Layout { root: root.into() }
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    pub fn lock_file(&self) -> PathBuf {
        self.root.join(".lock")
    }

    pub fn images_dir(&self) -> PathBuf {
        self.root.join("images")
    }

    pub fn image_json(&self, name: &str) -> PathBuf {
        self.images_dir().join(format!("{name}.json"))
    }

    /// The kernel an import copies for image `name`, named after the import
    /// so an interrupted attempt's file is known to be its own. Images
    /// imported earlier keep the `<name>.vmlinux` their records name.
    pub fn image_kernel(&self, name: &str, import: &str) -> PathBuf {
        self.images_dir().join(format!("{name}.{import}.vmlinux"))
    }

    /// Imports in progress, or interrupted: one record each, by import token.
    pub fn imports_dir(&self) -> PathBuf {
        self.root.join("imports")
    }

    pub fn import_attempt(&self, import: &str) -> PathBuf {
        self.imports_dir().join(format!("{import}.json"))
    }

    pub fn receipts_dir(&self) -> PathBuf {
        self.root.join("receipts")
    }

    pub fn receipt(&self, artifact: &str) -> PathBuf {
        self.receipts_dir().join(format!("{artifact}.json"))
    }

    /// The host's own copies of staged artifacts, one directory each.
    pub fn staging_dir(&self) -> PathBuf {
        self.root.join("staging")
    }

    pub fn staged(&self, artifact: &str) -> PathBuf {
        self.staging_dir().join(artifact)
    }

    pub fn machines_dir(&self) -> PathBuf {
        self.root.join("machines")
    }

    pub fn machine_dir(&self, name: &str) -> PathBuf {
        self.machines_dir().join(name)
    }

    pub fn machine_json(&self, name: &str) -> PathBuf {
        self.machine_dir(name).join("machine.json")
    }

    pub fn accounts_incomplete(&self, name: &str) -> PathBuf {
        self.machine_dir(name).join("accounts-incomplete")
    }

    /// The identity a machine's disk still needs (private host key included):
    /// written at create or clone, applied with the first start's accounts.
    pub fn identity_pending(&self, name: &str) -> PathBuf {
        self.machine_dir(name).join("identity-pending")
    }

    pub fn vm_config(&self, name: &str) -> PathBuf {
        self.machine_dir(name).join("vm.json")
    }

    pub fn serial_log(&self, name: &str) -> PathBuf {
        self.machine_dir(name).join("serial.log")
    }

    pub fn api_socket(&self, name: &str) -> PathBuf {
        self.machine_dir(name).join("api.sock")
    }

    /// The guest's vsock channel (in a jail: this path inside its root).
    pub fn vsock_socket(&self, name: &str) -> PathBuf {
        self.machine_dir(name).join("vsock.sock")
    }

    pub fn known_hosts(&self, name: &str) -> PathBuf {
        self.machine_dir(name).join("known_hosts")
    }

    pub fn mount_point(&self, name: &str) -> PathBuf {
        self.root.join("mnt").join(name)
    }

    pub fn tmp_dir(&self) -> PathBuf {
        self.root.join("tmp")
    }

    pub fn filesystem_incomplete(&self) -> PathBuf {
        self.root.join("filesystem-incomplete.json")
    }

    pub fn operator_key(&self) -> PathBuf {
        self.root.join("keys").join("operator_ed25519")
    }
}

/// Write to a sibling temp file, fsync, then rename, so a crash leaves either
/// the old record or the new one and never a torn file.
pub fn write_json_atomic(path: &Path, value: &impl Serialize) -> Result<()> {
    let dir = path.parent().expect("record paths always have a parent");
    fs::create_dir_all(dir)?;
    let tmp = dir.join(format!(
        ".{}.tmp",
        path.file_name().unwrap_or_default().to_string_lossy()
    ));
    let mut file = fs::File::create(&tmp)?;
    file.write_all(&serde_json::to_vec_pretty(value)?)?;
    file.write_all(b"\n")?;
    file.sync_all()?;
    fs::rename(&tmp, path)?;
    fs::File::open(dir)?.sync_all()?;
    Ok(())
}

pub fn read_json<T: DeserializeOwned>(path: &Path) -> Result<T> {
    Ok(serde_json::from_slice(&fs::read(path)?)?)
}
