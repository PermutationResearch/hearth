pub mod accounts;
mod capacity;
mod cleanup;
mod connect;
mod filesystem;
mod jail;
mod network;
mod recovery;

use std::fs::{self, File, OpenOptions};
use std::net::{SocketAddr, SocketAddrV4};
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use crate::cert::CertAccess;
use crate::filesystem::{FilesystemConfig, Operation, Reply};
use crate::firecracker;
use crate::jail::{JailConfig, LaunchMode};
use crate::model::{Image, Machine, MachineView, Power, StopKind};
use crate::names;
use crate::net;
use crate::store::{Layout, read_json, write_json_atomic};
use crate::sys::Sys;
use crate::{Error, Result, bail};

pub const MAX_VCPUS: u8 = 32;
pub const MIN_MEM_MIB: u32 = 128;
pub const MAX_MEM_MIB: u32 = 262_144;
pub const MAX_DISK_GIB: u32 = 16_384;

const POLL: Duration = Duration::from_millis(200);
const KILL_GRACE_POLLS: u32 = 25;
const DEVICE_TIMEOUT: Duration = Duration::from_secs(10);

#[derive(Clone, Debug)]
pub struct HostConfig {
    /// State directory, e.g. `/var/lib/hearth`.
    pub root: PathBuf,
    /// ZFS pool holding `<pool>/images/*` and `<pool>/machines/*`.
    pub pool: String,
    pub firecracker: PathBuf,
    pub boot_timeout: Duration,
    pub stop_timeout: Duration,
}

#[derive(Clone, Debug)]
pub struct CreateRequest {
    pub name: String,
    pub image: String,
    pub vcpus: u8,
    pub mem_mib: u32,
    /// Defaults to the image size.
    pub disk_gib: Option<u32>,
    pub cert_access: Option<CertAccess>,
}

#[derive(Clone, Debug, Default)]
pub struct Resize {
    pub vcpus: Option<u8>,
    pub mem_mib: Option<u32>,
    pub disk_gib: Option<u32>,
}

#[derive(Clone, Debug)]
pub enum RootfsSource {
    /// A squashfs tree, unpacked and written into a fresh ext4 filesystem.
    Squashfs(PathBuf),
    /// A bare ext4 filesystem image, copied as is and grown.
    Ext4(PathBuf),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StopOutcome {
    Clean,
    Forced,
    AlreadyStopped,
}

pub struct Host<S: Sys> {
    cfg: HostConfig,
    layout: Layout,
    sys: S,
    launch: LaunchMode,
    filesystem: Option<FilesystemConfig>,
}

impl<S: Sys> Host<S> {
    pub fn new(cfg: HostConfig, sys: S) -> Self {
        let layout = Layout::new(cfg.root.clone());
        let launch = LaunchMode::Jailed(JailConfig::unconfigured(cfg.root.join("jails")));
        Host {
            cfg,
            layout,
            sys,
            launch,
            filesystem: None,
        }
    }

    pub fn with_filesystem(mut self, config: FilesystemConfig) -> Self {
        self.filesystem = Some(config);
        self
    }

    pub fn with_jailer(mut self, config: JailConfig) -> Self {
        self.launch = LaunchMode::Jailed(config);
        self
    }

    /// Explicit unsafe development seam. Production launch never falls back
    /// to this mode when jailer configuration or environment checks fail.
    pub fn unsafe_direct_development(mut self) -> Self {
        self.launch = LaunchMode::UnsafeDirectDevelopment;
        self
    }

    pub fn sys(&self) -> &S {
        &self.sys
    }

    pub fn layout(&self) -> &Layout {
        &self.layout
    }

    // ---- images -----------------------------------------------------------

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
        if self.layout.image_json(name).exists() {
            bail!("image {name} already exists");
        }
        let dataset = self.image_dataset(name);
        if self.dataset_exists(&dataset)? {
            bail!(
                "zfs dataset {dataset} already exists but has no image record; remove it or pick another name"
            );
        }
        self.ensure_dataset(&format!("{}/images", self.cfg.pool))?;

        let result = match source {
            RootfsSource::Squashfs(squashfs) => {
                self.volume_from_squashfs(&dataset, squashfs, size_gib)
            }
            RootfsSource::Ext4(image) => self.volume_from_ext4(&dataset, image, size_gib),
        };
        if let Err(err) = result {
            if self.require_complete_filesystem().is_ok() {
                let _ = self.sys.run("zfs", &["destroy", "-r", &dataset]);
            }
            return Err(err);
        }

