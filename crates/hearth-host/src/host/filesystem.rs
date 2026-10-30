//! Durable ownership of the separate-kernel filesystem helper.
use super::{Host, path_str, replace_file};
use crate::filesystem::{
    Identity, MAX_REQUEST_BYTES, Operation, Reply, Request, VERSION, valid_token,
};
use crate::model::Machine;
use crate::sys::Sys;
use crate::{Error, Result, bail};
use serde::{Deserialize, Serialize};
use std::fs::{self, DirBuilder, File};
use std::io::Read;
use std::os::unix::fs::DirBuilderExt;
use std::path::Path;

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Intent {
    version: u32,
    token: String,
    boot_id: String,
    device: std::path::PathBuf,
    workspace: std::path::PathBuf,
    action: String,
}

impl<S: Sys> Host<S> {
    pub(super) fn require_complete_filesystem(&self) -> Result<()> {
        match fs::symlink_metadata(self.layout.filesystem_incomplete()) {
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(e) => Err(e.into()),
            Ok(_) => bail!(
                "filesystem helper ownership incomplete; preserve disk and evidence, reboot then run filesystem reconcile"
            ),
        }
    }

    pub(super) fn require_filesystem_ready(&self) -> Result<()> {
        self.require_complete_filesystem()?;
        self.sys.validate_filesystem(self.filesystem.as_ref())
    }

    /// Clear only helper ownership after a real host reboot. Operation-specific
    /// account/growth markers and failed scratch evidence are retained.
    pub fn reconcile_filesystem(&self) -> Result<()> {
        let _lock = self.lock()?;
        let marker = self.layout.filesystem_incomplete();
        let metadata = fs::symlink_metadata(&marker)?;
        if !metadata.is_file() || metadata.len() > 8192 {
            bail!("invalid filesystem intent");
        }
        let mut bytes = Vec::new();
        File::open(&marker)?.take(8193).read_to_end(&mut bytes)?;
        let intent: Intent =
            serde_json::from_slice(&bytes).map_err(|_| Error::msg("invalid filesystem intent"))?;
        if intent.version != VERSION || !valid_token(&intent.token) || intent.boot_id.is_empty() {
            bail!("invalid filesystem intent");
        }
        let boot = self.sys.boot_id()?;
        if boot.is_empty() || boot == intent.boot_id {
            bail!(
                "filesystem helper absence is unproven in this boot; reboot before reconciliation"
            );
        }
        fs::remove_file(marker)?;
        File::open(self.layout.root())?.sync_all()?;
        Ok(())
    }

    pub(super) fn apply_filesystem(
        &self,
        device: &Path,
        operation: Operation,
        fixture_root: &Path,
    ) -> Result<Reply> {
        self.require_filesystem_ready()?;
        let request = Request {
            version: VERSION,
            token: self.sys.random_hex(16)?,
            device: device.into(),
            operation,
        };
        request.validate()?;
        if serde_json::to_vec(&request)?.len() > MAX_REQUEST_BYTES {
            bail!("filesystem request exceeds limit");
        }
        let boot_id = self.sys.boot_id()?;
        if boot_id.is_empty() || boot_id.len() > 128 {
            bail!("invalid host boot identity");
        }
        fs::create_dir_all(self.layout.tmp_dir())?;
        let workspace = self
            .layout
            .tmp_dir()
            .join(format!("filesystem-{}", request.token));
        DirBuilder::new().mode(0o700).create(&workspace)?;
        let intent = Intent {
            version: VERSION,
            token: request.token.clone(),
            boot_id,
            device: device.into(),
            workspace: workspace.clone(),
            action: request.action().into(),
        };
        replace_file(
            &self.layout.filesystem_incomplete(),
            &serde_json::to_string(&intent)?,
            0o600,
        )?;
        // No error path clears ownership or traverses scratch. The unit may
        // still hold the block device even if its client has disappeared.
        let reply = self.sys.reconcile_filesystem(
            self.filesystem.as_ref(),
            &request,
            &workspace,
            fixture_root,
        )?;
        request.validate_reply(&reply)?;
        fs::remove_file(self.layout.filesystem_incomplete())?;
        File::open(self.layout.root())?.sync_all()?;
        fs::remove_dir_all(&workspace)?;
        Ok(reply)
    }

