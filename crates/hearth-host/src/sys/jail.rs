//! Linux jailer environment checks and detached launch. No controller is enabled
//! here: the operator must supply a delegated cgroup-v2 parent.

use std::fs::{self, File};
use std::io::{Read, Seek, SeekFrom};
use std::os::unix::fs::{FileTypeExt, MetadataExt};
use std::os::unix::process::CommandExt;
use std::path::Path;
use std::process::{Command, Stdio};

use super::{RealSys, Sys};
use crate::jail::{JailConfig, JailedLaunch};
use crate::{Error, Result, bail};

pub(super) fn validate(sys: &RealSys, config: &JailConfig, firecracker: &Path) -> Result<()> {
    trusted_path(&config.base, true)?;
    let mut versions = Vec::new();
    for binary in [config.jailer.as_path(), firecracker] {
        trusted_path(binary, false)?;
        static_elf(binary)?;
        let out = sys.run(
            binary
                .to_str()
                .ok_or_else(|| Error::msg("binary path is not UTF-8"))?,
            &["--version"],
        )?;
        if !out.success() {
            bail!("cannot determine version of {}", binary.display());
        }
        let version = out
            .stdout
            .split_whitespace()
            .find(|s| s.starts_with('v') && s.chars().nth(1).is_some_and(|c| c.is_ascii_digit()))
            .ok_or_else(|| Error::msg(format!("unrecognized version for {}", binary.display())))?;
        versions.push(version.to_string());
    }
    if versions[0] != versions[1] {
        bail!(
            "jailer and Firecracker versions must match: {} != {}",
            versions[0],
            versions[1]
        );
    }
    let parent = Path::new("/sys/fs/cgroup").join(&config.cgroup_parent);
    trusted_path(&parent, true)?;
    if !Path::new("/sys/fs/cgroup/cgroup.controllers").is_file() {
        bail!("jailed launch requires cgroup v2");
    }
    let enabled = fs::read_to_string(parent.join("cgroup.subtree_control"))?;
    if !["memory", "pids"]
        .iter()
        .all(|controller| enabled.split_whitespace().any(|s| s == *controller))
    {
        bail!(
            "jail cgroup parent {} must already delegate memory and pids; Hearth does not enable controllers",
            parent.display()
        );
    }
    Ok(())
}

pub(super) fn quiescent(config: &JailConfig, firecracker: &Path, id: &str) -> Result<()> {
    trusted_path(&config.base, true)?;
    let entry = config.entry(firecracker, id)?;
    let parent = entry.parent().unwrap();
    match fs::symlink_metadata(parent) {
        Ok(_) => trusted_path(parent, true)?,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {}
        Err(err) => return Err(err.into()),
    }
    match fs::symlink_metadata(&entry) {
        Ok(meta)
            if meta.uid() != 0
                || meta.mode() & 0o022 != 0
                || !meta.is_dir()
                || meta.file_type().is_symlink() =>
        {
            bail!("jail entry is not trusted: {}", entry.display());
        }
        Ok(_) => {}
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {}
        Err(err) => return Err(err.into()),
    }
    let events = config.cgroup(id)?.join("cgroup.events");
    match fs::read_to_string(events) {
        Ok(text) if text.lines().any(|line| line.trim() == "populated 0") => {}
        Ok(_) => bail!("jail {id} still has cgroup processes; reconciliation required"),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {}
        Err(err) => return Err(err.into()),
    }
    // Do not recursively traverse an unexpected host mount during cleanup.
    for line in fs::read_to_string("/proc/self/mountinfo")?.lines() {
        let Some(raw) = line.split_whitespace().nth(4) else {
            bail!("invalid host mount inventory");
        };
        let mount = raw
            .replace("\\040", " ")
            .replace("\\011", "\t")
            .replace("\\012", "\n")
            .replace("\\134", "\\");
        if Path::new(&mount).starts_with(&entry) {
            bail!("jail {id} has a host mount; reconciliation required");
        }
    }
    Ok(())
}

pub(super) fn cleanup_cgroup(config: &JailConfig, id: &str) -> Result<()> {
    let path = config.cgroup(id)?;
    match fs::remove_dir(path) {
        Ok(()) => Ok(()),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(err) => Err(err.into()),
    }
}

