//! Fail-closed Linux filesystem appliance launcher. No host mount or FUSE path.
//!
//! The operator provisions a fixed libguestfs appliance, its installed Python
//! binding/QEMU, a static worker, reserved numeric identity, and systemd with
//! PrivatePIDs support. This client never installs or weakens those prerequisites.

use std::fs::{self, File, OpenOptions};
use std::io::{Read, Seek, SeekFrom, Write};
use std::os::fd::OwnedFd;
use std::os::unix::fs::{FileTypeExt, MetadataExt, OpenOptionsExt, PermissionsExt};
use std::os::unix::net::UnixStream;
use std::os::unix::process::CommandExt;
use std::path::{Component, Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread;
use std::time::{Duration, Instant};

use crate::filesystem::{
    FilesystemConfig, MAX_REPLY_BYTES, MAX_REQUEST_BYTES, Operation, Reply, Request, Response,
    VERSION,
};
use crate::{Error, Result, bail};

const WALL: Duration = Duration::from_secs(120);
const CONTROL_WALL: Duration = Duration::from_secs(5);
const IO_POLL: Duration = Duration::from_millis(100);
const SYSTEMD_RUN: &str = "/usr/bin/systemd-run";
const SYSTEMCTL: &str = "/usr/bin/systemctl";

pub(super) fn validate(config: &FilesystemConfig) -> Result<()> {
    if !cfg!(target_os = "linux") {
        bail!("filesystem appliance requires Linux; no host-mount fallback");
    }
    if config.uid < 65_536
        || config.gid < 65_536
        || config.uid == u32::MAX
        || config.gid == u32::MAX
    {
        bail!("filesystem appliance requires reserved numeric UID/GID >= 65536");
    }
    for binary in [
        SYSTEMD_RUN,
        SYSTEMCTL,
        "/usr/bin/python3",
        "/usr/bin/mknod",
        "/usr/bin/kill",
    ] {
        // Distribution tool symlinks are canonicalized; their resolved ancestry
        // must still be trusted. Configuration paths themselves reject links.
        trusted_path(&fs::canonicalize(binary)?, Kind::Executable)?;
    }
    validate_hierarchy()?;
    trusted_path(&config.worker, Kind::Executable)?;
    static_elf(&config.worker)?;
    trusted_path(&config.runner, Kind::File)?;
    trusted_path(&config.appliance, Kind::Directory)?;
    for name in ["kernel", "initrd", "root"] {
        trusted_path(&config.appliance.join(name), Kind::File)?;
    }
    for name in fs::read_dir(&config.appliance)? {
        let name = name?.file_name();
        if !["kernel", "initrd", "root", "README.fixed"]
            .iter()
            .any(|allowed| name == *allowed)
        {
            bail!("filesystem appliance must be a fixed kernel/initrd/root directory");
        }
        trusted_path(&config.appliance.join(name), Kind::File)?;
    }
    Ok(())
}

pub(super) fn execute(
    config: &FilesystemConfig,
    request: &Request,
    workspace: &Path,
) -> Result<Reply> {
    validate(config)?;
    request.validate()?;
    trusted_path(workspace, Kind::Directory)?;
    if fs::metadata(workspace)?.mode() & 0o077 != 0 {
        bail!("filesystem workspace must be private to root");
    }
    let encoded = serde_json::to_vec(request)?;
    if encoded.len() > MAX_REQUEST_BYTES {
        bail!("filesystem request exceeds bound");
    }
    // The outer workspace and durable marker already belong to the caller. All
    // entries below are exclusive; any error leaves them for reboot recovery.
    let root = workspace.join("sandbox");
    fs::create_dir(&root)?;
    fs::set_permissions(&root, fs::Permissions::from_mode(0o755))?;
    for path in [
        "usr",
        "bin",
        "sbin",
        "lib",
        "lib64",
        "dev",
        "proc",
        "sys",
        "etc",
        "run",
        "work",
        "appliance",
        "tmp",
        "var",
        "var/tmp",
    ] {
        fs::create_dir(root.join(path))?;
    }
    let request_file = workspace.join("request.json");
    let mut file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o400)
        .open(&request_file)?;
    file.write_all(&encoded)?;
    file.sync_all()?;
    std::os::unix::fs::lchown(&request_file, Some(config.uid), Some(config.gid))?;
    let disk = workspace.join("disk");
    stage_device(&request.device, &disk, false, config.uid, config.gid)?;
    let kvm = workspace.join("kvm");
    stage_device(Path::new("/dev/kvm"), &kvm, true, config.uid, config.gid)?;
    let unit = format!("hearth-fs-{}.service", request.token);
    let args = unit_args(config, request, &root, &request_file, &disk, &kvm, &unit)?;
    // A launched unit may outlive systemd-run on any error. Always stop/kill and
    // prove its cgroup empty before accepting a response, including exit zero.
    let output = capture(SYSTEMD_RUN, &args, WALL, MAX_REPLY_BYTES);
    let cleanup = finish_unit(&unit);
    let output = output?;
    cleanup?;
    if !output.success || output.overflow {
        bail!(
            "filesystem appliance failed or exceeded output bound; writer reconciliation required"
        );
    }
    let response: Response = serde_json::from_slice(&output.stdout).map_err(|_| {
        Error::msg("invalid filesystem appliance response; writer reconciliation required")
    })?;
    if response.version != VERSION || response.token != request.token {
        bail!("filesystem appliance response identity mismatch");
    }
    let reply = response.result.ok_or_else(|| {
        Error::msg("filesystem appliance reported failure; writer reconciliation required")
    })?;
    request.validate_reply(&reply)?;
    Ok(reply)
}