        fs::create_dir_all(self.layout.images_dir())?;
        fs::copy(kernel, self.layout.image_kernel(name))
            .map_err(|e| Error::msg(format!("could not copy kernel {}: {e}", kernel.display())))?;
        let image = Image {
            name: name.to_string(),
            os: os.to_string(),
            kernel_path: self.layout.image_kernel(name),
            size_gib,
            created_at_unix: now_unix(),
        };
        write_json_atomic(&self.layout.image_json(name), &image)?;
        Ok(image)
    }

    fn volume_from_squashfs(&self, dataset: &str, squashfs: &Path, size_gib: u32) -> Result<()> {
        let size = format!("{size_gib}G");
        self.sh("zfs", &["create", "-s", "-V", &size, dataset])?;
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
    fn volume_from_ext4(&self, dataset: &str, image: &Path, size_gib: u32) -> Result<()> {
        let bytes = fs::metadata(image)
            .map_err(|e| Error::msg(format!("cannot read {}: {e}", image.display())))?
            .len();
        if bytes > u64::from(size_gib) << 30 {
            bail!(
                "{} is {bytes} bytes, larger than the {size_gib} GiB image size",
                image.display()
            );
        }
        self.sh(
            "zfs",
            &["create", "-s", "-V", &format!("{size_gib}G"), dataset],
        )?;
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

    pub fn images(&self) -> Result<Vec<Image>> {
        let mut images = Vec::new();
        let Ok(entries) = fs::read_dir(self.layout.images_dir()) else {
            return Ok(images);
        };
        for entry in entries {
            let path = entry?.path();
            if path.extension().is_some_and(|e| e == "json") {
                images.push(read_json(&path)?);
            }
        }
        images.sort_by(|a: &Image, b| a.name.cmp(&b.name));
        Ok(images)
    }

    fn load_image(&self, name: &str) -> Result<Image> {
        let path = self.layout.image_json(name);
        if !path.exists() {
            bail!("no image named {name}");
        }
        read_json(&path)
    }

    // ---- machines ---------------------------------------------------------

    pub fn create(&self, req: &CreateRequest) -> Result<Machine> {
        names::validate("machine", &req.name)?;
        check_range("vcpus", u32::from(req.vcpus), 1, u32::from(MAX_VCPUS))?;
        check_range("memory (MiB)", req.mem_mib, MIN_MEM_MIB, MAX_MEM_MIB)?;
        if let Some(access) = &req.cert_access {
            access.validate()?;
        }
        let _lock = self.lock()?;
        self.require_filesystem_ready()?;
        let image = self.load_image(&req.image)?;
        let disk_gib = req.disk_gib.unwrap_or(image.size_gib);
        check_range("disk (GiB)", disk_gib, image.size_gib, MAX_DISK_GIB)
            .map_err(|_| Error::msg(format!(
                "disk must be between the image size ({} GiB) and {MAX_DISK_GIB} GiB, got {disk_gib}",
                image.size_gib
            )))?;
        self.ensure_new_machine(&req.name)?;
        let slot = net::allocate(self.all_machines()?.iter().map(|m| m.slot))?;

        let dataset = self.machine_dataset(&req.name);
        self.ensure_dataset(&format!("{}/machines", self.cfg.pool))?;
        let origin = format!("{}@base", self.image_dataset(&image.name));
        let machine = Machine {
            name: req.name.clone(),
            image: image.name.clone(),
            vcpus: req.vcpus,
            mem_mib: req.mem_mib,
            disk_gib,
            slot,
            power: Power::Stopped { last_stop: None },
            cloned_from: None,
            created_at_unix: now_unix(),
            cert_access: req.cert_access.clone(),
        };
        // Reserve our state directory exclusively before cloning. A stale or
        // externally created directory must never be adopted and rolled back.
        fs::create_dir_all(self.layout.machines_dir())?;
        let state = self.layout.machine_dir(&req.name);
        fs::create_dir(&state)
            .map_err(|err| Error::msg(format!("cannot reserve {}: {err}", state.display())))?;
        let mut cloned = false;
        let built = (|| {
            self.sh("zfs", &["clone", &origin, &dataset])?;
            cloned = true;
            if disk_gib > image.size_gib {
                self.grow_disk(&dataset, disk_gib)?;
            }
            self.personalize(&machine)?;
            self.save(&machine)
        })();
        if let Err(err) = built {
            return Err(self.rollback_create(&req.name, cloned, err));
        }
        Ok(machine)
    }

    pub fn start(&self, name: &str) -> Result<Machine> {
        Ok(self.start_with(name, None)?.0)
    }

    /// Start, first writing `accounts` (when given) into the stopped disk:
    /// the people who may reach the machine now (see [`accounts`]).
    /// An interrupted reconciliation requires another explicit account list;
    /// direct starts are allowed only when accounts are complete.
    pub fn start_with(
        &self,
        name: &str,
        people: Option<&[accounts::Account]>,
    ) -> Result<(Machine, Option<accounts::Applied>)> {
        let _lock = self.lock()?;
        let mut machine = self.refresh(self.load(name)?)?;
        if machine.is_running() {
            bail!("machine {name} is already running");
        }
        self.require_complete_filesystem()?;
        let jail_config = self.validate_launch()?;
        self.require_complete_growth(name)?;
        let image = self.load_image(&machine.image)?;
        let applied = match people {
            Some(list) => {
                accounts::validate(list)?;
                let os = accounts::GuestOs::from_image(&image.os);
                self.require_filesystem_ready()?;
                self.require_idle_disk(&machine)?;
                let marker = self.layout.accounts_incomplete(name);
                replace_file(&marker, "account reconciliation incomplete\n", 0o600)?;
                let reply = self.apply_filesystem(
                    &self.device(&self.machine_dataset(name)),
                    Operation::Accounts {
                        machine: name.into(),
                        os,
                        accounts: list.to_vec(),
                    },
                    &self.layout.mount_point(name),
                )?;
                let Reply::Accounts(applied) = reply else {
                    bail!("unexpected account response");
                };
                fs::remove_file(&marker)?;
                File::open(self.layout.machine_dir(name))?.sync_all()?;
                Some(applied)
            }
            None => {
                self.require_complete_accounts(name)?;
                None
            }
        };
        self.require_idle_disk(&machine)?;
        let dataset = self.machine_dataset(name);
        let vsock = self.layout.vsock_socket(name);
        let _ = fs::remove_file(&vsock);
        let config =
            firecracker::vm_config(&machine, &image.kernel_path, &self.device(&dataset), &vsock);
        write_json_atomic(&self.layout.vm_config(name), &config)?;
        let api = self.layout.api_socket(name);
        let _ = fs::remove_file(&api);

        let jailed = jail_config
            .as_ref()
            .map(|config| self.prepare_jail(&machine, &image, config))
            .transpose()?;

        // Durable intent makes a process-death window explicit even if no PID
        // was saved. An unresolved intent never authorizes a new disk writer.
        let launch = self.layout.machine_dir(name).join("launch-incomplete");
        replace_file(&launch, "launch reconciliation required\n", 0o600)?;
        if let Err(err) = self.tap_up(machine.slot) {
            let cleanup = self.cleanup_jail(name);
            fs::remove_file(&launch)?;
            return Err(match cleanup {
                Ok(()) => err,
                Err(cleanup) => Error::msg(format!("{err}; jail cleanup incomplete: {cleanup}")),
            });
        }
        let spawned = match &jailed {
            Some(spec) => self.sys.spawn_jailed(spec, &self.layout.serial_log(name)),
            None => self.sys.spawn_firecracker(
                &self.cfg.firecracker,
                &api,
                &self.layout.vm_config(name),
                &self.layout.serial_log(name),
            ),
        };
        let pid = match spawned {
            Ok(pid) => pid,
            Err(err) => {
                let cleanup = self
                    .tap_down(machine.slot)
                    .and_then(|_| self.cleanup_jail(name));
                fs::remove_file(&launch)?;
                return Err(match cleanup {
                    Ok(()) => err,
                    Err(cleanup) => {
                        Error::msg(format!("{err}; network cleanup incomplete: {cleanup}"))
                    }
                });
            }
        };
        // Record the pid before waiting, so a crash during boot is reconciled
        // by the next command instead of leaving an orphan VMM.
        machine.power = Power::Running { pid };
        if let Err(err) = self.save(&machine) {
            self.kill_vmm(pid, name);
            // Keep launch intent and state: a failed save is not proof that
            // the VMM has stopped. The next operation inventories it again.
            return Err(err);
        }
        fs::remove_file(&launch)?;
        File::open(self.layout.machine_dir(name))?.sync_all()?;

        let ssh = SocketAddr::V4(SocketAddrV4::new(machine.slot.guest_ip(), 22));
        if let Err(err) = self.sys.wait_for_tcp(ssh, self.cfg.boot_timeout) {
            self.kill_vmm(pid, name);
            if self.sys.process_alive(pid, &self.marker(name)) {
                bail!(
                    "machine {name} failed boot and VMM cleanup could not be proved; reconciliation required: {err}"
                );
            }
            self.tap_down(machine.slot)?;
            self.cleanup_jail(name)?;
            let _ = fs::remove_file(&api);
            machine.power = Power::Stopped {
                last_stop: Some(StopKind::Forced),
            };
            self.save(&machine)?;
            if jailed.is_some() {
                bail!(
                    "machine {name} did not come up ({err}); jailed serial capture is disabled, so boot stdout/stderr diagnostics are unavailable"
                );
            }
            bail!(
                "machine {name} did not come up ({err}); unsafe development serial log: {}",
                self.layout.serial_log(name).display()
            );
        }
        Ok((machine, applied))
    }

    fn require_complete_accounts(&self, name: &str) -> Result<()> {
        match fs::symlink_metadata(self.layout.accounts_incomplete(name)) {
            Ok(_) => bail!(
                "machine {name} has incomplete account reconciliation; start with an explicit account list to repair it"
            ),
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(err) => Err(err.into()),
        }
    }

    pub fn stop(&self, name: &str) -> Result<StopOutcome> {
        let _lock = self.lock()?;
        let mut machine = self.refresh(self.load(name)?)?;
        let Power::Running { pid } = machine.power else {
            self.require_idle_disk(&machine)?;
            self.cleanup_jail(name)?;
            return Ok(StopOutcome::AlreadyStopped);
        };
        let marker = self.marker(name);
        let deadline = Instant::now() + self.cfg.stop_timeout;

        // Ask the guest first so it flushes its filesystem. The connection
        // drops as it powers off, so ssh's exit status says nothing.
        let mut args = self.ssh_args(&machine)?;
        args.extend(["systemctl".to_string(), "poweroff".to_string()]);
        let argv: Vec<&str> = args.iter().map(String::as_str).collect();
        let _ = self.sys.run_bounded(
            "ssh",
            &argv,
            deadline.saturating_duration_since(Instant::now()),
        );

        let polls = (deadline
            .saturating_duration_since(Instant::now())
            .as_millis()
            / POLL.as_millis()) as u32;
        let outcome = if self.wait_exit(pid, &marker, polls) {
            StopOutcome::Clean
        } else {
            self.kill_vmm(pid, name);
            if self.sys.process_alive(pid, &marker) {
                bail!("machine {name} (pid {pid}) is still running after SIGKILL");
            }
            StopOutcome::Forced
        };

        self.tap_down(machine.slot)?;
        self.cleanup_jail(name)?;
        let _ = fs::remove_file(self.layout.api_socket(name));
        machine.power = Power::Stopped {
            last_stop: Some(match outcome {
                StopOutcome::Forced => StopKind::Forced,
                _ => StopKind::Clean,
            }),
        };
        self.save(&machine)?;
        let launch = self.layout.machine_dir(name).join("launch-incomplete");
        if launch.exists() {
            fs::remove_file(launch)?;
        }
        Ok(outcome)
    }

    /// CPU and memory apply on the next boot. Disks only grow: shrinking a
    /// live filesystem's block device would destroy data.
    pub fn resize(&self, name: &str, resize: &Resize) -> Result<Machine> {
        let _lock = self.lock()?;
        let mut machine = self.refresh(self.load(name)?)?;
        if machine.is_running() {
            bail!("machine {name} is running; stop it before resizing");
        }
        self.require_idle_disk(&machine)?;
        if let Some(vcpus) = resize.vcpus {
            check_range("vcpus", u32::from(vcpus), 1, u32::from(MAX_VCPUS))?;
            machine.vcpus = vcpus;
        }
        if let Some(mem) = resize.mem_mib {
            check_range("memory (MiB)", mem, MIN_MEM_MIB, MAX_MEM_MIB)?;
            machine.mem_mib = mem;
        }
        if let Some(disk) = resize.disk_gib {
            if disk < machine.disk_gib {
                bail!(
                    "disk can only grow: {name} has {} GiB, asked for {disk} GiB",
                    machine.disk_gib
                );
            }
            check_range("disk (GiB)", disk, 1, MAX_DISK_GIB)?;
            self.grow_disk(&self.machine_dataset(name), disk)?;
            machine.disk_gib = disk;
        }
        self.save(&machine)?;
        Ok(machine)
    }

    /// Copy-on-write clone of a stopped machine. The clone gets its own name,
    /// address, SSH host keys and machine-id; its data starts identical and
    /// diverges from there.
    /// `cert_access` is the clone's own: a clone never inherits its source's
    /// principals, or a certificate for the source would open the clone.
    pub fn clone_machine(
        &self,
        source: &str,
        target: &str,
        cert_access: Option<CertAccess>,
    ) -> Result<Machine> {
        names::validate("machine", target)?;
        if let Some(access) = &cert_access {
            access.validate()?;
        }
        let _lock = self.lock()?;
        self.require_filesystem_ready()?;
        let src = self.refresh(self.load(source)?)?;
        if src.is_running() {
            bail!("machine {source} is running; stop it before cloning so its disk is consistent");
        }
        self.require_complete_accounts(source)?;
        self.require_complete_growth(source)?;
        self.require_idle_disk(&src)?;
        self.ensure_new_machine(target)?;
        let slot = net::allocate(self.all_machines()?.iter().map(|m| m.slot))?;

        fs::create_dir_all(self.layout.machines_dir())?;
        fs::create_dir(self.layout.machine_dir(target))?;
        let snapshot = format!("{}@clone-{target}", self.machine_dataset(source));
        let dataset = self.machine_dataset(target);
        let machine = Machine {
            name: target.to_string(),
            slot,
            power: Power::Stopped { last_stop: None },
            cloned_from: Some(source.to_string()),
            created_at_unix: now_unix(),
            cert_access,
            ..src
        };
        let mut snapshot_created = false;
        let mut cloned = false;
        let built = (|| {
            self.sh("zfs", &["snapshot", &snapshot])?;
            snapshot_created = true;
            self.sh("zfs", &["clone", &snapshot, &dataset])?;
            cloned = true;
            self.personalize(&machine)?;
            self.save(&machine)
        })();
        if let Err(err) = built {
            let original = self.rollback_create(target, cloned, err);
            if snapshot_created
                && self.require_complete_filesystem().is_ok()
                && let Err(cleanup) = self.sh("zfs", &["destroy", &snapshot])
            {
                return Err(Error::msg(format!(
                    "{original}; snapshot cleanup failed: {cleanup}"
                )));
            }
            return Err(original);
        }
        Ok(machine)
    }

    /// Deleting a machine that others were cloned from promotes those clones
    /// first, so they keep their data.
    pub fn delete(&self, name: &str) -> Result<()> {
        let _lock = self.lock()?;
        let machine = self.refresh(self.load(name)?)?;
        if machine.is_running() {
            bail!("machine {name} is running; stop it before deleting");
        }
        let dataset = self.machine_dataset(name);
        self.require_idle_disk(&machine)?;
        self.cleanup_jail(name)?;
        // A backup or replication reading one of its snapshots (`zfs send`)
        // makes the disk briefly busy: wait for that, as cleanup does.
        let mut first = self.sys.run("zfs", &["destroy", "-r", &dataset])?;
        let mut waits = DEVICE_TIMEOUT.as_millis() / POLL.as_millis();
        while !first.success() && waits > 0 && first.stderr.to_ascii_lowercase().contains("busy") {
            waits -= 1;
            self.sys.sleep(POLL);
            first = self.sys.run("zfs", &["destroy", "-r", &dataset])?;
        }
        if !first.success() {
            if !first.stderr.contains("dependent clones") {
                let hint = if first.stderr.to_ascii_lowercase().contains("busy") {
                    " (a backup or replication may be reading its disk; try again when it finishes)"
                } else {
                    ""
                };
                bail!(
                    "zfs destroy {dataset} failed: {}{hint}",
                    first.stderr.trim()
                );
            }
            for clone in self.dependent_clones(&dataset)? {
                self.sh("zfs", &["promote", &clone])?;
            }
            self.retry_busy("zfs", &["destroy", "-r", &dataset])?;
        }
        if let Some(source) = &machine.cloned_from {
            // The origin snapshot is useless once its only clone is gone. It
            // may already have moved (promotion) or been destroyed.
            let _ = self.sys.run(
                "zfs",
                &[
                    "destroy",
                    &format!("{}@clone-{name}", self.machine_dataset(source)),
                ],
            );
        }
        fs::remove_dir_all(self.layout.machine_dir(name))?;
        let _ = fs::remove_dir_all(self.layout.mount_point(name));
        Ok(())
    }

    pub fn list(&self) -> Result<Vec<Machine>> {
        let _lock = self.lock()?;
        self.all_machines()?
            .into_iter()
            .map(|m| self.refresh(m))
            .collect()
    }

    pub fn show(&self, name: &str) -> Result<Machine> {
        let _lock = self.lock()?;
        self.refresh(self.load(name)?)
    }

    pub fn view<'a>(&self, machine: &'a Machine) -> MachineView<'a> {
        MachineView {
            machine,
            guest_ip: machine.slot.guest_ip().to_string(),
            host_ip: machine.slot.host_ip().to_string(),
            mac: machine.slot.mac(),
            tap: machine.slot.tap(),
            dataset: self.machine_dataset(&machine.name),
            host_key: fs::read_to_string(self.layout.known_hosts(&machine.name))
                .ok()
                .and_then(|line| {
                    let mut fields = line.split_whitespace().skip(1);
                    Some(format!("{} {}", fields.next()?, fields.next()?))
                }),
        }
    }

