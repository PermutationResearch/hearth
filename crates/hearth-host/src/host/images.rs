//! Importing an image: a root filesystem in a ZFS volume with the `@base`
//! snapshot machines clone from, its kernel, and its record. An operator
//! imports from paths (`image_import`); a build's output is staged into the
//! host's own copy first and materialized from there (`stage_image`,
//! `materialize`), with a receipt.
//!
//! Every import is an attempt with its own token, recorded under `imports/`
//! before it creates anything. What it creates is marked as its own: the
//! dataset is created tagged `hearth:import=<token>`, and the kernel file has
//! the token in its name. The image record is the commit point.
//! - A failed attempt removes what it made and nothing else.
//! - An interrupted one (the process died) stays recorded, and holds its
//!   image name, until `recover_import` finishes it (its record was written)
//!   or rolls it back (anything less).
//! - While the filesystem helper's ownership is uncertain, nothing is
//!   removed: the attempt is kept for recovery after reconciliation.

use std::fs::{self, DirBuilder, File, OpenOptions};
use std::io::{self, Read, Write};
use std::os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt, PermissionsExt};
use std::path::Path;

use serde::{Deserialize, Serialize};

use super::{DEVICE_TIMEOUT, Host, MAX_DISK_GIB, RootfsSource, check_range, now_unix, path_str};
use crate::artifact::{self, MANIFEST, MAX_KERNEL_BYTES, MAX_MANIFEST_BYTES, Manifest, Receipt};
use crate::filesystem::Operation;
use crate::model::Image;
use crate::names;
use crate::store::{read_json, write_json_atomic};
use crate::sys::Sys;
use crate::{Error, Result, bail};

/// The ZFS user property an import tags the dataset it creates with.
pub const IMPORT_PROPERTY: &str = "hearth:import";
const ATTEMPT_VERSION: u32 = 1;

/// An import, recorded before it creates anything and removed once it is
/// finished or rolled back.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ImportAttempt {
    pub version: u32,
    pub token: String,
    /// The record it commits; its kernel path carries the token.
    pub image: Image,
    pub dataset: String,
    /// For a staged artifact, the receipt written once the image is
    /// committed.
    pub receipt: Option<Receipt>,
}

/// What recovering an interrupted import did.
#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(rename_all = "snake_case", tag = "outcome")]
pub enum Recovery {
    /// Its record had been written: the image stands, and its receipt (if
    /// any) is written.
    Finished { image: Image },
    /// It had not committed: what it made is removed.
    RolledBack,
}

impl<S: Sys> Host<S> {
    /// Turn a root filesystem into a sparse ext4 zvol with a `@base` snapshot
    /// that machines clone from. Every machine gets its own SSH host keys at
    /// create time, so baked-in ones are never used.
    pub fn image_import(
        &self,
        name: &str,
        os: &str,
        kernel: &Path,
        source: &RootfsSource,
        size_gib: u32,
    ) -> Result<Image> {
        names::validate("image", name)?;
        check_range("image size (GiB)", size_gib, 1, MAX_DISK_GIB)?;
        let _lock = self.lock()?;
        self.require_filesystem_ready()?;
        self.require_image_name_free(name)?;
        let attempt = self.begin_import(name, os, size_gib, None, |_, _| None)?;
        self.run_import(&attempt, kernel, source)
    }

