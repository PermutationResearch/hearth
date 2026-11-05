use hearth_host::jail::JailConfig;
use std::io::Read;
use std::path::PathBuf;
use std::process::ExitCode;
use std::time::Duration;

use hearth_host::cert::CertAccess;
use hearth_host::firecracker::BlockCache;
use hearth_host::firecracker::BlockDiscard;
use hearth_host::host::{
    CreateRequest, Host, HostConfig, Recovery, Resize, RootfsSource, StopOutcome,
};
use hearth_host::model::{Machine, Power};
use hearth_host::sys::RealSys;
use hearth_host::{Error, Result, bail};
use hearth_host::{rpc, vsock};

const HELP: &str = "\
hearth-host: manage persistent Firecracker machines on this host

Every machine keeps its disk (a ZFS zvol), name and address across stop,
start, resize and clone. Run as root on a Linux host with KVM and a ZFS pool.

USAGE
  hearth-host [GLOBAL FLAGS] <command> [args]

COMMANDS
  image import <name> --kernel <vmlinux> (--rootfs-squashfs <file> | --rootfs-ext4 <file>)
               [--size-gib 2] [--os ubuntu]
                                    ext4 = a bare filesystem image, e.g. images/nixos `.#rootfs`
  image stage <dir>                 copy an artifact (manifest.json and the two files it
                                    names) into this host's staging; prints its artifact id
  image materialize <artifact-id> --manifest-sha256 <hex>
                                    check a staged artifact against its manifest and this
                                    host's system, import it; prints its receipt (again: same)
  image receipt <artifact-id>       the receipt of a materialized artifact
  image recover <import>            finish an interrupted import that wrote its record, or
                                    remove what it made (`image list` names interrupted ones)
  image unstage <artifact-id>       remove a staged artifact that was not materialized
  image list
  filesystem reconcile              after host reboot only; retains failed helper evidence
  machine create <name> --image <image> [--vcpus 2] [--mem-mib 1024] [--disk-gib <image size>]
                 [--user-ca <ca.pub>]
  machine start <name>              boot it and wait until SSH answers
  machine stop <name>               ask the guest to power off; kill after --stop-timeout-secs
  machine reconcile <name>          prove interrupted launch quiescent; never kills a live VMM
  machine resize <name> [--vcpus N] [--mem-mib N] [--disk-gib N]   stopped only; disks only grow
  machine clone <source> <new> [--user-ca <ca.pub>]
                                    copy-on-write clone of a stopped machine
  machine delete <name>             stopped only; clones of it keep their data
  machine list
  machine show <name>               JSON, including guest_ip, mac and dataset
  rpc                               one JSON request on stdin, one JSON response
                                    on stdout (the control plane's interface)

CERTIFICATE ACCESS
  --user-ca names an OpenSSH CA public key file. People log in to accounts
  provisioned at start, never as root. Without it, no certificate is accepted,
  including on a clone whose source accepted some.

GLOBAL FLAGS (or environment)
  --root <dir>              HEARTH_ROOT         state directory (default /var/lib/hearth)
  --pool <name>             HEARTH_POOL         ZFS pool (default hearth)
  --firecracker <path>      HEARTH_FIRECRACKER  static VMM (default /usr/bin/firecracker)
  --jailer <path>           HEARTH_JAILER       same-version static jailer (/usr/bin/jailer)
  --jail-base <dir>         HEARTH_JAIL_BASE    trusted existing root-owned jail base
  --jail-uid-base <n>       HEARTH_JAIL_UID_BASE  reserved UID base >=65536 (required to start)
  --jail-gid-base <n>       HEARTH_JAIL_GID_BASE  reserved GID base >=65536 (required to start)
  --jail-cgroup-parent <p>  HEARTH_JAIL_CGROUP_PARENT  delegated cgroup-v2 parent (hearth)
  --jail-memory-overhead-mib <n> HEARTH_JAIL_MEMORY_OVERHEAD_MIB  VMM headroom (256)
  --jail-pids-max <n>       HEARTH_JAIL_PIDS_MAX  per-VM process limit (128)
  --unsafe-direct-development  explicitly bypass jailer for local development only
  --block-discard           HEARTH_BLOCK_DISCARD=1  pass guest discards to the zvol (Firecracker >= 1.17.0)
  --script-snapshots        HEARTH_SCRIPT_SNAPSHOTS=1  enable the preprovisioned snapshot dataset
  --script-snapshot-removal HEARTH_SCRIPT_SNAPSHOT_REMOVAL=1  enable fenced snapshot collection
  --filesystem-systemd-run <path> HEARTH_FILESYSTEM_SYSTEMD_RUN (/usr/bin/systemd-run)
  --filesystem-systemctl <path> HEARTH_FILESYSTEM_SYSTEMCTL (/usr/bin/systemctl)
  --filesystem-python <path>    HEARTH_FILESYSTEM_PYTHON isolated Python interpreter
  --filesystem-hypervisor <path> HEARTH_FILESYSTEM_HYPERVISOR pinned native-architecture QEMU executable
  --filesystem-mknod <path>     HEARTH_FILESYSTEM_MKNOD (/usr/bin/mknod)
  --filesystem-kill <path>      HEARTH_FILESYSTEM_KILL (/usr/bin/kill)
  --filesystem-runtime <file>   HEARTH_FILESYSTEM_RUNTIME mandatory read-only runtime path manifest
  --filesystem-worker <path>    HEARTH_FILESYSTEM_WORKER static trusted appliance worker
  --filesystem-runner <path>    HEARTH_FILESYSTEM_RUNNER trusted Python libguestfs runner
  --filesystem-appliance <dir>  HEARTH_FILESYSTEM_APPLIANCE preprovisioned fixed appliance
  --filesystem-uid <n>         HEARTH_FILESYSTEM_UID reserved helper UID >=65536
  --filesystem-gid <n>         HEARTH_FILESYSTEM_GID reserved helper GID >=65536
  --boot-timeout-secs <n>   default 90
  --stop-timeout-secs <n>   default 30

JAILED LAUNCH PREREQUISITES
  Root-owned, non-writable binary/jail ancestry; same-version static ELF jailer
  and Firecracker; reserved per-slot UID/GID ranges; existing cgroup-v2 parent
  with memory and pids delegated. Hearth does not enable controllers. Launch
  fails closed when configuration or prerequisites are missing. Resource limits
  need platform capacity qualification. TAP filtering currently requires a
  same-host control plane; guest forwarding and IPv6 are denied. Jailed VMM
  stdout/stderr are discarded until bounded supervised capture exists; boot
  serial diagnostics are unavailable. Unsafe direct development retains logs.

FILESYSTEM PREREQUISITES
  Guest filesystems are parsed only in a KVM libguestfs appliance, including
  image import, growth and account writes. Provision its fixed image, Python
  binding, static worker, reserved identity and supported systemd sandbox first.
  There is no host-mount fallback, including in unsafe development mode.
  A failed helper blocks disk writers until reboot and explicit reconciliation.
  The runtime manifest lists one trusted absolute path per line: the exact Nix
  output closure, or explicitly provisioned conventional /usr, /bin, /sbin,
  /lib and /lib64 directories. No manifest or missing artifact means refusal.
  Interrupted VMM launches use machine reconcile: no live writer, populated
  cgroup, host disk/jail mount or residual TAP/filter may be present afterward.

EXAMPLES
  hearth-host image import ubuntu-24.04 --kernel vmlinux --rootfs-squashfs ubuntu-24.04.squashfs
  hearth-host image import nixos --os nixos --kernel result-1 --rootfs-ext4 result --size-gib 4
  hearth-host machine create dev --image ubuntu-24.04 --disk-gib 8
  hearth-host machine start dev
  hearth-host machine stop dev && hearth-host machine resize dev --vcpus 4 --disk-gib 16
  hearth-host machine clone dev dev-experiment

Exit status is 0 on success and 1 on any error, with the reason on stderr.
";

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match run(args) {
        Ok(()) => ExitCode::SUCCESS,
        Err(err) => {
            eprintln!("hearth-host: {err}");
            ExitCode::FAILURE
        }
    }
}