    /// Full `ssh` argv for an interactive session or a remote command.
    pub fn ssh_command(&self, name: &str, command: &[String]) -> Result<Vec<String>> {
        let machine = self.show(name)?;
        if !machine.is_running() {
            bail!("machine {name} is stopped; start it first");
        }
        let mut argv = vec!["ssh".to_string()];
        argv.extend(self.ssh_args(&machine)?);
        argv.extend(command.iter().cloned());
        Ok(argv)
    }

    // ---- internals --------------------------------------------------------

    fn lock(&self) -> Result<File> {
        fs::create_dir_all(self.layout.root())?;
        let file = OpenOptions::new()
            .create(true)
            .truncate(false)
            .write(true)
            .open(self.layout.lock_file())?;
        file.lock()?;
        Ok(file)
    }

    fn sh(&self, program: &str, args: &[&str]) -> Result<String> {
        let out = self.sys.run(program, args)?;
        if !out.success() {
            bail!(
                "{program} {} failed (exit {}): {}",
                args.join(" "),
                out.code,
                out.stderr.trim()
            );
        }
        Ok(out.stdout)
    }

    fn image_dataset(&self, name: &str) -> String {
        format!("{}/images/{name}", self.cfg.pool)
    }

    fn machine_dataset(&self, name: &str) -> String {
        format!("{}/machines/{name}", self.cfg.pool)
    }

