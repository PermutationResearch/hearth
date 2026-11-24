pub mod accounts;
mod capacity;
mod checkpoint;
mod cleanup;
mod connect;
mod egress_log;
mod filesystem;
mod images;
mod jail;
mod network;
mod presence;
mod recovery;
mod timings;
mod usage;

pub use egress_log::{
    APPROVED_FILE, EgressAllowed, EgressLog, MAX_APPROVED, MAX_CHUNK as EGRESS_LOG_MAX_CHUNK,
    names_digest, read_log,
};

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

pub use checkpoint::{Checkpoint, Checkpoints, Consistency, Dropped, Kept, Released, Restored};
pub use images::{IMPORT_PROPERTY, ImportAttempt, Recovery};
pub use usage::{MachineUsage, UsageReport, parse_volume_space};

pub const MAX_VCPUS: u8 = 32;
pub const MIN_MEM_MIB: u32 = 128;
pub const MAX_MEM_MIB: u32 = 262_144;
pub const MAX_DISK_GIB: u32 = 16_384;

const POLL: Duration = Duration::from_millis(200);
const KILL_GRACE_POLLS: u32 = 25;
const DEVICE_TIMEOUT: Duration = Duration::from_secs(10);

/// What every machine and image volume is created or cloned with, set on the
/// volume itself so it holds whatever its parent datasets say. `volmode=dev`
/// keeps the host kernel from reading a partition table a guest writes onto
/// its own disk; Hearth's root disks have none. `compression=lz4` applies to
/// blocks written from then on.
pub const VOLUME_OPTIONS: [&str; 4] = ["-o", "volmode=dev", "-o", "compression=lz4"];