    /// Copy an artifact directory (`manifest.json` and the two files it
    /// names) into this host's staging, where only the host can change it,
    /// and return its artifact id. Payloads must be regular files; nothing is
    /// checked against the manifest until `materialize`.
    pub fn stage_image(&self, dir: &Path) -> Result<String> {
        let bytes = read_regular(&dir.join(MANIFEST), MAX_MANIFEST_BYTES)?;
        let manifest = Manifest::parse(&bytes)?;
        let staging = self.layout.staging_dir();
        DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(&staging)?;
        fs::set_permissions(&staging, fs::Permissions::from_mode(0o700))?;
        let id = self.sys.random_hex(16)?;
        artifact::validate_id("artifact id", &id)?;
        let target = self.layout.staged(&id);
        DirBuilder::new().mode(0o700).create(&target)?;
        let copied = (|| -> Result<()> {
            write_new(&target.join(MANIFEST), &bytes)?;
            copy_regular(
                &dir.join(&manifest.rootfs.file),
                &target.join(&manifest.rootfs.file),
                u64::from(manifest.image.size_gib) << 30,
            )?;
            copy_regular(
                &dir.join(&manifest.kernel.file),
                &target.join(&manifest.kernel.file),
                MAX_KERNEL_BYTES,
            )?;
            File::open(&target)?.sync_all()?;
            File::open(&staging)?.sync_all()?;
            Ok(())
        })();
        if let Err(err) = copied {
            let _ = fs::remove_dir_all(&target);
            return Err(err);
        }
        Ok(id)
    }

    /// Import staged artifact `id`, whose manifest must have SHA-256
    /// `manifest_sha256`, and return its receipt. Its payloads must match
    /// the manifest's digests and headers, for this host's system, before
    /// anything is created. Asking again returns the same receipt.
    pub fn materialize(&self, id: &str, manifest_sha256: &str) -> Result<Receipt> {
        artifact::validate_id("artifact id", id)?;
        artifact::validate_digest("manifest", manifest_sha256)?;
        let _lock = self.lock()?;
        // An interrupted import of it is finished or rolled back first.
        for attempt in self.import_attempts()? {
            if attempt.receipt.as_ref().is_some_and(|r| r.artifact == id) {
                self.recover_locked(&attempt)?;
            }
        }
        if let Some(receipt) = self.stored_receipt(id, manifest_sha256)? {
            return Ok(receipt);
        }
        self.require_filesystem_ready()?;
        let staged = self.layout.staged(id);
        let bytes = match read_regular(&staged.join(MANIFEST), MAX_MANIFEST_BYTES) {
            Err(_) if !staged.exists() => bail!("artifact {id} is not staged"),
            other => other?,
        };
        if artifact::sha256_bytes(&bytes) != manifest_sha256 {
            bail!(
                "the staged manifest of artifact {id} is not the one expected ({manifest_sha256})"
            );
        }
        let manifest = Manifest::parse(&bytes)?;
        let system = self.sys.system();
        if manifest.system != system {
            bail!(
                "artifact {id} is built for {}; this host runs {system} guests",
                manifest.system
            );
        }
        let rootfs = staged.join(&manifest.rootfs.file);
        let kernel = staged.join(&manifest.kernel.file);
        check_rootfs(&rootfs, &manifest)?;
        check_kernel(&kernel, &manifest)?;
        let spec = &manifest.image;
        self.require_image_name_free(&spec.name)?;
        let attempt = self.begin_import(
            &spec.name,
            &spec.os,
            spec.size_gib,
            Some(id),
            |token, image| {
                Some(Receipt {
                    version: artifact::VERSION,
                    artifact: id.into(),
                    manifest_sha256: manifest_sha256.into(),
                    import: token.into(),
                    image: image.clone(),
                    dataset: self.image_dataset(&spec.name),
                    system: system.clone(),
                    rootfs: manifest.rootfs.clone(),
                    kernel: manifest.kernel.clone(),
                    provenance: manifest.provenance.clone(),
                })
            },
        )?;
        let source = match manifest.rootfs.format {
            artifact::RootfsFormat::Ext4 => RootfsSource::Ext4(rootfs),
            artifact::RootfsFormat::Squashfs => RootfsSource::Squashfs(rootfs),
        };
        self.run_import(&attempt, &kernel, &source)?;
        attempt
            .receipt
            .ok_or_else(|| Error::msg("a staged import has no receipt"))
    }

    /// The receipt of materialized artifact `id`.
    pub fn receipt(&self, id: &str) -> Result<Receipt> {
        artifact::validate_id("artifact id", id)?;
        let path = self.layout.receipt(id);
        if !path.exists() {
            bail!("artifact {id} has not been materialized here");
        }
        read_json(&path)
    }