    fn device(&self, dataset: &str) -> PathBuf {
        PathBuf::from("/dev/zvol").join(dataset)
    }

    fn marker(&self, name: &str) -> String {
        self.layout.api_socket(name).display().to_string()
    }

    fn dataset_exists(&self, dataset: &str) -> Result<bool> {
        Ok(self
            .sys
            .run("zfs", &["list", "-H", "-o", "name", dataset])?
            .success())
    }

    fn ensure_dataset(&self, dataset: &str) -> Result<()> {
        if !self.dataset_exists(dataset)? {
            self.sh("zfs", &["create", "-p", dataset])?;
        }
        Ok(())
    }

    fn ensure_new_machine(&self, name: &str) -> Result<()> {
        if self.layout.machine_json(name).exists() {
            bail!("machine {name} already exists");
        }
        let dataset = self.machine_dataset(name);
        if self.dataset_exists(&dataset)? {
            bail!(
                "zfs dataset {dataset} already exists but has no machine record; remove it or pick another name"
            );
        }
        Ok(())
    }

    fn dependent_clones(&self, dataset: &str) -> Result<Vec<String>> {
        let listing = self.sh("zfs", &["list", "-H", "-t", "volume", "-o", "name,origin"])?;
        let prefix = format!("{dataset}@");
        Ok(listing
            .lines()
            .filter_map(|line| line.split_once('\t'))
            .filter(|(_, origin)| origin.starts_with(&prefix))
            .map(|(name, _)| name.to_string())
            .collect())
    }