/// Flags and positionals of one invocation.
struct Args {
    positional: Vec<String>,
    flags: Vec<(String, String)>,
}

/// The operator's egress config; its presence turns egress on for this host.
const EGRESS_CONFIG: &str = "/etc/hearth/egress.toml";
/// Where `hearth-egress` listens for slot events.
const EGRESS_EVENTS: &str = "/run/hearth/egress.sock";
/// hearth-egress's `state_dir`; deploy/nixos/host.nix writes this value.
const EGRESS_STATE: &str = "/var/lib/hearth-egress";

const BOOL_FLAGS: &[&str] = &[
    "--help",
    "-h",
    "--unsafe-direct-development",
    "--block-discard",
    "--script-snapshots",
    "--script-snapshot-removal",
];

fn parse(raw: Vec<String>) -> Result<Args> {
    let mut args = Args {
        positional: Vec::new(),
        flags: Vec::new(),
    };
    let mut iter = raw.into_iter();
    while let Some(arg) = iter.next() {
        if BOOL_FLAGS.contains(&arg.as_str()) {
            args.flags.push((arg, String::new()));
        } else if let Some(stripped) = arg.strip_prefix("--") {
            let (key, value) = match stripped.split_once('=') {
                Some((k, v)) => (format!("--{k}"), v.to_string()),
                None => match iter.next() {
                    Some(v) => (arg.clone(), v),
                    None => bail!("{arg} needs a value"),
                },
            };
            args.flags.push((key, value));
        } else {
            args.positional.push(arg);
        }
    }
    Ok(args)
}