fn unit_args(
    config: &FilesystemConfig,
    request: &Request,
    root: &Path,
    request_file: &Path,
    disk: &Path,
    kvm: &Path,
    unit: &str,
) -> Result<Vec<String>> {
    let mut args = vec![
        "--quiet".into(),
        "--wait".into(),
        "--pipe".into(),
        "--unit".into(),
        unit.into(),
    ];
    let mut property = |value: String| {
        args.push("--property".into());
        args.push(value);
    };
    for value in [
        "Type=exec",
        "Restart=no",
        "KillMode=control-group",
        "Slice=system.slice",
        "RuntimeMaxSec=120",
        "TimeoutStartSec=120",
        "TimeoutStopSec=3",
        "SendSIGKILL=yes",
        "SupplementaryGroups=",
        "UnsetEnvironment=LD_PRELOAD LD_LIBRARY_PATH LD_AUDIT LD_DEBUG LD_DEBUG_OUTPUT LD_PROFILE LD_PROFILE_OUTPUT LD_ORIGIN_PATH LD_USE_LOAD_BIAS LD_DYNAMIC_WEAK LD_BIND_NOT LD_BIND_NOW LD_SHOW_AUXV GLIBC_TUNABLES GCONV_PATH LOCPATH",
        "PrivateNetwork=yes",
        "PrivateDevices=yes",
        "PrivateTmp=yes",
        "PrivatePIDs=yes",
        "PrivateIPC=yes",
        "NoNewPrivileges=yes",
        "CapabilityBoundingSet=",
        "AmbientCapabilities=",
        "ProtectSystem=strict",
        "ProtectHome=yes",
        "ProtectControlGroups=yes",
        "ProtectKernelTunables=yes",
        "ProtectKernelModules=yes",
        "ProtectKernelLogs=yes",
        "ProtectClock=yes",
        "ProtectHostname=yes",
        "RestrictSUIDSGID=yes",
        "LockPersonality=yes",
        "RemoveIPC=yes",
        "UMask=0077",
        "RestrictAddressFamilies=AF_UNIX",
        "DevicePolicy=closed",
        "MemoryMax=1G",
        "MemorySwapMax=0",
        "TasksMax=128",
        "WorkingDirectory=/work",
        "Environment=HOME=/work LIBGUESTFS_TMPDIR=/work LIBGUESTFS_CACHEDIR=/work",
        "TemporaryFileSystem=/run:rw,nosuid,nodev,noexec,size=16M",
    ] {
        property(value.into());
    }
    property(format!("User={}", config.uid));
    property(format!("Group={}", config.gid));
    property(format!("RootDirectory={}", safe_path(root)?));
    // systemd's tmpfs option uid/gid make the only writable working tree usable
    // after privilege drop, without granting write access to host data.
    property(format!(
        "TemporaryFileSystem=/work:rw,nosuid,nodev,size=256M,mode=0700,uid={},gid={}",
        config.uid, config.gid
    ));
    for path in ["/usr", "/bin", "/sbin", "/lib", "/lib64"] {
        if Path::new(path).exists() {
            let resolved = fs::canonicalize(path)?;
            trusted_path(&resolved, Kind::Directory)?;
            property(format!(
                "BindReadOnlyPaths={}:{}",
                safe_path(&resolved)?,
                path
            ));
        }
    }
    for (source, target) in [
        (&config.runner, "/runner.py"),
        (&config.worker, "/hearth-worker"),
        (&config.appliance, "/appliance"),
        (&request_file.to_path_buf(), "/hearth-request.json"),
    ] {
        property(format!(
            "BindReadOnlyPaths={}:{}",
            safe_path(source)?,
            target
        ));
    }
    // DeviceAllow= names each device by its /dev path: systemd 257 and later
    // refuse any other path ("requires device node or pattern"). The staged
    // node bound in is the same major:minor (stage_device checks it), so the
    // policy is unchanged; a swapped path can only deny the bound node.
    for (staged, device, target) in [
        (disk, request.device.as_path(), "/dev/hearth-disk"),
        (kvm, Path::new("/dev/kvm"), "/dev/kvm"),
    ] {
        property(format!("BindPaths={}:{}", safe_path(staged)?, target));
        property(format!("DeviceAllow={} rw", safe_path(device)?));
    }
    if let Operation::ImportSquashfs { source } = &request.operation {
        trusted_path(source, Kind::File)?;
        property(format!(
            "BindReadOnlyPaths={}:/hearth-source",
            safe_path(source)?
        ));
    }
    args.extend(["/usr/bin/python3".into(), "-I".into(), "/runner.py".into()]);
    Ok(args)
}

