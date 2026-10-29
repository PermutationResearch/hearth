//! Bounded root-only physical inventory and symlink resolution. Never executes a bundle.
use super::{BundleEntry, BundleManifest, VerifiedBundle, relative_path};
use crate::{InstalledArtifact, LaunchError, LaunchResult, rootfs};
use sha2::{Digest, Sha256};
use std::collections::{HashMap, HashSet, VecDeque};
use std::fs::{File, Metadata, OpenOptions};
use std::io::{Read, Seek};
use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
const MAX_FILE: u64 = 512 * 1024 * 1024;
const MAX_TOTAL: u64 = 4 * 1024 * 1024 * 1024;
const MAX_NODES: usize = 60000;
const MAX_ENTRIES: usize = 30000;
const MAX_DEPTH: usize = 64;
const MAX_HOPS: usize = 40;
// Reuse one bounded buffer per inventory. Small reads are expensive across
// nested guest boundaries; every byte and file still receives the same hash.
const HASH_BUFFER_BYTES: usize = 1024 * 1024;

pub(super) fn open(installed: &InstalledArtifact) -> LaunchResult<VerifiedBundle> {
    rootfs::require_root()?;
    let identity = installed.identity()?;
    let bundle = installed
        .bundle
        .as_ref()
        .ok_or(LaunchError::Invalid("native bundle required"))?;
    let manifest_pin = identity
        .manifest
        .ok_or(LaunchError::Invalid("native manifest identity required"))?;
    let root = rootfs::root_dir(&bundle.root)?;
    trusted_directory(&root.metadata()?)?;
    let mut manifest_file = open_regular(&root, "manifest.json")?;
    let manifest_metadata = manifest_file.metadata()?;
    if manifest_metadata.len() > 8 * 1024 * 1024 {
        return Err(LaunchError::Invalid("bundle manifest size"));
    }
    let mut bytes = Vec::new();
    (&mut manifest_file)
        .take(8 * 1024 * 1024 + 1)
        .read_to_end(&mut bytes)?;
    let manifest = BundleManifest::decode(&bytes, &manifest_pin.sha256)?;
    if !manifest.entries.iter().any(|entry| matches!(entry,BundleEntry::File{path,sha256} if path=="hearth-acp" && sha256==&identity.entrypoint.sha256)) {
        return Err(LaunchError::Invalid("separate entrypoint pin mismatch"));
    }
    let mut inventory = Inventory {
        root: &root,
        expected: manifest
            .entries
            .iter()
            .map(|entry| (entry_path(entry), entry))
            .collect(),
        matched: HashSet::new(),
        nodes: 1,
        total: 0,
        entrypoint: None,
        manifest_metadata,
        hash_buffer: vec![0; HASH_BUFFER_BYTES],
    };
    inventory.walk(&root, "", 0)?;
    if inventory.matched.len() != manifest.entries.len() {
        return Err(LaunchError::Invalid("missing bundle inventory entry"));
    }
    let entrypoint = inventory.entrypoint.take().ok_or(LaunchError::Invalid(
        "regular executable bundle entrypoint required",
    ))?;
    let node = inventory
        .expected
        .get("bin/node")
        .ok_or(LaunchError::Invalid("pinned bundle Node required"))?;
    if !matches!(node, BundleEntry::File { .. }) {
        return Err(LaunchError::Invalid("regular bundle Node required"));
    }
    let bin = open_directory(&root, "bin")?;
    let node = open_regular(&bin, "node")?;
    executable(&node.metadata()?)?;
    let mut entrypoint = entrypoint;
    entrypoint.rewind()?;
    drop(inventory);
    Ok(VerifiedBundle {
        root,
        entrypoint,
        manifest,
        installed: installed.clone(),
    })
}
fn entry_path(entry: &BundleEntry) -> &str {
    match entry {
        BundleEntry::File { path, .. } | BundleEntry::Symlink { path, .. } => path,
    }
}
fn trusted_directory(meta: &Metadata) -> LaunchResult<()> {
    if !meta.is_dir() || meta.uid() != 0 || meta.mode() & 0o222 != 0 {
        return Err(LaunchError::Invalid(
            "readonly root-owned bundle directory required",
        ));
    }
    Ok(())
}
fn trusted_regular(meta: &Metadata) -> LaunchResult<()> {
    if !meta.is_file()
        || meta.uid() != 0
        || meta.mode() & 0o222 != 0
        || meta.nlink() != 1
        || meta.len() > MAX_FILE
    {
        return Err(LaunchError::Invalid(
            "bounded readonly root-owned single-link bundle file required",
        ));
    }
    Ok(())
}
fn executable(meta: &Metadata) -> LaunchResult<()> {
    if meta.mode() & 0o001 == 0 {
        return Err(LaunchError::Invalid(
            "person-executable bundle file required",
        ));
    }
    Ok(())
}
fn same_inode(first: &Metadata, second: &Metadata) -> LaunchResult<()> {
    if first.dev() != second.dev()
        || first.ino() != second.ino()
        || first.file_type() != second.file_type()
    {
        return Err(LaunchError::Invalid(
            "bundle inode changed during verification",
        ));
    }
    Ok(())
}
fn open_regular(parent: &File, name: &str) -> LaunchResult<File> {
    let file = OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(rootfs::fd_path(parent).join(name))?;
    trusted_regular(&file.metadata()?)?;
    Ok(file)
}
fn open_directory(parent: &File, name: &str) -> LaunchResult<File> {
    let file = OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK | libc::O_DIRECTORY)
        .open(rootfs::fd_path(parent).join(name))?;
    trusted_directory(&file.metadata()?)?;
    Ok(file)
}
fn hash_file(file: &mut File, expected_bytes: u64, buffer: &mut [u8]) -> LaunchResult<String> {
    let mut hash = Sha256::new();
    let mut total = 0u64;
    loop {
        let count = file.read(buffer)?;
        if count == 0 {
            break;
        }
        total = total
            .checked_add(count as u64)
            .ok_or(LaunchError::Invalid("bundle file byte overflow"))?;
        if total > MAX_FILE || total > expected_bytes {
            return Err(LaunchError::Invalid("bundle file byte bound"));
        }
        hash.update(&buffer[..count]);
    }
    if total != expected_bytes {
        return Err(LaunchError::Invalid("bundle file size changed during hash"));
    }
    Ok(format!("{:x}", hash.finalize()))
}
fn link_target(parent: &File, name: &str, meta: &Metadata) -> LaunchResult<String> {
    if meta.uid() != 0 || meta.nlink() != 1 {
        return Err(LaunchError::Invalid(
            "root-owned single-link bundle symlink required",
        ));
    }
    let path = rootfs::fd_path(parent).join(name);
    let target = std::fs::read_link(&path)?;
    let target = target
        .to_str()
        .ok_or(LaunchError::Invalid("UTF-8 bundle link target"))?;
    if target.is_empty()
        || target.len() > 4096
        || target.starts_with('/')
        || target.bytes().any(|b| b < 32 || b == 127)
    {
        return Err(LaunchError::Invalid("bounded relative bundle link target"));
    }
    same_inode(meta, &std::fs::symlink_metadata(path)?)?;
    Ok(target.into())
}
struct Inventory<'a> {
    root: &'a File,
    expected: HashMap<&'a str, &'a BundleEntry>,
    matched: HashSet<String>,
    nodes: usize,
    total: u64,
    entrypoint: Option<File>,
    manifest_metadata: Metadata,
    hash_buffer: Vec<u8>,
}
impl Inventory<'_> {
    fn walk(&mut self, parent: &File, prefix: &str, depth: usize) -> LaunchResult<()> {
        for entry in std::fs::read_dir(rootfs::fd_path(parent))? {
            self.nodes += 1;
            if self.nodes > MAX_NODES {
                return Err(LaunchError::Invalid("bundle tree node bound"));
            }
            let entry = entry?;
            let name = entry
                .file_name()
                .into_string()
                .map_err(|_| LaunchError::Invalid("UTF-8 bundle filename"))?;
            let path = if prefix.is_empty() {
                name.clone()
            } else {
                format!("{prefix}/{name}")
            };
            if !relative_path(&path) || depth + 1 > MAX_DEPTH {
                return Err(LaunchError::Invalid("bundle path or depth bound"));
            }
            let physical = rootfs::fd_path(parent).join(&name);
            let meta = std::fs::symlink_metadata(&physical)?;
            if meta.is_dir() {
                let directory = open_directory(parent, &name)?;
                same_inode(&meta, &directory.metadata()?)?;
                if self.expected.contains_key(path.as_str()) {
                    return Err(LaunchError::Invalid(
                        "inventory kind differs from directory",
                    ));
                }
                self.walk(&directory, &path, depth + 1)?;
                continue;
            }
            if path == "manifest.json" {
                let file = open_regular(parent, &name)?;
                same_inode(&self.manifest_metadata, &file.metadata()?)?;
                self.account_bytes(file.metadata()?.len())?;
                continue;
            }
            if self.matched.len() >= MAX_ENTRIES {
                return Err(LaunchError::Invalid("bundle inventory entry bound"));
            }
            let expected = *self
                .expected
                .get(path.as_str())
                .ok_or(LaunchError::Invalid("unlisted bundle file"))?;
            match expected {
                BundleEntry::File { sha256, .. } if meta.is_file() => {
                    let mut file = open_regular(parent, &name)?;
                    same_inode(&meta, &file.metadata()?)?;
                    self.account_bytes(meta.len())?;
                    if hash_file(&mut file, meta.len(), &mut self.hash_buffer)? != *sha256 {
                        return Err(LaunchError::Invalid("bundle file digest mismatch"));
                    }
                    if path == "hearth-acp" {
                        executable(&file.metadata()?)?;
                        file.rewind()?;
                        self.entrypoint = Some(file);
                    }
                }
                BundleEntry::Symlink { target, sha256, .. } if meta.file_type().is_symlink() => {
                    let actual = link_target(parent, &name, &meta)?;
                    if actual != *target
                        || format!(
                            "{:x}",
                            Sha256::digest(format!("symlink:{actual}").as_bytes())
                        ) != *sha256
                    {
                        return Err(LaunchError::Invalid("bundle symlink identity mismatch"));
                    }
                    resolve(self.root, &path, &actual)?;
                }
                _ => return Err(LaunchError::Invalid("bundle inventory file kind mismatch")),
            }
            self.matched.insert(path);
        }
        Ok(())
    }
    fn account_bytes(&mut self, bytes: u64) -> LaunchResult<()> {
        self.total = self
            .total
            .checked_add(bytes)
            .filter(|total| *total <= MAX_TOTAL)
            .ok_or(LaunchError::Invalid("bundle aggregate byte bound"))?;
        Ok(())
    }
}
/// Resolve every component against held directory descriptors. Parent traversal
/// cannot pop the root; symlink expansion is bounded independently of tree depth.
fn resolve(root: &File, path: &str, target: &str) -> LaunchResult<()> {
    let mut pending: VecDeque<String> = path.split('/').map(str::to_owned).collect();
    pending.pop_back();
    pending.extend(target.split('/').map(str::to_owned));
    let mut stack = vec![root.try_clone()?];
    let mut hops = 0;
    while let Some(component) = pending.pop_front() {
        match component.as_str() {
            "" | "." => continue,
            ".." => {
                if stack.len() == 1 {
                    return Err(LaunchError::Invalid("symlink escapes held bundle root"));
                }
                stack.pop();
                continue;
            }
            _ => {}
        }
        let parent = stack
            .last()
            .ok_or(LaunchError::Invalid("held root missing"))?;
        let meta = std::fs::symlink_metadata(rootfs::fd_path(parent).join(&component))?;
        if meta.file_type().is_symlink() {
            hops += 1;
            if hops > MAX_HOPS {
                return Err(LaunchError::Invalid("bundle symlink hop bound"));
            }
            let target = link_target(parent, &component, &meta)?;
            for part in target.split('/').rev() {
                pending.push_front(part.into());
            }
            if pending.len() > 4096 {
                return Err(LaunchError::Invalid("bundle symlink expansion bound"));
            }
        } else if meta.is_dir() {
            let directory = open_directory(parent, &component)?;
            same_inode(&meta, &directory.metadata()?)?;
            if stack.len() >= MAX_DEPTH {
                return Err(LaunchError::Invalid("bundle resolved directory depth"));
            }
            stack.push(directory);
        } else if meta.is_file() {
            let file = open_regular(parent, &component)?;
            same_inode(&meta, &file.metadata()?)?;
            if !pending.is_empty() {
                return Err(LaunchError::Invalid("bundle link traverses regular file"));
            }
        } else {
            return Err(LaunchError::Invalid(
                "special file in bundle symlink target",
            ));
        }
    }
    Ok(())
}