impl Args {
    fn take(&mut self, flag: &str) -> Option<String> {
        let i = self.flags.iter().position(|(k, _)| k == flag)?;
        Some(self.flags.remove(i).1)
    }

    fn take_num<T: std::str::FromStr>(&mut self, flag: &str) -> Result<Option<T>> {
        match self.take(flag) {
            None => Ok(None),
            Some(v) => v
                .parse()
                .map(Some)
                .map_err(|_| Error::msg(format!("{flag} expects a number, got {v:?}"))),
        }
    }

    /// `--user-ca <file>`, or no certificate access.
    fn cert_access(&mut self) -> Result<Option<CertAccess>> {
        match self.take("--user-ca") {
            None => Ok(None),
            Some(path) => {
                let user_ca = std::fs::read_to_string(&path)
                    .map_err(|e| Error::msg(format!("cannot read --user-ca {path}: {e}")))?;
                Ok(Some(CertAccess {
                    user_ca: user_ca.trim().to_string(),
                }))
            }
        }
    }

    fn require(&mut self, flag: &str) -> Result<String> {
        self.take(flag)
            .ok_or_else(|| Error::msg(format!("missing {flag}")))
    }

    fn finish(&self) -> Result<()> {
        if let Some((k, _)) = self.flags.first() {
            bail!("unknown flag {k} (see hearth-host --help)");
        }
        Ok(())
    }
}

fn positional(args: &[String], i: usize, what: &str) -> Result<String> {
    args.get(i)
        .cloned()
        .ok_or_else(|| Error::msg(format!("missing {what} (see hearth-host --help)")))
}

fn env_or(flag: Option<String>, var: &str, default: &str) -> String {
    flag.or_else(|| std::env::var(var).ok())
        .unwrap_or_else(|| default.to_string())
}

fn env_num(flag: Option<u32>, var: &str, default: u32) -> Result<u32> {
    if let Some(value) = flag {
        return Ok(value);
    }
    match std::env::var(var) {
        Ok(value) => value
            .parse()
            .map_err(|_| Error::msg(format!("{var} expects an unsigned number"))),
        Err(std::env::VarError::NotPresent) => Ok(default),
        Err(_) => Err(Error::msg(format!("{var} must be valid Unicode"))),
    }
}