    /// Remove a staged artifact that is not being imported.
    pub fn unstage(&self, id: &str) -> Result<()> {
        artifact::validate_id("artifact id", id)?;
        let _lock = self.lock()?;
        if let Some(attempt) = self
            .import_attempts()?
            .into_iter()
            .find(|a| a.receipt.as_ref().is_some_and(|r| r.artifact == id))
        {
            bail!(
                "artifact {id} has an interrupted import ({}); run `hearth-host image recover {}` first",
                attempt.token,
                attempt.token
            );
        }
        match fs::remove_dir_all(self.layout.staged(id)) {
            Err(err) if err.kind() == io::ErrorKind::NotFound => {
                bail!("artifact {id} is not staged")
            }
            other => Ok(other?),
        }
    }

    /// Imports that were interrupted (none run while this host is locked).
    pub fn import_attempts(&self) -> Result<Vec<ImportAttempt>> {
        let mut attempts = Vec::new();
        let dir = self.layout.imports_dir();
        let entries = match fs::read_dir(&dir) {
            Ok(entries) => entries,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(attempts),
            Err(error) => return Err(Error::msg(format!("read {}: {error}", dir.display()))),
        };
        for entry in entries {
            let path = entry?.path();
            let name = path.file_name().unwrap_or_default().to_string_lossy();
            if !name.starts_with('.') && name.ends_with(".json") {
                attempts.push(read_json(&path)?);
            }
        }
        attempts.sort_by(|a: &ImportAttempt, b| a.token.cmp(&b.token));
        Ok(attempts)
    }

    /// Finish an interrupted import whose record was written, or remove what
    /// it made.
    pub fn recover_import(&self, token: &str) -> Result<Recovery> {
        artifact::validate_id("import", token)?;
        let _lock = self.lock()?;
        let path = self.layout.import_attempt(token);
        if !path.exists() {
            bail!("no interrupted import {token}");
        }
        self.recover_locked(&read_json(&path)?)
    }

    fn recover_locked(&self, attempt: &ImportAttempt) -> Result<Recovery> {
        self.require_complete_filesystem()?;
        if self.committed(attempt)? {
            self.finish_import(attempt)?;
            return Ok(Recovery::Finished {
                image: attempt.image.clone(),
            });
        }
        self.release_import(attempt)?;
        Ok(Recovery::RolledBack)
    }

    /// A name is free when no image, interrupted import or dataset has it.
    fn require_image_name_free(&self, name: &str) -> Result<()> {
        if self.layout.image_json(name).exists() {
            bail!("image {name} already exists");
        }
        if let Some(attempt) = self
            .import_attempts()?
            .into_iter()
            .find(|a| a.image.name == name)
        {
            bail!(
                "image name {name} is held by an interrupted import; run `hearth-host image recover {}` first",
                attempt.token
            );
        }
        let dataset = self.image_dataset(name);
        if self.dataset_exists(&dataset)? {
            bail!(
                "zfs dataset {dataset} already exists but has no image record; remove it or pick another name"
            );
        }
        Ok(())
    }

    /// Record a new attempt; `receipt` makes its receipt from its token and
    /// the record it will commit, which names `artifact` when it has one.
    fn begin_import(
        &self,
        name: &str,
        os: &str,
        size_gib: u32,
        artifact: Option<&str>,
        receipt: impl FnOnce(&str, &Image) -> Option<Receipt>,
    ) -> Result<ImportAttempt> {
        let token = self.sys.random_hex(16)?;
        artifact::validate_id("import", &token)?;
        let image = Image {
            name: name.to_string(),
            os: os.to_string(),
            kernel_path: self.layout.image_kernel(name, &token),
            size_gib,
            created_at_unix: now_unix(),
            artifact: artifact.map(str::to_string),
        };
        let attempt = ImportAttempt {
            version: ATTEMPT_VERSION,
            receipt: receipt(&token, &image),
            dataset: self.image_dataset(name),
            image,
            token,
        };
        write_json_atomic(&self.layout.import_attempt(&attempt.token), &attempt)?;
        self.sys.checkpoint("import-recorded");
        Ok(attempt)
    }