/// The block size of a new image volume, which ZFS fixes at creation; a clone
/// keeps its origin's. OpenZFS 2.2 makes 16K the default; stating it keeps a
/// pool made by another release the same.
pub const VOLBLOCKSIZE: &str = "volblocksize=16K";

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
    /// The artifact a private image was materialized from (see
    /// [`Image::artifact`]); `None` for a public base image.
    pub artifact: Option<String>,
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
    discard: firecracker::BlockDiscard,
    /// Where `hearth-egress` listens for slot events; `None` when this host
    /// has no egress config (docs/plans/guest-egress.md, E-9).
    egress: Option<PathBuf>,
    /// hearth-egress's state directory, for `egress_log`.
    egress_log: Option<PathBuf>,
    block_cache: firecracker::BlockCache,
    /// How `stop` asks a guest to shut down.
    guest_shutdown: firecracker::GuestShutdown,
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
            discard: firecracker::BlockDiscard::Off,
            egress: None,
            egress_log: None,
            block_cache: firecracker::BlockCache::Unsafe,
            guest_shutdown: firecracker::GuestShutdown::native(),
        }
    }

    /// How `stop` asks a guest to shut down. The default is the request that
    /// ends Firecracker on this architecture ([`firecracker::GuestShutdown`]).
    pub fn with_guest_shutdown(mut self, shutdown: firecracker::GuestShutdown) -> Self {
        self.guest_shutdown = shutdown;
        self
    }
    /// The drive cache mode a start requests; the default stays Firecracker's
    /// own (`Unsafe`) unless a measurement run sets another.
    pub fn with_block_cache(mut self, cache: firecracker::BlockCache) -> Self {
        self.block_cache = cache;
        self
    }

    /// Where this machine's create/start phase timings live.
    fn timings_dir(&self, name: &str) -> PathBuf {
        self.layout.machine_dir(name).join("timings")
    }

    /// The last `create` and `start` phase timings for `name`; `null` for an
    /// operation that has not run. Read-only; never changes a machine.
    pub fn timings(&self, name: &str) -> Result<serde_json::Value> {
        names::validate("machine", name)?;
        self.load(name)?;
        Ok(timings::read(&self.timings_dir(name)))
    }

    /// Where `egress_log` reads the request log from.
    pub fn with_egress_log(mut self, dir: impl Into<PathBuf>) -> Self {
        self.egress_log = Some(dir.into());
        self
    }

    /// What a guest's kernel command line says about egress.
    pub(crate) fn guest_egress(&self) -> firecracker::GuestEgress {
        if self.egress.is_some() {
            firecracker::GuestEgress::On
        } else {
            firecracker::GuestEgress::Off
        }
    }

    /// Opts this host into guest egress: each TAP accepts its own guest's
    /// proxy and DNS traffic to its own host address, and `hearth-egress` is
    /// told on `events` when a slot comes up or goes down.
    pub fn with_egress(mut self, events: impl Into<PathBuf>) -> Self {
        self.egress = Some(events.into());
        self
    }

    pub fn with_filesystem(mut self, config: FilesystemConfig) -> Self {
        self.filesystem = Some(config);
        self
    }

    pub fn with_jailer(mut self, config: JailConfig) -> Self {
        self.launch = LaunchMode::Jailed(config);
        self
    }

    /// Pass guest discards to the zvol. Only for a Firecracker of v1.17.0 or
    /// later (see [`firecracker::BlockDiscard`]).
    pub fn with_block_discard(mut self, discard: firecracker::BlockDiscard) -> Self {
        self.discard = discard;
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
    /// The drive cache mode this host will request (read-only).
    pub fn block_cache(&self) -> firecracker::BlockCache {
        self.block_cache
    }

    pub fn layout(&self) -> &Layout {
        &self.layout
    }

    // ---- images (importing them: images.rs) ---------------------------------

    pub fn images(&self) -> Result<Vec<Image>> {
        let mut images = Vec::new();
        let dir = self.layout.images_dir();
        let entries = match fs::read_dir(&dir) {
            Ok(entries) => entries,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(images),
            Err(error) => return Err(Error::msg(format!("read {}: {error}", dir.display()))),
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
        // A private image is used only by naming its artifact; to any other
        // request it does not exist, exactly as a missing one.
        if image.artifact != req.artifact {
            bail!("no image named {}", req.image);
        }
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
        let timings = timings::Timings::start(self.timings_dir(&req.name), &req.name, "create");
        timings.mark("request");
        let mut cloned = false;
        let built = (|| {
            timings.mark("clone_start");
            self.clone_volume(&origin, &dataset)?;
            cloned = true;
            timings.mark("clone_done");
            if disk_gib > image.size_gib {
                self.grow_disk(&dataset, disk_gib)?;
                timings.mark("grown");
            }
            self.stage_identity(&machine)?;
            self.save(&machine)
        })();
        if let Err(err) = built {
            // Flush best-effort timing before rollback removes the state tree;
            // its drop must not recreate a directory after cleanup succeeds.
            drop(timings);
            return Err(self.rollback_create(&req.name, cloned, err));
        }
        timings.finish_ok();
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
        let timings = timings::Timings::start(self.timings_dir(name), name, "start");
        timings.mark("request");
        if machine.is_running() {
            bail!("machine {name} is already running");
        }
        let launch = self.layout.machine_dir(name).join("launch-incomplete");
        match fs::symlink_metadata(&launch) {
            Ok(_) => machine = self.reconcile_launch_locked(machine)?,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => return Err(error.into()),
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
                let identity = self.pending_identity(&machine)?;
                let writes_identity = identity.is_some();
                let marker = self.layout.accounts_incomplete(name);
                replace_file(&marker, "account reconciliation incomplete\n", 0o600)?;
                // A first start writes the identity in the same appliance
                // session: one appliance boot instead of two.
                let operation = match identity {
                    Some(identity) => Operation::PersonalizeAccounts {
                        identity,
                        accounts: list.to_vec(),
                    },
                    None => Operation::Accounts {
                        machine: name.into(),
                        os,
                        accounts: list.to_vec(),
                        operator: self.operator_public_key()?,
                    },
                };
                timings.mark("appliance_start");
                let reply = self.apply_filesystem(
                    &self.device(&self.machine_dataset(name)),
                    operation,
                    &self.layout.mount_point(name),
                )?;
                let Reply::Accounts(applied) = reply else {
                    bail!("unexpected account response");
                };
                if writes_identity {
                    self.identity_written(name)?;
                }
                fs::remove_file(&marker)?;
                File::open(self.layout.machine_dir(name))?.sync_all()?;
                timings.mark("appliance_end");
                Some(applied)
            }
            None => {
                self.require_complete_accounts(name)?;
                self.write_pending_identity(&machine)?;
                None
            }
        };
        self.require_idle_disk(&machine)?;
        let dataset = self.machine_dataset(name);
        self.catch_up_volume(&dataset)?;
        timings.mark("volume_ready");
        let vsock = self.layout.vsock_socket(name);
        let _ = fs::remove_file(&vsock);
        let config = firecracker::vm_config(
            &machine,
            &image.kernel_path,
            &self.device(&dataset),
            &vsock,
            self.discard,
            self.guest_egress(),
            self.block_cache,
        );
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
        self.sys.checkpoint("launch-intent");
        if let Err(err) = self.tap_up(machine.slot, &machine.image) {
            let cleanup = self.cleanup_jail(name);
            return Err(match cleanup {
                Ok(()) => err,
                Err(cleanup) => Error::msg(format!("{err}; jail cleanup incomplete: {cleanup}")),
            });
        }
        self.sys.checkpoint("launch-network-ready");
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
                return Err(match cleanup {
                    Ok(()) => err,
                    Err(cleanup) => {
                        Error::msg(format!("{err}; network cleanup incomplete: {cleanup}"))
                    }
                });
            }
        };
        self.sys.checkpoint("launch-spawned");
        timings.mark("vmm_spawned");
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
        timings.mark("ssh_ready");
        timings.finish_ok();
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
            let marker = self.layout.machine_dir(name).join("launch-incomplete");
            match fs::symlink_metadata(marker) {
                Ok(_) => {
                    self.reconcile_launch_locked(machine)?;
                }
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                    self.require_idle_disk(&machine)?;
                    self.cleanup_jail(name)?;
                }
                Err(error) => return Err(error.into()),
            }
            return Ok(StopOutcome::AlreadyStopped);
        };
        let marker = self.marker(name);
        let deadline = Instant::now() + self.cfg.stop_timeout;

        // Ask the guest first so it flushes its filesystem, in the way that
        // ends its VMM on this architecture. Neither answer says the guest
        // went down (the SSH connection drops as it powers off), so only the
        // VMM's exit counts; the deadline and SIGKILL follow either way.
        let left = deadline.saturating_duration_since(Instant::now());
        match self.guest_shutdown {
            firecracker::GuestShutdown::Poweroff => {
                let mut args = self.ssh_args(&machine)?;
                args.extend(["systemctl".to_string(), "poweroff".to_string()]);
                let argv: Vec<&str> = args.iter().map(String::as_str).collect();
                let _ = self.sys.run_bounded("ssh", &argv, left);
            }
            firecracker::GuestShutdown::CtrlAltDel => {
                let _ = self
                    .sys
                    .send_ctrl_alt_del(&self.api_socket_on_host(name)?, left);
            }
        }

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
            self.require_complete_filesystem()?;
            self.require_quiescent_disk(&machine)?;
            self.ensure_tap_absent(machine.slot)?;
            fs::remove_file(launch)?;
            File::open(self.layout.machine_dir(name))?.sync_all()?;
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
        self.clone_from_snapshot(src, target, cert_access, None)
    }

    /// Copy-on-write clone of `source` for one trial
    /// (docs/plans/machine-aware-tools.md, slice 2). Unlike
    /// [`Host::clone_machine`], the source may be running: its disk is then
    /// snapshotted as a checkpoint is, holding what a power cut would leave,
    /// and the snapshot records that ([`Consistency`]). The clone is a machine
    /// like any other, with its own name, address, host keys, machine-id and
    /// principal, and deleting it destroys the snapshot it came from.
    pub fn trial_clone(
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
        // The host's own unfinished disk changes are not a state to copy.
        self.require_complete_accounts(source)?;
        self.require_complete_growth(source)?;
        let consistency = if src.is_running() {
            if self.pending_identity(&src)?.is_some() {
                bail!("machine {source} is running without its identity written; stop it first");
            }
            Consistency::Crash
        } else {
            self.require_idle_disk(&src)?;
            Consistency::Stopped
        };
        self.ensure_new_machine(target)?;
        self.clone_from_snapshot(src, target, cert_access, Some(consistency))
    }

    /// Snapshot `src`'s disk as `<dataset>@clone-<target>` (recording
    /// `consistency` on it when given), clone it as `target` and give the
    /// clone its own identity. A failure removes what it made. The caller
    /// holds the host lock and has checked `src` and `target`.
    fn clone_from_snapshot(
        &self,
        src: Machine,
        target: &str,
        cert_access: Option<CertAccess>,
        consistency: Option<Consistency>,
    ) -> Result<Machine> {
        let source = src.name.clone();
        let slot = net::allocate(self.all_machines()?.iter().map(|m| m.slot))?;

        fs::create_dir_all(self.layout.machines_dir())?;
        fs::create_dir(self.layout.machine_dir(target))?;
        let snapshot = format!("{}@clone-{target}", self.machine_dataset(&source));
        let dataset = self.machine_dataset(target);
        let machine = Machine {
            name: target.to_string(),
            slot,
            power: Power::Stopped { last_stop: None },
            cloned_from: Some(source.clone()),
            created_at_unix: now_unix(),
            cert_access,
            ..src
        };
        let mut snapshot_created = false;
        let mut cloned = false;
        let built = (|| {
            // As for a checkpoint: what a running guest synced may still sit
            // in the host's page cache for the volume's device.
            if consistency == Some(Consistency::Crash) {
                self.flush_device(&self.machine_dataset(&source))?;
            }
            match consistency {
                Some(consistency) => {
                    let property = consistency.property();
                    self.sh("zfs", &["snapshot", "-o", &property, &snapshot])?
                }
                None => self.sh("zfs", &["snapshot", &snapshot])?,
            };
            snapshot_created = true;
            self.clone_volume(&snapshot, &dataset)?;
            cloned = true;
            self.stage_identity(&machine)?;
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
        // The disks earlier restores kept go first, so none outlives it.
        self.drop_all_kept(name)?;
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
        let marker = self
            .layout
            .machine_dir(&machine.name)
            .join("launch-incomplete");
        let metadata = fs::symlink_metadata(marker).ok();
        let launch_recovery_reason = metadata.as_ref().and_then(|metadata| {
            if !metadata.is_file() || metadata.file_type().is_symlink() {
                Some("invalid interrupted launch marker".to_string())
            } else {
                self.require_complete_filesystem()
                    .and_then(|_| self.require_quiescent_disk(machine))
                    .err()
                    .map(|error| error.message().to_string())
            }
        });
        MachineView {
            machine,
            guest_ip: machine.slot.guest_ip().to_string(),
            host_ip: machine.slot.host_ip().to_string(),
            mac: machine.slot.mac(),
            tap: machine.slot.tap(),
            dataset: self.machine_dataset(&machine.name),
            launch_incomplete: metadata.is_some(),
            launch_recovery_reason,
            host_key: fs::read_to_string(self.layout.known_hosts(&machine.name))
                .ok()
                .and_then(|line| {
                    let mut fields = line.split_whitespace().skip(1);
                    Some(format!("{} {}", fields.next()?, fields.next()?))
                }),
        }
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

    /// `zfs clone` with [`VOLUME_OPTIONS`]: a clone takes properties from its
    /// parent dataset, not from its origin.
    fn clone_volume(&self, snapshot: &str, dataset: &str) -> Result<()> {
        let mut args = vec!["clone"];
        args.extend(VOLUME_OPTIONS);
        args.extend([snapshot, dataset]);
        self.sh("zfs", &args)?;
        Ok(())
    }

    /// Give a stopped machine's volume any of [`VOLUME_OPTIONS`] it lacks,
    /// before it boots: a volume made before they existed has ZFS's defaults.
    /// It runs after every check that refuses a start, so a refused start
    /// still runs no command. A changed `volmode` makes ZFS recreate the
    /// device node, so wait for it.
    fn catch_up_volume(&self, dataset: &str) -> Result<()> {
        let wanted: Vec<(&str, &str)> = VOLUME_OPTIONS
            .iter()
            .skip(1)
            .step_by(2)
            .filter_map(|pair| pair.split_once('='))
            .collect();
        let names: Vec<&str> = wanted.iter().map(|(name, _)| *name).collect();
        let out = self.sh(
            "zfs",
            &["get", "-H", "-o", "value", &names.join(","), dataset],
        )?;
        let current: Vec<&str> = out.lines().map(str::trim).collect();
        if current.len() != wanted.len() {
            bail!(
                "zfs get printed {} values for {}",
                current.len(),
                names.join(",")
            );
        }
        let missing: Vec<String> = wanted
            .iter()
            .zip(&current)
            .filter(|((_, want), have)| want != *have)
            .map(|((name, want), _)| format!("{name}={want}"))
            .collect();
        if missing.is_empty() {
            return Ok(());
        }
        let mut args = vec!["set"];
        args.extend(missing.iter().map(String::as_str));
        args.push(dataset);
        self.sh("zfs", &args)?;
        self.sys
            .wait_for_path(&self.device(dataset), DEVICE_TIMEOUT)
    }

    /// A sparse volume of `size` with the caller's `property`,
    /// [`VOLBLOCKSIZE`] and [`VOLUME_OPTIONS`].
    fn create_volume(&self, dataset: &str, size: &str, property: &str) -> Result<()> {
        let mut args = vec![
            "create",
            "-s",
            "-V",
            size,
            "-o",
            property,
            "-o",
            VOLBLOCKSIZE,
        ];
        args.extend(VOLUME_OPTIONS);
        args.push(dataset);
        self.sh("zfs", &args)?;
        Ok(())
    }

    fn ensure_dataset(&self, dataset: &str) -> Result<()> {
        if !self.dataset_exists(dataset)? {
            self.sh("zfs", &["create", "-p", dataset])?;
        }
        Ok(())
    }

    fn ensure_new_machine(&self, name: &str) -> Result<()> {
        let retired = self.layout.root().join("retired-machines").join(name);
        match fs::symlink_metadata(retired) {
            Ok(_) => bail!("machine {name} was retired after an incomplete creation"),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => return Err(error.into()),
        }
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
        let prefix = format!("{dataset}@");
        Ok(self
            .clone_origins()?
            .into_iter()
            .filter(|(_, origin)| origin.starts_with(&prefix))
            .map(|(name, _)| name)
            .collect())
    }

    /// Every cloned volume in the pool and the snapshot it was made from.
    fn clone_origins(&self) -> Result<Vec<(String, String)>> {
        let listing = self.sh("zfs", &["list", "-H", "-t", "volume", "-o", "name,origin"])?;
        Ok(listing
            .lines()
            .filter_map(|line| line.split_once('\t'))
            .filter(|(_, origin)| origin.contains('@'))
            .map(|(name, origin)| (name.to_string(), origin.trim().to_string()))
            .collect())
    }

    /// Callers hold the host lock, including readers: old root-principal
    /// records are narrowed once, with durable account quarantine first.
    fn load(&self, name: &str) -> Result<Machine> {
        names::validate("machine", name)?;
        let path = self.layout.machine_json(name);
        let metadata = match fs::symlink_metadata(&path) {
            Ok(metadata) => metadata,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                bail!("no machine named {name}");
            }
            Err(error) => return Err(error.into()),
        };
        if !metadata.is_file() || metadata.file_type().is_symlink() {
            bail!("machine record {} is not a regular file", path.display());
        }
        let bytes = fs::read(&path)?;
        let error = match serde_json::from_slice::<Machine>(&bytes) {
            Ok(machine) => return Ok(machine),
            Err(error) => error,
        };
        // This is only an on-disk data migration. RPC keeps rejecting the
        // removed field, and no legacy principal ever becomes login authority.
        let mut record: serde_json::Value = serde_json::from_slice(&bytes)?;
        let removed = record
            .get_mut("cert_access")
            .and_then(serde_json::Value::as_object_mut)
            .and_then(|access| access.remove("principals"));
        if removed.is_none() {
            return Err(error.into());
        }
        let contents = format!("{}\n", serde_json::to_string_pretty(&record)?);
        let machine: Machine = serde_json::from_str(&contents)?;
        if machine.name != name {
            bail!("machine record name does not match {name}");
        }
        replace_file(
            &self.layout.accounts_incomplete(name),
            "legacy root access requires explicit account reconciliation\n",
            0o600,
        )?;
        replace_file(&path, &contents, metadata.permissions().mode() & 0o777)?;
        Ok(machine)
    }

    fn save(&self, machine: &Machine) -> Result<()> {
        write_json_atomic(&self.layout.machine_json(&machine.name), machine)
    }

    fn all_machines(&self) -> Result<Vec<Machine>> {
        let mut machines = Vec::new();
        let dir = self.layout.machines_dir();
        let entries = match fs::read_dir(&dir) {
            Ok(entries) => entries,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(machines),
            Err(error) => return Err(Error::msg(format!("read {}: {error}", dir.display()))),
        };
        for entry in entries {
            let entry = entry?;
            let path = entry.path().join("machine.json");
            if path.exists() {
                let name = entry.file_name();
                let name = name
                    .to_str()
                    .ok_or_else(|| Error::msg("invalid machine directory name"))?;
                machines.push(self.load(name)?);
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

/// People require certificates. The host's root key is restricted to the fixed
/// poweroff command and cannot open a shell, tunnel, or arbitrary command.
pub const SSHD_KEYS_DROPIN: &str = "\
# Written by hearth-host. Root accepts only the fixed forced poweroff key.
AuthorizedKeysFile /root/.ssh/authorized_keys
PermitRootLogin forced-commands-only
PermitUserEnvironment no
PermitUserRC no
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