fn run(raw: Vec<String>) -> Result<()> {
    let mut args = parse(raw)?;
    if args.take("--help").is_some() || args.take("-h").is_some() || args.positional.is_empty() {
        print!("{HELP}");
        return Ok(());
    }
    let cfg = HostConfig {
        root: PathBuf::from(env_or(
            args.take("--root"),
            "HEARTH_ROOT",
            "/var/lib/hearth",
        )),
        pool: env_or(args.take("--pool"), "HEARTH_POOL", "hearth"),
        firecracker: PathBuf::from(env_or(
            args.take("--firecracker"),
            "HEARTH_FIRECRACKER",
            "/usr/bin/firecracker",
        )),
        boot_timeout: Duration::from_secs(args.take_num("--boot-timeout-secs")?.unwrap_or(90)),
        stop_timeout: Duration::from_secs(args.take_num("--stop-timeout-secs")?.unwrap_or(30)),
    };
    let unsafe_direct = args.take("--unsafe-direct-development").is_some();
    let script_snapshots = if args.take("--script-snapshots").is_some() {
        true
    } else {
        match std::env::var("HEARTH_SCRIPT_SNAPSHOTS") {
            Ok(value) if value == "1" => true,
            Ok(value) if value == "0" => false,
            Err(std::env::VarError::NotPresent) => false,
            _ => bail!("HEARTH_SCRIPT_SNAPSHOTS must be 0 or 1"),
        }
    };
    let script_snapshot_removal = if args.take("--script-snapshot-removal").is_some() {
        true
    } else {
        match std::env::var("HEARTH_SCRIPT_SNAPSHOT_REMOVAL") {
            Ok(value) if value == "1" => true,
            Ok(value) if value == "0" => false,
            Err(std::env::VarError::NotPresent) => false,
            _ => bail!("HEARTH_SCRIPT_SNAPSHOT_REMOVAL must be 0 or 1"),
        }
    };
    if script_snapshot_removal && !script_snapshots {
        bail!("script snapshot removal requires the snapshot store");
    }
    let discard = if args.take("--block-discard").is_some() {
        BlockDiscard::On
    } else {
        match std::env::var("HEARTH_BLOCK_DISCARD") {
            Ok(value) => BlockDiscard::from_setting(&value)?,
            Err(std::env::VarError::NotPresent) => BlockDiscard::Off,
            Err(_) => bail!("HEARTH_BLOCK_DISCARD must be valid Unicode"),
        }
    };
    // Measurement seam only: the default stays `Unsafe`, measured against
    // `Writeback` by scripts/latency-cache.sh. Do not change the default
    // without the crash-after-guest-fsync proof.
    let block_cache = match std::env::var("HEARTH_BLOCK_CACHE") {
        Ok(value) => BlockCache::from_setting(&value)?,
        Err(std::env::VarError::NotPresent) => BlockCache::Unsafe,
        Err(_) => bail!("HEARTH_BLOCK_CACHE must be valid Unicode"),
    };
    let jail = JailConfig {
        jailer: PathBuf::from(env_or(
            args.take("--jailer"),
            "HEARTH_JAILER",
            "/usr/bin/jailer",
        )),
        base: PathBuf::from(env_or(
            args.take("--jail-base"),
            "HEARTH_JAIL_BASE",
            &cfg.root.join("jails").display().to_string(),
        )),
        uid_base: env_num(args.take_num("--jail-uid-base")?, "HEARTH_JAIL_UID_BASE", 0)?,
        gid_base: env_num(args.take_num("--jail-gid-base")?, "HEARTH_JAIL_GID_BASE", 0)?,
        cgroup_parent: env_or(
            args.take("--jail-cgroup-parent"),
            "HEARTH_JAIL_CGROUP_PARENT",
            "hearth",
        ),
        memory_overhead_mib: env_num(
            args.take_num("--jail-memory-overhead-mib")?,
            "HEARTH_JAIL_MEMORY_OVERHEAD_MIB",
            256,
        )?,
        pids_max: env_num(
            args.take_num("--jail-pids-max")?,
            "HEARTH_JAIL_PIDS_MAX",
            128,
        )?,
    };
    let filesystem = hearth_host::filesystem::FilesystemConfig {
        systemd_run: env_or(
            args.take("--filesystem-systemd-run"),
            "HEARTH_FILESYSTEM_SYSTEMD_RUN",
            "/usr/bin/systemd-run",
        )
        .into(),
        systemctl: env_or(
            args.take("--filesystem-systemctl"),
            "HEARTH_FILESYSTEM_SYSTEMCTL",
            "/usr/bin/systemctl",
        )
        .into(),
        python: env_or(
            args.take("--filesystem-python"),
            "HEARTH_FILESYSTEM_PYTHON",
            "/usr/bin/python3",
        )
        .into(),
        hypervisor: env_or(
            args.take("--filesystem-hypervisor"),
            "HEARTH_FILESYSTEM_HYPERVISOR",
            if cfg!(target_arch = "aarch64") {
                "/usr/bin/qemu-system-aarch64"
            } else {
                "/usr/bin/qemu-system-x86_64"
            },
        )
        .into(),
        mknod: env_or(
            args.take("--filesystem-mknod"),
            "HEARTH_FILESYSTEM_MKNOD",
            "/usr/bin/mknod",
        )
        .into(),
        kill: env_or(
            args.take("--filesystem-kill"),
            "HEARTH_FILESYSTEM_KILL",
            "/usr/bin/kill",
        )
        .into(),
        runtime: env_or(
            args.take("--filesystem-runtime"),
            "HEARTH_FILESYSTEM_RUNTIME",
            "/etc/hearth/filesystem-runtime",
        )
        .into(),
        worker: PathBuf::from(env_or(
            args.take("--filesystem-worker"),
            "HEARTH_FILESYSTEM_WORKER",
            "/usr/libexec/hearth-fs-worker",
        )),
        runner: PathBuf::from(env_or(
            args.take("--filesystem-runner"),
            "HEARTH_FILESYSTEM_RUNNER",
            "/usr/libexec/hearth-filesystem-helper.py",
        )),
        appliance: PathBuf::from(env_or(
            args.take("--filesystem-appliance"),
            "HEARTH_FILESYSTEM_APPLIANCE",
            "/usr/lib/guestfs/appliance",
        )),
        uid: env_num(
            args.take_num("--filesystem-uid")?,
            "HEARTH_FILESYSTEM_UID",
            0,
        )?,
        gid: env_num(
            args.take_num("--filesystem-gid")?,
            "HEARTH_FILESYSTEM_GID",
            0,
        )?,
    };
    let host = Host::new(cfg, RealSys)
        .with_filesystem(filesystem)
        .with_block_discard(discard)
        .with_block_cache(block_cache);
    // Egress is on only where the operator wrote its config (E-9).
    let host = if std::path::Path::new(EGRESS_CONFIG).exists() {
        host.with_egress(EGRESS_EVENTS)
            .with_egress_log(EGRESS_STATE)
    } else {
        host
    };
    let host = if script_snapshots {
        host.with_script_snapshots()
    } else {
        host
    };
    let host = if script_snapshot_removal {
        host.with_script_snapshot_removal()
    } else {
        host
    };
    let host = if unsafe_direct {
        host.unsafe_direct_development()
    } else {
        host.with_jailer(jail)
    };
    let pos = args.positional.clone();
    let group = pos[0].as_str();
    let command = pos.get(1).map(String::as_str).unwrap_or("");
    let max_positionals = match (group, command) {
        ("rpc", "") => Some(1),
        ("filesystem", "reconcile") | ("image", "list") | ("machine", "list") => Some(2),
        ("image", "import" | "stage" | "materialize" | "receipt" | "recover" | "unstage")
        | ("machine", "create" | "start" | "reconcile" | "stop" | "resize" | "delete" | "show") => {
            Some(3)
        }
        ("machine", "clone" | "connect") => Some(4),
        _ => None,
    };
    if let Some(max) = max_positionals
        && let Some(extra) = pos.get(max)
    {
        bail!("unexpected positional argument {extra:?} (see hearth-host --help)");
    }

    match (group, command) {
        ("filesystem", "reconcile") => {
            args.finish()?;
            host.reconcile_filesystem()?;
            println!(
                "filesystem ownership reconciled after reboot; operation markers and evidence retained"
            );
        }
        ("rpc", "") => {
            args.finish()?;
            // The control plane's key is forced to `rpc`; what it asked for
            // arrives here. `connect <machine> 22` relays SSH over vsock.
            if let Some((name, port)) =
                vsock::parse_connect(&std::env::var("SSH_ORIGINAL_COMMAND").unwrap_or_default())?
            {
                let stream = host.connect(&name, port)?;
                return vsock::relay(stream, std::io::stdin(), std::io::stdout());
            }
            let mut input = String::new();
            std::io::stdin()
                .take(rpc::MAX_REQUEST_BYTES as u64 + 1)
                .read_to_string(&mut input)?;
            println!("{}", rpc::handle_json(&host, &input));
        }
        ("image", "import") => {
            let name = positional(&pos, 2, "image name")?;
            let kernel = PathBuf::from(args.require("--kernel")?);
            let source = match (args.take("--rootfs-squashfs"), args.take("--rootfs-ext4")) {
                (Some(path), None) => RootfsSource::Squashfs(PathBuf::from(path)),
                (None, Some(path)) => RootfsSource::Ext4(PathBuf::from(path)),
                _ => bail!("pass exactly one of --rootfs-squashfs and --rootfs-ext4"),
            };
            let size = args.take_num("--size-gib")?.unwrap_or(2);
            let os = args.take("--os").unwrap_or_else(|| "ubuntu".to_string());
            args.finish()?;
            let image = host.image_import(&name, &os, &kernel, &source, size)?;
            println!(
                "imported image {} ({} GiB, {})",
                image.name, image.size_gib, image.os
            );
        }
        ("image", "stage") => {
            let dir = PathBuf::from(positional(&pos, 2, "artifact directory")?);
            args.finish()?;
            println!("{}", host.stage_image(&dir)?);
        }
        ("image", "materialize") => {
            let id = positional(&pos, 2, "artifact id")?;
            let digest = args.require("--manifest-sha256")?;
            args.finish()?;
            let receipt = host.materialize(&id, &digest)?;
            println!("{}", serde_json::to_string_pretty(&receipt)?);
        }
        ("image", "receipt") => {
            let id = positional(&pos, 2, "artifact id")?;
            args.finish()?;
            println!("{}", serde_json::to_string_pretty(&host.receipt(&id)?)?);
        }
        ("image", "recover") => {
            let token = positional(&pos, 2, "import")?;
            args.finish()?;
            match host.recover_import(&token)? {
                Recovery::Finished { image } => {
                    println!("finished import {token}: image {}", image.name)
                }
                Recovery::RolledBack => println!("rolled back import {token}"),
            }
        }
        ("image", "unstage") => {
            let id = positional(&pos, 2, "artifact id")?;
            args.finish()?;
            host.unstage(&id)?;
            println!("removed staged artifact {id}");
        }
        ("image", "list") => {
            args.finish()?;
            for attempt in host.import_attempts()? {
                eprintln!(
                    "hearth-host: import {} of image {} was interrupted; run `hearth-host image recover {}`",
                    attempt.token, attempt.image.name, attempt.token
                );
            }
            println!("{:<24} {:<10} {:>8}", "NAME", "OS", "SIZE");
            for image in host.images()? {
                println!(
                    "{:<24} {:<10} {:>6}Gi",
                    image.name, image.os, image.size_gib
                );
            }
        }
        ("machine", "create") => {
            let req = CreateRequest {
                name: positional(&pos, 2, "machine name")?,
                image: args.require("--image")?,
                vcpus: args.take_num("--vcpus")?.unwrap_or(2),
                mem_mib: args.take_num("--mem-mib")?.unwrap_or(1024),
                disk_gib: args.take_num("--disk-gib")?,
                cert_access: args.cert_access()?,
                artifact: None,
            };
            args.finish()?;
            let m = host.create(&req)?;
            println!("created {} ({}) at {}", m.name, m.image, m.slot.guest_ip());
        }
        ("machine", "start") => {
            let name = positional(&pos, 2, "machine name")?;
            args.finish()?;
            let m = host.start(&name)?;
            println!("started {} at {}", m.name, m.slot.guest_ip());
        }
        ("machine", "reconcile") => {
            let name = positional(&pos, 2, "machine name")?;
            args.finish()?;
            let machine = host.reconcile_launch(&name)?;
            println!(
                "reconciled {} as stopped after proving launch quiescence",
                machine.name
            );
        }
        ("machine", "stop") => {
            let name = positional(&pos, 2, "machine name")?;
            args.finish()?;
            match host.stop(&name)? {
                StopOutcome::Clean => println!("stopped {name}"),
                StopOutcome::Forced => {
                    println!("stopped {name} (forced: the guest did not power off in time)")
                }
                StopOutcome::AlreadyStopped => println!("{name} was already stopped"),
            }
        }
        ("machine", "resize") => {
            let name = positional(&pos, 2, "machine name")?;
            let resize = Resize {
                vcpus: args.take_num("--vcpus")?,
                mem_mib: args.take_num("--mem-mib")?,
                disk_gib: args.take_num("--disk-gib")?,
            };
            args.finish()?;
            if resize.vcpus.is_none() && resize.mem_mib.is_none() && resize.disk_gib.is_none() {
                bail!("nothing to resize: pass --vcpus, --mem-mib or --disk-gib");
            }
            let m = host.resize(&name, &resize)?;
            println!(
                "{}: {} vCPU, {} MiB, {} GiB disk",
                m.name, m.vcpus, m.mem_mib, m.disk_gib
            );
        }
        ("machine", "clone") => {
            let source = positional(&pos, 2, "source machine")?;
            let target = positional(&pos, 3, "new machine name")?;
            let access = args.cert_access()?;
            args.finish()?;
            let m = host.clone_machine(&source, &target, access)?;
            println!("cloned {source} to {} at {}", m.name, m.slot.guest_ip());
        }
        ("machine", "delete") => {
            let name = positional(&pos, 2, "machine name")?;
            args.finish()?;
            host.delete(&name)?;
            println!("deleted {name}");
        }
        ("machine", "list") => {
            args.finish()?;
            println!(
                "{:<20} {:<9} {:<15} {:>4} {:>7} {:>6}  {:<16} FROM",
                "NAME", "STATE", "ADDRESS", "CPU", "MEM", "DISK", "IMAGE"
            );
            for m in host.list()? {
                println!(
                    "{:<20} {:<9} {:<15} {:>4} {:>5}Mi {:>4}Gi  {:<16} {}",
                    m.name,
                    state_label(&m),
                    m.slot.guest_ip(),
                    m.vcpus,
                    m.mem_mib,
                    m.disk_gib,
                    m.image,
                    m.cloned_from.as_deref().unwrap_or("-")
                );
            }
        }
        ("machine", "show") => {
            let name = positional(&pos, 2, "machine name")?;
            args.finish()?;
            let m = host.show(&name)?;
            println!("{}", serde_json::to_string_pretty(&host.view(&m))?);
        }
        ("machine", "connect") => {
            let name = positional(&pos, 2, "machine name")?;
            let port: u32 = positional(&pos, 3, "vsock port")?
                .parse()
                .map_err(|_| hearth_host::Error::msg("the port is a number"))?;
            args.finish()?;
            let stream = host.connect(&name, port)?;
            vsock::relay(stream, std::io::stdin(), std::io::stdout())?;
        }
        _ => bail!(
            "unknown command {:?} (see hearth-host --help)",
            pos.join(" ")
        ),
    }
    Ok(())
}

fn state_label(m: &Machine) -> &'static str {
    match m.power {
        Power::Running { .. } => "running",
        Power::Stopped { .. } => "stopped",
    }
}