    /// Give a new disk its identity without touching the disk: the host key
    /// is pinned in `known_hosts` now, and the identity is written by the first
    /// start's appliance session, with the accounts ([`Self::pending_identity`]).
    pub(super) fn stage_identity(&self, machine: &Machine) -> Result<()> {
        self.require_idle_disk(machine)?;
        // Fail now, not at the first start, when the disk or helper is unusable.
        self.require_filesystem_ready()?;
        let dev = self.device(&self.machine_dataset(&machine.name));
        self.sys.wait_for_path(&dev, super::DEVICE_TIMEOUT)?;
        fs::create_dir_all(self.layout.tmp_dir())?;
        let keys = self
            .layout
            .tmp_dir()
            .join(format!("host-key-{}", self.sys.random_hex(16)?));
        DirBuilder::new().mode(0o700).create(&keys)?;
        let key = keys.join("ed25519");
        self.sh(
            "ssh-keygen",
            &[
                "-q",
                "-t",
                "ed25519",
                "-N",
                "",
                "-C",
                "hearth-host",
                "-f",
                path_str(&key)?,
            ],
        )?;
        let private_key = fs::read_to_string(&key)?;
        let public_key = fs::read_to_string(keys.join("ed25519.pub"))?;
        let public_key = public_key.trim().to_owned();
        let fields: Vec<_> = public_key.split_whitespace().collect();
        if fields.len() < 2 || fields[0] != "ssh-ed25519" {
            bail!("generated host key malformed");
        }
        let known = format!("{} {} {}\n", machine.slot.guest_ip(), fields[0], fields[1]);
        let pending = PendingIdentity {
            version: VERSION,
            machine_id: self.sys.random_hex(16)?,
            private_key,
            public_key,
        };
        replace_file(
            &self.layout.identity_pending(&machine.name),
            &serde_json::to_string(&pending)?,
            0o600,
        )?;
        replace_file(&self.layout.known_hosts(&machine.name), &known, 0o600)?;
        fs::remove_dir_all(keys)?;
        Ok(())
    }

    /// The identity `machine`'s disk still needs, if it has never been written.
    pub(super) fn pending_identity(&self, machine: &Machine) -> Result<Option<Identity>> {
        let path = self.layout.identity_pending(&machine.name);
        let metadata = match fs::symlink_metadata(&path) {
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(e) => return Err(e.into()),
            Ok(metadata) => metadata,
        };
        if !metadata.is_file() || metadata.len() > 32 * 1024 {
            bail!("invalid pending identity for {}", machine.name);
        }
        let mut bytes = Vec::new();
        File::open(&path)?
            .take(32 * 1024 + 1)
            .read_to_end(&mut bytes)?;
        let pending: PendingIdentity = serde_json::from_slice(&bytes)
            .map_err(|_| Error::msg(format!("invalid pending identity for {}", machine.name)))?;
        if pending.version != VERSION {
            bail!("invalid pending identity for {}", machine.name);
        }
        Ok(Some(Identity {
            machine: machine.clone(),
            os: crate::host::accounts::GuestOs::from_image(&self.load_image(&machine.image)?.os),
            operator: self.operator_public_key()?,
            machine_id: pending.machine_id,
            private_key: pending.private_key,
            public_key: pending.public_key,
        }))
    }

    /// The identity is on the disk: forget the copy, durably.
    pub(super) fn identity_written(&self, name: &str) -> Result<()> {
        fs::remove_file(self.layout.identity_pending(name))?;
        File::open(self.layout.machine_dir(name))?.sync_all()?;
        Ok(())
    }

    /// Write a pending identity now, alone (a checkpoint of a never-started
    /// machine must not keep a disk without one).
    pub(super) fn write_pending_identity(&self, machine: &Machine) -> Result<()> {
        let Some(identity) = self.pending_identity(machine)? else {
            return Ok(());
        };
        self.require_idle_disk(machine)?;
        let dev = self.device(&self.machine_dataset(&machine.name));
        self.sys.wait_for_path(&dev, super::DEVICE_TIMEOUT)?;
        self.apply_filesystem(
            &dev,
            Operation::Personalize(identity),
            &self.layout.mount_point(&machine.name),
        )?;
        self.identity_written(&machine.name)
    }
}

/// What [`Host::stage_identity`] keeps until the first start. No Debug: it
/// holds the guest's private host key, as the disk itself will.
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct PendingIdentity {
    version: u32,
    machine_id: String,
    private_key: String,
    public_key: String,
}
