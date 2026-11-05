//! Host-managed immutable script snapshot bytes. The journal owns references.
use super::Host;
use crate::{Error, Result, bail, sys::Sys};
use base64::{Engine, engine::general_purpose::STANDARD};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::BTreeSet;
use std::fs::{self, File, OpenOptions};
use std::io::{Read, Seek, SeekFrom, Write};
use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
use std::path::{Path, PathBuf};

const MAX_BYTES: u64 = 8 * 1024 * 1024;
const MAX_CHUNK: usize = 32 * 1024;
const MAX_READ_CHUNK: usize = 1024 * 1024;
const MAX_INVENTORY: usize = 128;

#[derive(Serialize)]
pub struct ScriptSnapshotChunk {
    data: String,
    eof: bool,
    bytes: u64,
}

#[derive(Serialize)]
pub struct ScriptSnapshotInventory {
    digests: Vec<String>,
    next: Option<String>,
}

#[derive(Deserialize, Serialize)]
struct RemovalState {
    generation: u64,
    completed: bool,
}

fn validate_hash(hash: &str) -> Result<()> {
    if hash.len() != 64
        || !hash
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
    {
        bail!("snapshot digest must be 64 lowercase hex digits");
    }
    Ok(())
}

fn verify_file(path: &Path, hash: &str) -> Result<u64> {
    let metadata = fs::symlink_metadata(path)?;
    if !metadata.is_file() || metadata.len() == 0 || metadata.len() > MAX_BYTES {
        bail!("invalid snapshot file");
    }
    let mut file = File::open(path)?;
    let mut digest = Sha256::new();
    let mut buffer = [0_u8; 32 * 1024];
    loop {
        let count = file.read(&mut buffer)?;
        if count == 0 {
            break;
        }
        digest.update(&buffer[..count]);
    }
    if format!("{:x}", digest.finalize()) != hash {
        bail!("snapshot digest mismatch");
    }
    Ok(metadata.len())
}

impl<S: Sys> Host<S> {
    fn script_snapshot_dir(&self) -> Result<PathBuf> {
        if !self.script_snapshots {
            bail!("script snapshot store is not configured");
        }
        let directory = fs::canonicalize(self.layout.root())?.join("script-snapshots");
        let metadata = fs::symlink_metadata(&directory)?;
        let uid: u32 = self
            .sh("id", &["-u"])?
            .trim()
            .parse()
            .map_err(|_| Error::msg("invalid host effective user id"))?;
        if !metadata.is_dir()
            || metadata.uid() != uid
            || metadata.mode() & 0o077 != 0
            || fs::canonicalize(&directory)? != directory
        {
            bail!("script snapshot directory must be private and owned by the host service");
        }
        let directory_text = directory
            .to_str()
            .ok_or_else(|| Error::msg("snapshot directory path is not UTF-8"))?;
        let dataset = format!("{}/script-snapshots", self.cfg.pool);
        let zfs = self.sh(
            "zfs",
            &["list", "-H", "-o", "name,type,mountpoint", &dataset],
        )?;
        let expected = format!("{dataset}\tfilesystem\t{directory_text}");
        if zfs.trim_end() != expected {
            bail!("script snapshot dataset does not match the configured directory");
        }
        let sync = self.sh("zfs", &["get", "-H", "-o", "value", "sync", &dataset])?;
        if !matches!(sync.trim(), "standard" | "always") {
            bail!("script snapshot dataset must honor sync requests");
        }
        let mount = self.sh(
            "findmnt",
            &["-n", "-T", directory_text, "-o", "SOURCE,FSTYPE"],
        )?;
        if mount.split_whitespace().collect::<Vec<_>>() != [dataset.as_str(), "zfs"] {
            bail!("script snapshot directory is not mounted from the expected ZFS dataset");
        }
        Ok(directory)
    }

    /// List a bounded page of digests. This does not establish liveness.
    pub fn script_snapshot_inventory(
        &self,
        after: Option<&str>,
        limit: usize,
    ) -> Result<ScriptSnapshotInventory> {
        if limit == 0 || limit > MAX_INVENTORY {
            bail!("invalid snapshot inventory limit");
        }
        if let Some(after) = after {
            validate_hash(after)?;
        }
        let _lock = self.lock()?;
        let directory = self.script_snapshot_dir()?;
        let mut digests = BTreeSet::new();
        for entry in fs::read_dir(directory)? {
            let entry = entry?;
            let name = entry.file_name();
            let Some(name) = name.to_str() else { continue };
            let hash = name
                .strip_prefix('.')
                .and_then(|name| name.strip_suffix(".partial"))
                .unwrap_or(name);
            if validate_hash(hash).is_err() || after.is_some_and(|after| hash <= after) {
                continue;
            }
            digests.insert(hash.to_owned());
            if digests.len() > limit + 1 {
                digests.pop_last();
            }
        }
        let has_more = digests.len() > limit;
        let digests: Vec<_> = digests.into_iter().take(limit).collect();
        let next = has_more.then(|| digests.last().expect("nonempty page").clone());
        Ok(ScriptSnapshotInventory { digests, next })
    }