    fn load(&self, name: &str) -> Result<Machine> {
        names::validate("machine", name)?;
        let path = self.layout.machine_json(name);
        if !path.exists() {
            bail!("no machine named {name}");
        }
        read_json(&path)
    }

    fn save(&self, machine: &Machine) -> Result<()> {
        write_json_atomic(&self.layout.machine_json(&machine.name), machine)
    }

    fn all_machines(&self) -> Result<Vec<Machine>> {
        let mut machines = Vec::new();
        let Ok(entries) = fs::read_dir(self.layout.machines_dir()) else {
            return Ok(machines);
        };
        for entry in entries {
            let path = entry?.path().join("machine.json");
            if path.exists() {
                machines.push(read_json(&path)?);
            }
        }
        machines.sort_by(|a: &Machine, b| a.name.cmp(&b.name));
        Ok(machines)
    }

    fn wait_exit(&self, pid: u32, marker: &str, polls: u32) -> bool {
        for _ in 0..polls {
            if !self.sys.process_alive(pid, marker) {
                return true;
            }
            self.sys.sleep(POLL);
        }
        !self.sys.process_alive(pid, marker)
    }

    fn kill_vmm(&self, pid: u32, name: &str) {
        let marker = self.marker(name);
        if self.sys.process_alive(pid, &marker) {
            let _ = self.sys.run("kill", &["-KILL", &pid.to_string()]);
            self.wait_exit(pid, &marker, KILL_GRACE_POLLS);
        }
    }