    fn run_import(
        &self,
        attempt: &ImportAttempt,
        kernel: &Path,
        source: &RootfsSource,
    ) -> Result<Image> {
        if let Err(err) = self.import_steps(attempt, kernel, source) {
            return Err(self.roll_back_import(attempt, err));
        }
        self.finish_import(attempt)?;
        Ok(attempt.image.clone())
    }

    fn import_steps(
        &self,
        attempt: &ImportAttempt,
        kernel: &Path,
        source: &RootfsSource,
    ) -> Result<()> {
        self.ensure_dataset(&format!("{}/images", self.cfg.pool))?;
        let owner = format!("{IMPORT_PROPERTY}={}", attempt.token);
        let size_gib = attempt.image.size_gib;
        match source {
            RootfsSource::Squashfs(squashfs) => {
                self.volume_from_squashfs(&attempt.dataset, squashfs, size_gib, &owner)?
            }
            RootfsSource::Ext4(image) => {
                self.volume_from_ext4(&attempt.dataset, image, size_gib, &owner)?
            }
        }
        self.sys.checkpoint("import-volume");
        fs::create_dir_all(self.layout.images_dir())?;
        copy_kernel(kernel, &attempt.image.kernel_path)
            .map_err(|e| Error::msg(format!("could not copy kernel {}: {e}", kernel.display())))?;
        self.sys.checkpoint("import-kernel");
        write_json_atomic(&self.layout.image_json(&attempt.image.name), &attempt.image)?;
        self.sys.checkpoint("import-record");
        Ok(())
    }

    /// After the commit: the receipt, then the staged copy, then the attempt.
    fn finish_import(&self, attempt: &ImportAttempt) -> Result<()> {
        if let Some(receipt) = &attempt.receipt {
            write_json_atomic(&self.layout.receipt(&receipt.artifact), receipt)?;
            self.sys.checkpoint("import-receipt");
            match fs::remove_dir_all(self.layout.staged(&receipt.artifact)) {
                Err(err) if err.kind() != io::ErrorKind::NotFound => return Err(err.into()),
                _ => {}
            }
        }
        fs::remove_file(self.layout.import_attempt(&attempt.token))?;
        File::open(self.layout.imports_dir())?.sync_all()?;
        Ok(())
    }

    /// Undo a failed attempt, unless it committed or the helper's ownership
    /// is uncertain; then it is kept for `recover_import`.
    fn roll_back_import(&self, attempt: &ImportAttempt, original: Error) -> Error {
        let token = &attempt.token;
        if let Err(incomplete) = self.require_complete_filesystem() {
            return Error::msg(format!(
                "{original}; {incomplete}; keeping import {token} and its dataset for `hearth-host image recover {token}`"
            ));
        }
        match self.committed(attempt) {
            Ok(false) => {}
            Ok(true) => {
                return Error::msg(format!(
                    "{original}; the image record was written, so the import is kept: run `hearth-host image recover {token}`"
                ));
            }
            Err(err) => {
                return Error::msg(format!(
                    "{original}; cannot tell whether import {token} committed ({err}); it is kept for `hearth-host image recover {token}`"
                ));
            }
        }
        match self.release_import(attempt) {
            Ok(()) => original,
            Err(err) => Error::msg(format!(
                "{original}; rollback incomplete: {err}; import {token} is kept for `hearth-host image recover {token}`"
            )),
        }
    }

    fn committed(&self, attempt: &ImportAttempt) -> Result<bool> {
        let path = self.layout.image_json(&attempt.image.name);
        if !path.exists() {
            return Ok(false);
        }
        let image: Image = read_json(&path)?;
        Ok(image == attempt.image)
    }