fn stage_device(source: &Path, target: &Path, character: bool, uid: u32, gid: u32) -> Result<()> {
    let meta = fs::metadata(source)?;
    if !(if character {
        meta.file_type().is_char_device()
    } else {
        meta.file_type().is_block_device()
    }) {
        bail!("filesystem appliance device has unexpected type");
    }
    let rdev = meta.rdev();
    let major = ((rdev >> 8) & 0xfff) | ((rdev >> 32) & 0xffff_f000);
    let minor = (rdev & 0xff) | ((rdev >> 12) & 0xffff_ff00);
    let args = vec![
        "-m".into(),
        "600".into(),
        safe_path(target)?.into(),
        if character { "c" } else { "b" }.into(),
        major.to_string(),
        minor.to_string(),
    ];
    let out = capture("/usr/bin/mknod", &args, CONTROL_WALL, 4096)?;
    if !out.success || out.overflow || fs::symlink_metadata(target)?.rdev() != rdev {
        bail!("cannot stage exact filesystem appliance device");
    }
    std::os::unix::fs::lchown(target, Some(uid), Some(gid))?;
    Ok(())
}

fn validate_hierarchy() -> Result<()> {
    trusted_path(Path::new("/sys/fs/cgroup/system.slice"), Kind::Directory)?;
    let controllers = fs::read_to_string("/sys/fs/cgroup/cgroup.controllers")?;
    let delegated = fs::read_to_string("/sys/fs/cgroup/system.slice/cgroup.subtree_control")?;
    for required in ["memory", "pids"] {
        if !controllers
            .split_whitespace()
            .any(|value| value == required)
            || !delegated.split_whitespace().any(|value| value == required)
        {
            bail!(
                "filesystem appliance requires existing cgroup-v2 memory/pids delegation; Hearth does not enable controllers"
            );
        }
    }
    Ok(())
}

