use crate::*;
use sha2::{Digest, Sha256};
use std::{
    fs::{DirBuilder, File, OpenOptions},
    io::{Read, Write},
    os::{
        fd::AsRawFd,
        unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt, PermissionsExt},
    },
    path::{Component, Path, PathBuf},
};

pub(crate) const MAX_DOCUMENT: usize = 64 * 1024;
pub(crate) fn require_root() -> LaunchResult<()> {
    let status = std::fs::read_to_string("/proc/self/status")?;
    let uid = status
        .lines()
        .find_map(|s| s.strip_prefix("Uid:"))
        .and_then(|s| s.split_whitespace().nth(1));
    if uid != Some("0") {
        return Err(LaunchError::Invalid("root service required"));
    }
    Ok(())
}
pub(crate) fn fd_path(file: &File) -> PathBuf {
    PathBuf::from(format!("/proc/self/fd/{}", file.as_raw_fd()))
}
fn lexical(path: &Path) -> LaunchResult<()> {
    let text = path
        .to_str()
        .ok_or(LaunchError::Invalid("UTF-8 path required"))?;
    if text == "/" {
        return Ok(());
    }
    if text.len() > 4096
        || !text.starts_with('/')
        || text
            .split('/')
            .skip(1)
            .any(|s| s.is_empty() || s == "." || s == "..")
        || text.bytes().any(|b| b < 32 || b == 127)
    {
        return Err(LaunchError::Invalid("normalized absolute path required"));
    }
    Ok(())
}
fn walk(path: &Path, directory: bool, person: Option<u32>) -> LaunchResult<File> {
    walk_with_directory_flags(path, directory, person, 0)
}
fn walk_with_directory_flags(
    path: &Path,
    directory: bool,
    person: Option<u32>,
    directory_flags: i32,
) -> LaunchResult<File> {
    lexical(path)?;
    let parts: Vec<_> = path
        .components()
        .filter_map(|p| match p {
            Component::Normal(s) => Some(s),
            _ => None,
        })
        .collect();
    let mut current = OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_DIRECTORY | directory_flags)
        .open("/")?;
    for (i, part) in parts.iter().enumerate() {
        let is_dir = i + 1 < parts.len() || directory;
        let next = OpenOptions::new()
            .read(true)
            .custom_flags(
                libc::O_NOFOLLOW
                    | libc::O_NONBLOCK
                    | if is_dir {
                        libc::O_DIRECTORY | directory_flags
                    } else {
                        0
                    },
            )
            .open(fd_path(&current).join(part))?;
        let metadata = next.metadata()?;
        if (is_dir && !metadata.is_dir()) || (!is_dir && !metadata.is_file()) {
            return Err(LaunchError::Invalid("regular file/directory required"));
        }
        let trusted = if let Some(uid) = person {
            metadata.uid() == 0 || metadata.uid() == uid
        } else {
            metadata.uid() == 0
        };
        if !trusted
            || metadata.mode() & 0o002 != 0
            || (metadata.mode() & 0o020 != 0
                && (person != Some(metadata.uid()) || person != Some(metadata.gid())))
        {
            return Err(LaunchError::Invalid("unsafe path ownership or permissions"));
        }
        current = next;
    }
    Ok(current)
}
pub(crate) fn root_dir(path: &Path) -> LaunchResult<File> {
    walk(path, true, None)
}
/// Verify protected directory ancestry without requesting directory read access.
/// The dropped gateway UID may traverse a root-owned 0711 request directory.
pub(crate) fn traversable_root_dir(path: &Path) -> LaunchResult<File> {
    walk_with_directory_flags(path, true, None, libc::O_PATH)
}
pub(crate) fn root_file(path: &Path) -> LaunchResult<File> {
    walk(path, false, None)
}
pub(crate) fn read_root(path: &Path, max: usize) -> LaunchResult<Vec<u8>> {
    let mut bytes = Vec::new();
    root_file(path)?
        .take(max as u64 + 1)
        .read_to_end(&mut bytes)?;
    if bytes.len() > max {
        return Err(LaunchError::Invalid("bounded root document"));
    }
    Ok(bytes)
}
pub(crate) fn verify_pin(pin: &FilePin) -> LaunchResult<File> {
    if pin.sha256.len() != 64
        || !pin
            .sha256
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
    {
        return Err(LaunchError::Invalid("SHA256 pin required"));
    }
    let mut file = root_file(&pin.path)?;
    let mut hash = Sha256::new();
    let mut buf = [0u8; 8192];
    let mut total = 0usize;
    loop {
        let n = file.read(&mut buf)?;
        if n == 0 {
            break;
        }
        total += n;
        if total > 256 * 1024 * 1024 {
            return Err(LaunchError::Invalid("artifact size"));
        }
        hash.update(&buf[..n]);
    }
    if format!("{:x}", hash.finalize()) != pin.sha256 {
        return Err(LaunchError::Invalid("installed file digest mismatch"));
    }
    Ok(file)
}
pub(crate) fn workspace(binding: &LaunchBinding) -> LaunchResult<File> {
    let home = PathBuf::from(format!("/home/{}", binding.login));
    let home_fd = walk(&home, true, Some(binding.uid.get()))?;
    if home_fd.metadata()?.uid() != binding.uid.get() || home_fd.metadata()?.mode() & 0o077 != 0 {
        return Err(LaunchError::Invalid("private person home required"));
    }
    let file = walk(Path::new(&binding.workspace), true, Some(binding.uid.get()))?;
    if file.metadata()?.uid() != binding.uid.get() {
        return Err(LaunchError::Invalid("person workspace required"));
    }
    Ok(file)
}
pub(crate) fn account(binding: &LaunchBinding) -> LaunchResult<()> {
    let bytes = read_root(Path::new("/etc/passwd"), 1024 * 1024)?;
    let passwd = std::str::from_utf8(&bytes).map_err(|_| LaunchError::Invalid("account table"))?;
    let expected_home = format!("/home/{}", binding.login);
    let found = passwd
        .lines()
        .filter(|line| !line.is_empty())
        .filter_map(|line| {
            let row: Vec<_> = line.split(':').collect();
            (row.len() == 7).then_some(row)
        })
        .find(|row| row[0] == binding.login);
    let Some(row) = found else {
        return Err(LaunchError::Invalid("admitted account missing"));
    };
    if row[2].parse::<u32>().ok() != Some(binding.uid.get())
        || row[3].parse::<u32>().ok() != Some(binding.uid.get())
        || row[5] != expected_home
    {
        return Err(LaunchError::Invalid("account identity mismatch"));
    }
    Ok(())
}
pub(crate) fn state_parent(binding: &LaunchBinding) -> LaunchResult<File> {
    let uid = binding.uid.get();
    let mut parent = walk(
        Path::new(&format!("/home/{}", binding.login)),
        true,
        Some(uid),
    )?;
    let parts = [".local", "state", "hearth"];
    for part in parts {
        let child = fd_path(&parent).join(part);
        let created = match DirBuilder::new().mode(0o700).create(&child) {
            Ok(()) => true,
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => false,
            Err(e) => return Err(e.into()),
        };
        let file = OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_DIRECTORY | libc::O_NOFOLLOW)
            .open(&child)?;
        if created {
            if file.metadata()?.uid() != 0 {
                return Err(LaunchError::Invalid("new state parent ownership"));
            }
            std::os::unix::fs::chown(fd_path(&file), Some(uid), Some(uid))?;
        }
        if file.metadata()?.uid() != uid || file.metadata()?.mode() & 0o077 != 0 {
            return Err(LaunchError::Invalid("private state parent required"));
        }
        parent = file;
    }
    Ok(parent)
}
pub(crate) fn create_state(binding: &LaunchBinding) -> LaunchResult<()> {
    let uid = binding.uid.get();
    let parent = state_parent(binding)?;
    let leaf = fd_path(&parent).join(binding.run.to_string());
    DirBuilder::new().mode(0o700).create(&leaf)?;
    let file = OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_DIRECTORY | libc::O_NOFOLLOW)
        .open(&leaf)?;
    if file.metadata()?.uid() != 0 {
        return Err(LaunchError::Invalid("new state ownership"));
    }
    std::os::unix::fs::chown(fd_path(&file), Some(uid), Some(uid))?;
    Ok(())
}
pub(crate) fn write_exclusive(
    dir: &Path,
    name: &str,
    bytes: &[u8],
    mode: u32,
    gid: Option<u32>,
) -> LaunchResult<PathBuf> {
    let parent = root_dir(dir)?;
    let path = fd_path(&parent).join(name);
    let mut file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(mode)
        .custom_flags(libc::O_NOFOLLOW)
        .open(&path)?;
    file.write_all(bytes)?;
    file.sync_all()?;
    if let Some(gid) = gid {
        std::os::unix::fs::chown(fd_path(&file), Some(0), Some(gid))?;
    }
    file.set_permissions(std::fs::Permissions::from_mode(mode))?;
    Ok(dir.join(name))
}
pub(crate) fn atomic_snapshot(dir: &Path, snapshot: &Snapshot) -> LaunchResult<()> {
    let temporary = format!("snapshot-{}.tmp", uuid::Uuid::new_v4().simple());
    let bytes =
        serde_json::to_vec(snapshot).map_err(|_| LaunchError::Invalid("snapshot encode"))?;
    let path = write_exclusive(dir, &temporary, &bytes, 0o600, None)?;
    std::fs::rename(&path, dir.join("snapshot.json"))?;
    root_dir(dir)?.sync_all()?;
    Ok(())
}
pub(crate) fn mkdir_root(path: &Path, mode: u32) -> LaunchResult<()> {
    let parent = path
        .parent()
        .ok_or(LaunchError::Invalid("root directory parent"))?;
    let _ = root_dir(parent)?;
    DirBuilder::new().mode(mode).create(path)?;
    let _ = root_dir(path)?;
    Ok(())
}
pub(crate) fn now() -> LaunchResult<u64> {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .map_err(|_| LaunchError::Invalid("system clock"))
}
pub(crate) fn config(path: &Path) -> LaunchResult<RootConfig> {
    config_inner(path, true)
}
/// Bootstrap independently verifies only its selected mounted native artifact.
pub(crate) fn bootstrap_config(path: &Path) -> LaunchResult<RootConfig> {
    config_inner(path, false)
}
fn config_inner(path: &Path, verify_native: bool) -> LaunchResult<RootConfig> {
    require_root()?;
    let bytes = read_root(path, MAX_DOCUMENT)?;
    let config: RootConfig =
        serde_json::from_slice(&bytes).map_err(|_| LaunchError::Invalid("root config document"))?;
    let _ = root_dir(&config.state_root)?;
    let _ = root_dir(&config.runtime_root)?;
    if config.issuer_public_key.len() != 32
        || config.artifacts.is_empty()
        || config.artifacts.len() > 8
    {
        return Err(LaunchError::Invalid("root config bounds"));
    }
    for pin in [
        &config.bootstrap,
        &config.systemd_run,
        &config.systemctl,
        &config.setpriv,
    ] {
        let _ = verify_pin(pin)?;
    }
    for installed in &config.artifacts {
        if installed.arguments.len() > 32
            || installed
                .arguments
                .iter()
                .any(|arg| arg.len() > 4096 || arg.contains('\0'))
        {
            return Err(LaunchError::Invalid("fixed argument bounds"));
        }
        let identity = installed.identity()?;
        if identity.manifest.is_some() {
            if verify_native {
                let _ = VerifiedBundle::open(installed)?;
            }
        } else {
            let _ = verify_pin(&identity.entrypoint)?;
            for pin in &installed.immutable_files {
                let _ = verify_pin(pin)?;
            }
        }
    }
    Ok(config)
}