    /// Remove what an uncommitted attempt made: its dataset (only while it
    /// carries this attempt's tag) and its kernel file, then its record.
    fn release_import(&self, attempt: &ImportAttempt) -> Result<()> {
        match self.import_owner(&attempt.dataset)? {
            None => {}
            Some(owner) if owner == attempt.token => {
                self.retry_busy("zfs", &["destroy", "-r", &attempt.dataset])?;
            }
            // Not made by this attempt (its create would have tagged it): left
            // alone, for the operator, as `require_image_name_free` reports.
            Some(_) => {}
        }
        match fs::remove_file(&attempt.image.kernel_path) {
            Err(err) if err.kind() != io::ErrorKind::NotFound => return Err(err.into()),
            _ => {}
        }
        fs::remove_file(self.layout.import_attempt(&attempt.token))?;
        File::open(self.layout.imports_dir())?.sync_all()?;
        Ok(())
    }

    /// The import a dataset was created by (`-` when untagged), or `None`
    /// when it does not exist.
    fn import_owner(&self, dataset: &str) -> Result<Option<String>> {
        let out = self.sys.run(
            "zfs",
            &["get", "-H", "-o", "value", IMPORT_PROPERTY, dataset],
        )?;
        if out.success() {
            return Ok(Some(out.stdout.trim().to_string()));
        }
        if out.stderr.contains("does not exist") {
            return Ok(None);
        }
        bail!(
            "cannot read {IMPORT_PROPERTY} of {dataset} (exit {}): {}",
            out.code,
            out.stderr.trim()
        )
    }

    fn stored_receipt(&self, id: &str, manifest_sha256: &str) -> Result<Option<Receipt>> {
        let path = self.layout.receipt(id);
        if !path.exists() {
            return Ok(None);
        }
        let receipt: Receipt = read_json(&path)?;
        if receipt.manifest_sha256 != manifest_sha256 {
            bail!(
                "artifact {id} was materialized from manifest {}, not {manifest_sha256}",
                receipt.manifest_sha256
            );
        }
        Ok(Some(receipt))
    }

    fn volume_from_squashfs(
        &self,
        dataset: &str,
        squashfs: &Path,
        size_gib: u32,
        owner: &str,
    ) -> Result<()> {
        let size = format!("{size_gib}G");
        self.sh("zfs", &["create", "-s", "-V", &size, "-o", owner, dataset])?;
        let dev = self.device(dataset);
        self.sys.wait_for_path(&dev, DEVICE_TIMEOUT)?;
        self.apply_filesystem(
            &dev,
            Operation::ImportSquashfs {
                source: squashfs.into(),
            },
            &self.layout.mount_point("image-fixture"),
        )?;
        self.sh("zfs", &["snapshot", &format!("{dataset}@base")])?;
        Ok(())
    }

    /// A prebuilt bare ext4 filesystem (no partition table), such as the NixOS
    /// flake's `rootfs`: copied sparsely onto the zvol, then grown to fill it.
    fn volume_from_ext4(
        &self,
        dataset: &str,
        image: &Path,
        size_gib: u32,
        owner: &str,
    ) -> Result<()> {
        let bytes = fs::metadata(image)
            .map_err(|e| Error::msg(format!("cannot read {}: {e}", image.display())))?
            .len();
        if bytes > u64::from(size_gib) << 30 {
            bail!(
                "{} is {bytes} bytes, larger than the {size_gib} GiB image size",
                image.display()
            );
        }
        let size = format!("{size_gib}G");
        self.sh("zfs", &["create", "-s", "-V", &size, "-o", owner, dataset])?;
        let dev = self.device(dataset);
        self.sys.wait_for_path(&dev, DEVICE_TIMEOUT)?;
        let dev_s = path_str(&dev)?;
        self.sh(
            "dd",
            &[
                &format!("if={}", path_str(image)?),
                &format!("of={dev_s}"),
                "bs=4M",
                "conv=sparse,fsync",
                "status=none",
            ],
        )?;
        self.fill_filesystem(dev_s)?;
        self.sh("zfs", &["snapshot", &format!("{dataset}@base")])?;
        Ok(())
    }
}