fn finish_unit(unit: &str) -> Result<()> {
    validate_hierarchy()?;
    // Even an apparently successful main process could have left a descendant.
    // Kill before stop; never treat a missing/failed show command as proof.
    let killed = capture(
        SYSTEMCTL,
        &[
            "kill".into(),
            "--kill-whom=all".into(),
            "--signal=KILL".into(),
            unit.into(),
        ],
        CONTROL_WALL,
        8192,
    );
    let stopped = capture(SYSTEMCTL, &["stop".into(), unit.into()], CONTROL_WALL, 8192);
    let shown = capture(
        SYSTEMCTL,
        &[
            "show".into(),
            "--all".into(),
            "--no-pager".into(),
            "--property=LoadState,ActiveState,SubState,MainPID,ControlGroup,Job".into(),
            unit.into(),
        ],
        CONTROL_WALL,
        8192,
    )?;
    let _ = killed; // stop plus explicit inventory proves absence even if kill raced exit.
    let text = std::str::from_utf8(&shown.stdout)
        .map_err(|_| Error::msg("invalid filesystem unit inventory"))?;
    let field = |name: &str| text.lines().find_map(|line| line.strip_prefix(name));
    let absent = field("LoadState=") == Some("not-found");
    if shown.overflow || (!shown.success && !absent) || (!absent && !stopped?.success) {
        bail!("cannot stop/inventory filesystem appliance unit; writer reconciliation required");
    }
    if !matches!(field("ActiveState="), Some("inactive") | Some("failed"))
        || field("MainPID=") != Some("0")
        || field("Job=") != Some("")
        || !matches!(field("SubState="), Some("dead") | Some("failed"))
    {
        bail!("filesystem appliance unit is not quiescent");
    }
    // Default transient services live directly in system.slice; no user-supplied
    // cgroup paths are accepted. Descendants cannot move out (read-only cgroups).
    if let Some(group) = field("ControlGroup=").filter(|value| !value.is_empty())
        && group != format!("/system.slice/{unit}")
    {
        bail!("unexpected filesystem appliance cgroup");
    }
    let events = Path::new("/sys/fs/cgroup/system.slice")
        .join(unit)
        .join("cgroup.events");
    match fs::read_to_string(events) {
        Ok(value) if value.lines().any(|line| line == "populated 0") => Ok(()),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(()),
        _ => Err(Error::msg(
            "filesystem appliance cgroup is not proven empty",
        )),
    }
}

struct Captured {
    success: bool,
    stdout: Vec<u8>,
    overflow: bool,
}

fn capture(program: &str, args: &[String], limit: Duration, cap: usize) -> Result<Captured> {
    let (stdout, stdout_child) = UnixStream::pair()?;
    let (stderr, stderr_child) = UnixStream::pair()?;
    stdout.set_read_timeout(Some(IO_POLL))?;
    stderr.set_read_timeout(Some(IO_POLL))?;
    let cancelled = Arc::new(AtomicBool::new(false));
    let overflow = Arc::new(AtomicBool::new(false));
    let mut child = Command::new(program)
        .env_clear()
        .env("PATH", "/usr/sbin:/usr/bin:/sbin:/bin")
        .env("LANG", "C")
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::from(OwnedFd::from(stdout_child)))
        .stderr(Stdio::from(OwnedFd::from(stderr_child)))
        .process_group(0)
        .spawn()?;
    let readers: Vec<_> = [stdout, stderr]
        .into_iter()
        .map(|stream| {
            let cancelled = cancelled.clone();
            let overflow = overflow.clone();
            thread::spawn(move || drain(stream, cap, &cancelled, &overflow))
        })
        .collect();
    let deadline = Instant::now() + limit;
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break Ok(status.success()),
            Ok(None) if Instant::now() < deadline && !overflow.load(Ordering::Relaxed) => {
                thread::sleep(Duration::from_millis(10))
            }
            Ok(None) => {
                kill_group(child.id());
                let _ = child.kill();
                let reap = Instant::now() + CONTROL_WALL;
                while Instant::now() < reap {
                    if child.try_wait().ok().flatten().is_some() {
                        break;
                    }
                    thread::sleep(Duration::from_millis(10));
                }
                break Err(Error::msg(
                    "filesystem command exceeded deadline/output bound",
                ));
            }
            Err(_) => {
                break Err(Error::msg("cannot inventory filesystem command"));
            }
        }
    };
    // Readers have timed reads and always join, even when a writer's exit cannot
    // be proven. A normal EOF drain gets a short bounded grace before cancellation.
    let drain_deadline = Instant::now() + Duration::from_secs(1);
    while Instant::now() < drain_deadline && readers.iter().any(|reader| !reader.is_finished()) {
        thread::sleep(Duration::from_millis(10));
    }
    let incomplete = readers.iter().any(|reader| !reader.is_finished());
    cancelled.store(true, Ordering::Relaxed);
    let mut output = Vec::new();
    let mut reader_failed = false;
    for (index, reader) in readers.into_iter().enumerate() {
        match reader.join() {
            Ok(Ok(bytes)) if index == 0 => output = bytes,
            Ok(Ok(_)) => {}
            _ => reader_failed = true,
        }
    }
    if reader_failed {
        bail!("filesystem output reader failed");
    }
    if incomplete {
        bail!("filesystem command retained output descriptors");
    }
    Ok(Captured {
        success: status?,
        stdout: output,
        overflow: overflow.load(Ordering::Relaxed),
    })
}