pub(super) fn stage_device(
    sys: &RealSys,
    source: &Path,
    target: &Path,
    uid: u32,
    gid: u32,
) -> Result<()> {
    if !fs::metadata(source)?.file_type().is_block_device() {
        bail!("{} is not a block device", source.display());
    }
    let source = source
        .to_str()
        .ok_or_else(|| Error::msg("device path is not UTF-8"))?;
    let out = sys.run("stat", &["-L", "-c", "%t:%T", source])?;
    let (major, minor) = out
        .stdout
        .trim()
        .split_once(':')
        .ok_or_else(|| Error::msg("cannot determine block device identity"))?;
    let major = u32::from_str_radix(major, 16)
        .map_err(|_| Error::msg("invalid block major"))?
        .to_string();
    let minor = u32::from_str_radix(minor, 16)
        .map_err(|_| Error::msg("invalid block minor"))?
        .to_string();
    if !out.success() {
        bail!("cannot inspect jail block device");
    }
    let out = sys.run(
        "mknod",
        &[
            "-m",
            "600",
            target
                .to_str()
                .ok_or_else(|| Error::msg("device path is not UTF-8"))?,
            "b",
            &major,
            &minor,
        ],
    )?;
    if !out.success() {
        bail!("cannot stage jail block device: {}", out.stderr.trim());
    }
    sys.chown(target, uid, gid)
}

pub(super) fn spawn_owned(
    launch: &JailedLaunch,
    _legacy_log: &Path,
) -> Result<std::process::Child> {
    // A guest controls the serial stream. Until capture has a supervised,
    // bounded sink, production jailed launch must not grow a host log file.
    Command::new(&launch.jail.jailer)
        .args(launch.argv())
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .process_group(0)
        .spawn()
        .map_err(|err| Error::msg(format!("could not start jailer: {err}")))
}

fn trusted_path(path: &Path, directory: bool) -> Result<()> {
    let mut current = std::path::PathBuf::new();
    for component in path.components() {
        current.push(component);
        let meta = fs::symlink_metadata(&current)?;
        let sticky_store =
            current == Path::new("/nix/store") && meta.is_dir() && meta.mode() & 0o1002 == 0o1000;
        if meta.file_type().is_symlink()
            || meta.uid() != 0
            || (meta.mode() & 0o022 != 0 && !sticky_store)
        {
            bail!(
                "jailer paths must have root-owned, non-writable ancestry: {}",
                current.display()
            );
        }
    }
    let meta = fs::metadata(path)?;
    if (directory && !meta.is_dir())
        || (!directory && (!meta.is_file() || meta.mode() & 0o111 == 0))
    {
        bail!(
            "invalid jailer {}: {}",
            if directory { "directory" } else { "executable" },
            path.display()
        );
    }
    Ok(())
}

fn static_elf(path: &Path) -> Result<()> {
    let mut file = File::open(path)?;
    let mut header = [0u8; 64];
    file.read_exact(&mut header)?;
    if &header[..4] != b"\x7fELF" || header[4] != 2 || header[5] != 1 {
        bail!(
            "jailer requires a static 64-bit little-endian ELF: {}",
            path.display()
        );
    }
    let offset = u64::from_le_bytes(header[32..40].try_into().unwrap());
    let size = u16::from_le_bytes(header[54..56].try_into().unwrap());
    let count = u16::from_le_bytes(header[56..58].try_into().unwrap());
    if size < 56 || count == 0 || count > 4096 {
        bail!("invalid ELF program headers: {}", path.display());
    }
    let end = offset
        .checked_add(u64::from(size) * u64::from(count))
        .ok_or_else(|| Error::msg("ELF header overflow"))?;
    if end > file.metadata()?.len() {
        bail!("truncated ELF program headers: {}", path.display());
    }
    for i in 0..count {
        file.seek(SeekFrom::Start(offset + u64::from(i) * u64::from(size)))?;
        let mut kind = [0u8; 4];
        file.read_exact(&mut kind)?;
        if u32::from_le_bytes(kind) == 3 {
            bail!(
                "dynamic Firecracker/jailer binaries are unsupported: {}",
                path.display()
            );
        }
    }
    Ok(())
}