/// The staged rootfs is the manifest's: its size, digest and filesystem.
fn check_rootfs(path: &Path, manifest: &Manifest) -> Result<()> {
    let spec = &manifest.rootfs;
    let (mut file, len) = open_regular(path)?;
    if len == 0 || len > u64::from(manifest.image.size_gib) << 30 {
        bail!(
            "{} is {len} bytes; it must be non-empty and fit the {} GiB image",
            spec.file,
            manifest.image.size_gib
        );
    }
    if artifact::sha256_file(&mut file)? != spec.sha256 {
        bail!("{} does not match the manifest's sha256", spec.file);
    }
    if artifact::rootfs_format(&mut file)? != Some(spec.format) {
        bail!(
            "{} is not the {:?} filesystem the manifest names",
            spec.file,
            spec.format
        );
    }
    Ok(())
}

/// The staged kernel is the manifest's, and boots on the manifest's system.
fn check_kernel(path: &Path, manifest: &Manifest) -> Result<()> {
    let spec = &manifest.kernel;
    let (mut file, len) = open_regular(path)?;
    if len == 0 || len > MAX_KERNEL_BYTES {
        bail!(
            "{} is {len} bytes; a kernel must be non-empty and at most {MAX_KERNEL_BYTES}",
            spec.file
        );
    }
    if artifact::sha256_file(&mut file)? != spec.sha256 {
        bail!("{} does not match the manifest's sha256", spec.file);
    }
    match artifact::kernel_system(&mut file)? {
        Some(system) if system == manifest.system => Ok(()),
        Some(system) => bail!(
            "kernel {} is built for {system}, not {}",
            spec.file,
            manifest.system
        ),
        None => bail!(
            "cannot tell what system kernel {} is for: not an ELF, arm64 Image or bzImage",
            spec.file
        ),
    }
}

/// Open a regular file that is not a symlink, and that is still the file the
/// path named when it was checked. Returns it with its length.
fn open_regular(path: &Path) -> Result<(File, u64)> {
    let checked = fs::symlink_metadata(path)
        .map_err(|e| Error::msg(format!("cannot read {}: {e}", path.display())))?;
    if !checked.file_type().is_file() {
        bail!("{} is not a regular file", path.display());
    }
    let file = File::open(path)?;
    let opened = file.metadata()?;
    if (opened.dev(), opened.ino()) != (checked.dev(), checked.ino()) {
        bail!("{} changed while it was opened", path.display());
    }
    Ok((file, opened.len()))
}

fn read_regular(path: &Path, most: u64) -> Result<Vec<u8>> {
    let (file, len) = open_regular(path)?;
    if len > most {
        bail!("{} is {len} bytes; at most {most}", path.display());
    }
    let mut bytes = Vec::new();
    file.take(most + 1).read_to_end(&mut bytes)?;
    if bytes.len() as u64 > most {
        bail!(
            "{} grew past {most} bytes while it was read",
            path.display()
        );
    }
    Ok(bytes)
}

/// A new read-only file, synced. Staged files are readable by all (the
/// filesystem helper reads a squashfs through a read-only bind as its own
/// reserved user), but only the host can reach them: staging is `0700`.
fn write_new(path: &Path, bytes: &[u8]) -> Result<()> {
    let mut file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o444)
        .open(path)?;
    file.write_all(bytes)?;
    file.sync_all()?;
    Ok(())
}

fn copy_regular(from: &Path, to: &Path, most: u64) -> Result<()> {
    let (mut source, len) = open_regular(from)?;
    if len > most {
        bail!("{} is {len} bytes; at most {most}", from.display());
    }
    let mut target = OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o444)
        .open(to)?;
    let copied = io::copy(&mut (&mut source).take(most + 1), &mut target)?;
    if copied > most {
        bail!(
            "{} grew past {most} bytes while it was copied",
            from.display()
        );
    }
    target.sync_all()?;
    Ok(())
}

/// Copy a kernel to a path no file has yet, synced with its directory.
fn copy_kernel(from: &Path, to: &Path) -> io::Result<()> {
    let mut source = File::open(from)?;
    let mut target = OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o644)
        .open(to)?;
    io::copy(&mut source, &mut target)?;
    target.sync_all()?;
    if let Some(dir) = to.parent() {
        File::open(dir)?.sync_all()?;
    }
    Ok(())
}