    fn operator_public_key(&self) -> Result<String> {
        let key = self.layout.operator_key();
        let public = key.with_extension("pub");
        if !public.exists() {
            fs::create_dir_all(key.parent().expect("key path has a parent"))?;
            self.sh(
                "ssh-keygen",
                &[
                    "-q",
                    "-t",
                    "ed25519",
                    "-N",
                    "",
                    "-C",
                    "hearth-operator",
                    "-f",
                    path_str(&key)?,
                ],
            )?;
        }
        Ok(fs::read_to_string(public)?.trim().to_string())
    }

    fn ssh_args(&self, machine: &Machine) -> Result<Vec<String>> {
        let known_hosts = self.layout.known_hosts(&machine.name);
        Ok(vec![
            "-i".into(),
            path_str(&self.layout.operator_key())?.into(),
            "-o".into(),
            format!("UserKnownHostsFile={}", path_str(&known_hosts)?),
            "-o".into(),
            "StrictHostKeyChecking=yes".into(),
            "-o".into(),
            "BatchMode=yes".into(),
            "-o".into(),
            "ConnectTimeout=5".into(),
            "-o".into(),
            "LogLevel=ERROR".into(),
            format!("root@{}", machine.slot.guest_ip()),
        ])
    }
}

/// `base/rel` as a real directory: each component that is a symlink or a
/// non-directory is removed and recreated as a directory.
pub(crate) fn real_dir(base: &Path, rel: &str) -> Result<PathBuf> {
    let mut path = base.to_path_buf();
    for component in rel.split('/') {
        path.push(component);
        match fs::symlink_metadata(&path) {
            Ok(meta) if meta.is_dir() => {}
            Ok(meta) => {
                if meta.file_type().is_symlink() || meta.is_file() {
                    fs::remove_file(&path)?;
                } else {
                    bail!("{} is neither a file nor a directory", path.display());
                }
                fs::create_dir(&path)?;
            }
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => fs::create_dir(&path)?,
            Err(err) => return Err(err.into()),
        }
    }
    Ok(path)
}