fn drain(
    mut stream: UnixStream,
    cap: usize,
    cancelled: &AtomicBool,
    overflow: &AtomicBool,
) -> Result<Vec<u8>> {
    let mut bytes = Vec::new();
    let mut buffer = [0u8; 4096];
    while !cancelled.load(Ordering::Relaxed) {
        match stream.read(&mut buffer) {
            Ok(0) => return Ok(bytes),
            Ok(count) => {
                let keep = count.min(cap.saturating_sub(bytes.len()));
                bytes.extend_from_slice(&buffer[..keep]);
                if count > keep {
                    overflow.store(true, Ordering::Relaxed);
                }
            }
            Err(err)
                if matches!(
                    err.kind(),
                    std::io::ErrorKind::WouldBlock
                        | std::io::ErrorKind::TimedOut
                        | std::io::ErrorKind::Interrupted
                ) => {}
            Err(err) => return Err(err.into()),
        }
    }
    Ok(bytes)
}

fn kill_group(pid: u32) {
    if let Ok(mut command) = Command::new("/usr/bin/kill")
        .env_clear()
        .env("PATH", "/usr/sbin:/usr/bin:/sbin:/bin")
        .env("LANG", "C")
        .args(["-KILL", "--", &format!("-{pid}")])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
    {
        let deadline = Instant::now() + CONTROL_WALL;
        while Instant::now() < deadline {
            if command.try_wait().ok().flatten().is_some() {
                return;
            }
            thread::sleep(Duration::from_millis(10));
        }
        let _ = command.kill();
        let _ = command.try_wait();
    }
}

#[derive(Clone, Copy)]
enum Kind {
    File,
    Directory,
    Executable,
}

fn safe_path(path: &Path) -> Result<&str> {
    let value = path
        .to_str()
        .ok_or_else(|| Error::msg("filesystem appliance path must be UTF-8"))?;
    if !path.is_absolute()
        || !value
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"/._-".contains(&b))
        || path
            .components()
            .any(|c| matches!(c, Component::ParentDir | Component::CurDir))
    {
        bail!(
            "filesystem appliance paths must be normalized absolute paths without systemd specifiers"
        );
    }
    Ok(value)
}

fn trusted_path(path: &Path, kind: Kind) -> Result<()> {
    safe_path(path)?;
    let mut current = PathBuf::new();
    for component in path.components() {
        current.push(component);
        let meta = fs::symlink_metadata(&current)?;
        if meta.uid() != 0 || meta.mode() & 0o022 != 0 || meta.file_type().is_symlink() {
            bail!("filesystem appliance paths require root-owned non-writable ancestry");
        }
    }
    let meta = fs::metadata(path)?;
    let valid = match kind {
        Kind::Directory => meta.is_dir(),
        Kind::File => meta.is_file(),
        Kind::Executable => meta.is_file() && meta.mode() & 0o111 != 0,
    };
    if !valid {
        bail!("filesystem appliance prerequisite has unexpected type");
    }
    Ok(())
}