    /// Remove an unreferenced digest once for a durable collector generation.
    pub fn script_snapshot_remove_fenced(&self, hash: &str, generation: u64) -> Result<()> {
        if !self.script_snapshot_removal {
            bail!("script snapshot removal is not enabled");
        }
        validate_hash(hash)?;
        if generation == 0 {
            bail!("snapshot removal generation must be positive");
        }
        let _lock = self.lock()?;
        let directory = self.script_snapshot_dir()?;
        let marker = directory.join(format!(".{hash}.removal"));
        let prior: Option<RemovalState> = match fs::symlink_metadata(&marker) {
            Ok(metadata) if metadata.is_file() => Some(crate::store::read_json(&marker)?),
            Ok(_) => bail!("invalid snapshot removal marker"),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => None,
            Err(error) => return Err(error.into()),
        };
        if let Some(prior) = &prior {
            if generation < prior.generation {
                bail!("stale snapshot removal generation");
            }
            if generation == prior.generation && prior.completed {
                return Ok(());
            }
        }
        crate::store::write_json_atomic(
            &marker,
            &RemovalState {
                generation,
                completed: false,
            },
        )?;
        let paths = [
            directory.join(hash),
            directory.join(format!(".{hash}.partial")),
        ];
        let mut existing = Vec::new();
        for path in paths {
            match fs::symlink_metadata(&path) {
                Ok(metadata) if metadata.is_file() => existing.push(path),
                Ok(_) => bail!("invalid snapshot file"),
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
                Err(error) => return Err(error.into()),
            }
        }
        for path in &existing {
            fs::remove_file(path)?;
        }
        File::open(&directory)?.sync_all()?;
        crate::store::write_json_atomic(
            &marker,
            &RemovalState {
                generation,
                completed: true,
            },
        )?;
        Ok(())
    }

    /// Append a bounded, retryable chunk to an unpublished content-addressed upload.
    pub fn script_snapshot_append(&self, hash: &str, offset: u64, data: &str) -> Result<u64> {
        validate_hash(hash)?;
        let bytes = STANDARD
            .decode(data)
            .map_err(|_| Error::msg("invalid snapshot chunk encoding"))?;
        if bytes.is_empty()
            || bytes.len() > MAX_CHUNK
            || offset
                .checked_add(bytes.len() as u64)
                .is_none_or(|end| end > MAX_BYTES)
        {
            bail!("snapshot chunk exceeds limits");
        }
        let _lock = self.lock()?;
        let directory = self.script_snapshot_dir()?;
        let path = directory.join(format!(".{hash}.partial"));
        let mut file = OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .mode(0o600)
            .open(&path)?;
        let length = file.metadata()?.len();
        if length > MAX_BYTES || offset > length {
            bail!("snapshot chunk offset is invalid");
        }
        let overlap = usize::try_from((length - offset).min(bytes.len() as u64))
            .map_err(|_| Error::msg("invalid snapshot overlap"))?;
        if overlap > 0 {
            let mut existing = vec![0; overlap];
            file.seek(SeekFrom::Start(offset))?;
            file.read_exact(&mut existing)?;
            if existing != bytes[..overlap] {
                bail!("snapshot chunk differs from prior upload");
            }
        }
        if overlap < bytes.len() {
            file.seek(SeekFrom::End(0))?;
            file.write_all(&bytes[overlap..])?;
        }
        file.sync_all()?;
        File::open(&directory)?.sync_all()?;
        Ok(length.max(offset + bytes.len() as u64))
    }

    /// Publish only a complete digest-verified file. Repeating after a lost reply is safe.
    pub fn script_snapshot_finish(&self, hash: &str) -> Result<u64> {
        validate_hash(hash)?;
        let _lock = self.lock()?;
        let directory = self.script_snapshot_dir()?;
        let partial = directory.join(format!(".{hash}.partial"));
        let published = directory.join(hash);
        if published.exists() {
            let bytes = verify_file(&published, hash)?;
            if partial.exists() {
                fs::remove_file(&partial)?;
            }
            File::open(&directory)?.sync_all()?;
            return Ok(bytes);
        }
        let bytes = verify_file(&partial, hash)?;
        File::open(&partial)?.sync_all()?;
        fs::hard_link(&partial, &published)?;
        File::open(&directory)?.sync_all()?;
        fs::remove_file(&partial)?;
        File::open(&directory)?.sync_all()?;
        Ok(bytes)
    }

    /// Read one bounded chunk. The receiver verifies the complete journaled digest.
    pub fn script_snapshot_read(
        &self,
        hash: &str,
        offset: u64,
        limit: usize,
    ) -> Result<ScriptSnapshotChunk> {
        validate_hash(hash)?;
        if limit == 0 || limit > MAX_READ_CHUNK {
            bail!("invalid snapshot read limit");
        }
        let _lock = self.lock()?;
        let directory = self.script_snapshot_dir()?;
        let path = directory.join(hash);
        let metadata = fs::symlink_metadata(&path)?;
        if !metadata.is_file()
            || metadata.len() == 0
            || metadata.len() > MAX_BYTES
            || offset > metadata.len()
        {
            bail!("invalid snapshot file or offset");
        }
        let mut file = File::open(path)?;
        file.seek(SeekFrom::Start(offset))?;
        let mut bytes = Vec::new();
        file.take(limit as u64).read_to_end(&mut bytes)?;
        Ok(ScriptSnapshotChunk {
            eof: offset + bytes.len() as u64 == metadata.len(),
            bytes: metadata.len(),
            data: STANDARD.encode(bytes),
        })
    }
}