/// Atomically replace a file, syncing its contents and parent directory.
pub(crate) fn replace_file(path: &Path, contents: &str, mode: u32) -> Result<()> {
    replace_file_before_commit(path, contents, mode, |_| Ok(()))
}

/// Prepare and sync a sibling temporary file before atomically replacing path.
pub(super) fn replace_file_before_commit(
    path: &Path,
    contents: &str,
    mode: u32,
    prepare: impl FnOnce(&Path) -> Result<()>,
) -> Result<()> {
    use std::io::Write;
    use std::os::unix::fs::OpenOptionsExt;

    static NEXT_TEMP: AtomicU64 = AtomicU64::new(0);
    let parent = path
        .parent()
        .ok_or_else(|| Error::msg("file has no parent directory"))?;
    let name = path
        .file_name()
        .ok_or_else(|| Error::msg("file has no name"))?;
    let (temporary, mut file) = loop {
        let n = NEXT_TEMP.fetch_add(1, Ordering::Relaxed);
        let temporary = parent.join(format!(
            ".{}.hearth-{}-{n}.tmp",
            name.to_string_lossy(),
            std::process::id()
        ));
        match OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(mode)
            .open(&temporary)
        {
            Ok(file) => break (temporary, file),
            Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(err) => return Err(err.into()),
        }
    };
    let result = (|| {
        file.write_all(contents.as_bytes())?;
        prepare(&temporary)?;
        file.set_permissions(fs::Permissions::from_mode(mode))?;
        file.sync_all()?;
        drop(file);
        match fs::symlink_metadata(path) {
            Ok(meta) if meta.is_dir() => bail!("{} is a directory", path.display()),
            Ok(_) => {}
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => {}
            Err(err) => return Err(err.into()),
        }
        fs::rename(&temporary, path)?;
        File::open(parent)?.sync_all()?;
        Ok(())
    })();
    if result.is_err() {
        let _ = fs::remove_file(&temporary);
    }
    result
}