fn static_elf(path: &Path) -> Result<()> {
    let mut file = File::open(path)?;
    let mut header = [0u8; 64];
    file.read_exact(&mut header)?;
    if &header[..4] != b"\x7fELF" || header[4] != 2 || header[5] != 1 {
        bail!("filesystem worker must be a static 64-bit little-endian ELF");
    }
    let offset = u64::from_le_bytes(header[32..40].try_into().unwrap());
    let size = u16::from_le_bytes(header[54..56].try_into().unwrap());
    let count = u16::from_le_bytes(header[56..58].try_into().unwrap());
    if size < 56
        || count == 0
        || count > 4096
        || offset
            .checked_add(u64::from(size) * u64::from(count))
            .is_none_or(|end| end > file.metadata().map(|m| m.len()).unwrap_or(0))
    {
        bail!("invalid static filesystem worker ELF program headers");
    }
    for index in 0..count {
        file.seek(SeekFrom::Start(offset + u64::from(index) * u64::from(size)))?;
        let mut kind = [0u8; 4];
        file.read_exact(&mut kind)?;
        if u32::from_le_bytes(kind) == 3 {
            bail!("filesystem worker must not use a host dynamic interpreter");
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn device_allow_names_devices_by_their_dev_paths() {
        let config = FilesystemConfig {
            worker: "/usr/local/libexec/hearth/hearth-fs-worker".into(),
            runner: "/usr/local/libexec/hearth/hearth-filesystem-helper.py".into(),
            appliance: "/usr/local/lib/hearth/appliance".into(),
            uid: 1_999_999,
            gid: 1_999_999,
        };
        let request = Request {
            version: VERSION,
            token: "0".repeat(32),
            device: "/dev/zvol/hearth/machines/dev".into(),
            operation: Operation::Grow {},
        };
        let workspace = Path::new("/var/lib/hearth/tmp/filesystem-test");
        let args = unit_args(
            &config,
            &request,
            &workspace.join("sandbox"),
            &workspace.join("request.json"),
            &workspace.join("disk"),
            &workspace.join("kvm"),
            "hearth-fs-test.service",
        )
        .unwrap();
        let allowed: Vec<&str> = args
            .iter()
            .filter_map(|arg| arg.strip_prefix("DeviceAllow="))
            .collect();
        assert_eq!(
            allowed,
            ["/dev/zvol/hearth/machines/dev rw", "/dev/kvm rw"],
            "systemd 257+ refuses DeviceAllow= paths outside /dev; got {allowed:?}"
        );
        assert!(
            args.contains(&format!(
                "BindPaths={}:/dev/hearth-disk",
                workspace.join("disk").display()
            )),
            "the disk is still bound from the staged node"
        );
    }

    #[test]
    fn captures_output_and_reaps_owned_process() {
        let out = capture(
            "/bin/sh",
            &[
                "-c".into(),
                "printf controlled; printf diagnostic >&2".into(),
            ],
            Duration::from_secs(2),
            100,
        )
        .unwrap();
        assert!(out.success);
        assert_eq!(out.stdout, b"controlled");
        assert!(!out.overflow);
    }

    #[test]
    fn enforces_output_bound_without_retaining_unbounded_bytes() {
        let out = capture(
            "/bin/sh",
            &["-c".into(), "printf 123456789".into()],
            Duration::from_secs(2),
            4,
        );
        assert!(match out.as_ref() {
            Err(_) => true,
            Ok(out) => out.overflow && out.stdout.len() <= 4,
        });
    }

    #[test]
    fn enforces_wall_deadline_on_owned_process() {
        let start = Instant::now();
        let result = capture(
            "/bin/sh",
            &["-c".into(), "exec sleep 20".into()],
            Duration::from_millis(50),
            100,
        );
        assert!(result.is_err());
        assert!(start.elapsed() < Duration::from_secs(3));
    }

    #[test]
    fn retained_output_descriptor_allows_bounded_reader_cancellation() {
        let (reader, _owned_writer) = UnixStream::pair().unwrap();
        reader.set_read_timeout(Some(IO_POLL)).unwrap();
        let cancelled = Arc::new(AtomicBool::new(false));
        let reader_cancelled = cancelled.clone();
        let work =
            thread::spawn(move || drain(reader, 100, &reader_cancelled, &AtomicBool::new(false)));
        cancelled.store(true, Ordering::Relaxed);
        let start = Instant::now();
        assert!(work.join().unwrap().unwrap().is_empty());
        assert!(start.elapsed() < Duration::from_secs(1));
    }

    #[test]
    fn external_commands_receive_only_fixed_environment() {
        let output = capture("/usr/bin/env", &[], Duration::from_secs(2), 1024).unwrap();
        assert!(output.success);
        let text = std::str::from_utf8(&output.stdout).unwrap();
        assert_eq!(text.lines().count(), 2);
        assert!(text.lines().any(|line| line == "LANG=C"));
        assert!(
            text.lines()
                .any(|line| line == "PATH=/usr/sbin:/usr/bin:/sbin:/bin")
        );
    }

    #[test]
    fn rejects_systemd_path_specifiers_and_delimiters() {
        for path in [
            "/root/%n",
            "/root/a:b",
            "/root/a b",
            "/root/../secret",
            "relative",
        ] {
            assert!(safe_path(Path::new(path)).is_err(), "accepted {path}");
        }
        assert!(safe_path(Path::new("/srv/hearth/fs_0123/disk")).is_ok());
    }
}