/// sshd settings for certificate login. NixOS guests set the same lines in
/// `guest.nix`, since NixOS does not read `sshd_config.d`.
///
/// `MaxStartups`: every tool call is its own SSH connection, so several
/// threads, subagents and terminals on one machine can have more than ten
/// connections authenticating at once. OpenSSH's default (`10:30:100`) then
/// drops some at random, and the call fails as "could not reach the machine"
/// with no reason (docs/verification/test-sshd-maxstartups-2026-10-20.md).
/// Drops start at 64 unauthenticated connections and are total at 128.
pub const SSHD_DROPIN: &str = "\
# Written by hearth-host. Certificates signed by the Hearth user CA log in as
# the users whose principals file lists one of the certificate's principals.
TrustedUserCAKeys /etc/ssh/hearth_user_ca.pub
AuthorizedPrincipalsFile /etc/ssh/hearth_principals/%u
# Hearth opens one connection per tool call; allow many to authenticate at once.
MaxStartups 64:30:128
";

/// The drop-in [`SSHD_KEYS_DROPIN`] is written as, named to sort first: sshd
/// keeps the first value it reads for a setting.
pub const SSHD_KEYS_DROPIN_NAME: &str = "00-hearth-keys.conf";

/// Written at every start (see `accounts::apply`). Only root's own key file
/// authorizes a key login, so the operator key keeps working while a key a
/// person, or an agent running as them, adds to `~/.ssh/authorized_keys` is
/// never read: people sign in only with five-minute certificates. sshd opens
/// the file as the user logging in, so for anyone but root it is unreadable.
pub const SSHD_KEYS_DROPIN: &str = "\
# Written by hearth-host at every start. Key logins use root's file only (the
# operator key); people sign in with Hearth certificates, never with a key they
# add to ~/.ssh/authorized_keys.
AuthorizedKeysFile /root/.ssh/authorized_keys
";

/// Remove a file or symlink if present. The parent must already be a real
/// directory (see [`real_dir`]), so nothing outside the disk is touched.
pub(crate) fn remove_entry(path: &Path) -> Result<()> {
    match fs::symlink_metadata(path) {
        Ok(meta) if meta.is_dir() => bail!("{} is a directory", path.display()),
        Ok(_) => Ok(fs::remove_file(path)?),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(err) => Err(err.into()),
    }
}

pub(crate) fn remove_host_keys(ssh_dir: &Path) -> Result<()> {
    let Ok(entries) = fs::read_dir(ssh_dir) else {
        return Ok(());
    };
    for entry in entries {
        let entry = entry?;
        if entry.file_name().to_string_lossy().starts_with("ssh_host_") {
            fs::remove_file(entry.path())?;
        }
    }
    Ok(())
}

fn check_range(what: &str, value: u32, min: u32, max: u32) -> Result<()> {
    if value < min || value > max {
        bail!("{what} must be between {min} and {max}, got {value}");
    }
    Ok(())
}

fn path_str(path: &Path) -> Result<&str> {
    path.to_str()
        .ok_or_else(|| Error::msg(format!("path is not UTF-8: {}", path.display())))
}

fn now_unix() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}
