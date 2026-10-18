mod cleanup;

use std::fs::{self, File, OpenOptions};
use std::net::{SocketAddr, SocketAddrV4};
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use crate::cert::CertAccess;
use crate::firecracker;
use crate::model::{Image, Machine, MachineView, Power, StopKind};
use crate::names;
use crate::net::{self, Slot};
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
}

impl<S: Sys> Host<S> {
    pub fn new(cfg: HostConfig, sys: S) -> Self {
        let layout = Layout::new(cfg.root.clone());
        Host { cfg, layout, sys }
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

        let staging = self.layout.tmp_dir().join(format!("import-{name}"));
        if staging.exists() {
            fs::remove_dir_all(&staging)?;
        }
        fs::create_dir_all(self.layout.tmp_dir())?;

        let result = match source {
            RootfsSource::Squashfs(squashfs) => {
                self.volume_from_squashfs(&dataset, &staging, squashfs, size_gib)
            }
            RootfsSource::Ext4(image) => self.volume_from_ext4(&dataset, image, size_gib),
        };
        let _ = fs::remove_dir_all(&staging);
        if let Err(err) = result {
            let _ = self.sys.run("zfs", &["destroy", "-r", &dataset]);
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

    fn volume_from_squashfs(
        &self,
        dataset: &str,
        staging: &Path,
        squashfs: &Path,
        size_gib: u32,
    ) -> Result<()> {
        let staging_s = path_str(staging)?;
        self.sh("unsquashfs", &["-q", "-d", staging_s, path_str(squashfs)?])?;
        remove_host_keys(&staging.join("etc/ssh"))?;
        let size = format!("{size_gib}G");
        self.sh("zfs", &["create", "-s", "-V", &size, dataset])?;
        let dev = self.device(dataset);
        self.sys.wait_for_path(&dev, DEVICE_TIMEOUT)?;
        self.sh("mkfs.ext4", &["-q", "-F", "-d", staging_s, path_str(&dev)?])?;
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
        let _lock = self.lock()?;
        let mut machine = self.refresh(self.load(name)?)?;
        if machine.is_running() {
            bail!("machine {name} is already running");
        }
        let image = self.load_image(&machine.image)?;
        let dataset = self.machine_dataset(name);
        let config = firecracker::vm_config(&machine, &image.kernel_path, &self.device(&dataset));
        write_json_atomic(&self.layout.vm_config(name), &config)?;
        let api = self.layout.api_socket(name);
        let _ = fs::remove_file(&api);

        self.tap_up(machine.slot)?;
        let pid = match self.sys.spawn_firecracker(
            &self.cfg.firecracker,
            &api,
            &self.layout.vm_config(name),
            &self.layout.serial_log(name),
        ) {
            Ok(pid) => pid,
            Err(err) => {
                self.tap_down(machine.slot);
                return Err(err);
            }
        };
        // Record the pid before waiting, so a crash during boot is reconciled
        // by the next command instead of leaving an orphan VMM.
        machine.power = Power::Running { pid };
        self.save(&machine)?;

        let ssh = SocketAddr::V4(SocketAddrV4::new(machine.slot.guest_ip(), 22));
        if let Err(err) = self.sys.wait_for_tcp(ssh, self.cfg.boot_timeout) {
            self.kill_vmm(pid, name);
            self.tap_down(machine.slot);
            let _ = fs::remove_file(&api);
            machine.power = Power::Stopped {
                last_stop: Some(StopKind::Forced),
            };
            self.save(&machine)?;
            bail!(
                "machine {name} did not come up ({err}); serial log: {}",
                self.layout.serial_log(name).display()
            );
        }
        Ok(machine)
    }

    pub fn stop(&self, name: &str) -> Result<StopOutcome> {
        let _lock = self.lock()?;
        let mut machine = self.refresh(self.load(name)?)?;
        let Power::Running { pid } = machine.power else {
            return Ok(StopOutcome::AlreadyStopped);
        };
        let marker = self.marker(name);

        // Ask the guest first so it flushes its filesystem. The connection
        // drops as it powers off, so ssh's exit status says nothing.
        let mut args = self.ssh_args(&machine)?;
        args.extend(["systemctl".to_string(), "poweroff".to_string()]);
        let argv: Vec<&str> = args.iter().map(String::as_str).collect();
        let _ = self.sys.run("ssh", &argv);

        let polls = (self.cfg.stop_timeout.as_millis() / POLL.as_millis()).max(1) as u32;
        let outcome = if self.wait_exit(pid, &marker, polls) {
            StopOutcome::Clean
        } else {
            self.kill_vmm(pid, name);
            if self.sys.process_alive(pid, &marker) {
                bail!("machine {name} (pid {pid}) is still running after SIGKILL");
            }
            StopOutcome::Forced
        };

        self.tap_down(machine.slot);
        let _ = fs::remove_file(self.layout.api_socket(name));
        machine.power = Power::Stopped {
            last_stop: Some(match outcome {
                StopOutcome::Forced => StopKind::Forced,
                _ => StopKind::Clean,
            }),
        };
        self.save(&machine)?;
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
            if disk > machine.disk_gib {
                self.grow_disk(&self.machine_dataset(name), disk)?;
                machine.disk_gib = disk;
            }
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
        let src = self.refresh(self.load(source)?)?;
        if src.is_running() {
            bail!("machine {source} is running; stop it before cloning so its disk is consistent");
        }
        self.ensure_new_machine(target)?;
        let slot = net::allocate(self.all_machines()?.iter().map(|m| m.slot))?;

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
        let built = self
            .sh("zfs", &["snapshot", &snapshot])
            .and_then(|_| self.sh("zfs", &["clone", &snapshot, &dataset]))
            .and_then(|_| self.personalize(&machine))
            .and_then(|_| self.save(&machine));
        if let Err(err) = built {
            let _ = self.sys.run("zfs", &["destroy", "-r", &dataset]);
            let _ = self.sys.run("zfs", &["destroy", &snapshot]);
            let _ = fs::remove_dir_all(self.layout.machine_dir(target));
            return Err(err);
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
        let first = self.sys.run("zfs", &["destroy", "-r", &dataset])?;
        if !first.success() {
            if !first.stderr.contains("dependent clones") {
                bail!("zfs destroy {dataset} failed: {}", first.stderr.trim());
            }
            for clone in self.dependent_clones(&dataset)? {
                self.sh("zfs", &["promote", &clone])?;
            }
            self.sh("zfs", &["destroy", "-r", &dataset])?;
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

    /// A record that says running while its VMM is gone (crash, host reboot)
    /// becomes stopped/crashed, and its TAP device is cleaned up.
    fn refresh(&self, mut machine: Machine) -> Result<Machine> {
        if let Power::Running { pid } = machine.power
            && !self.sys.process_alive(pid, &self.marker(&machine.name))
        {
            self.tap_down(machine.slot);
            let _ = fs::remove_file(self.layout.api_socket(&machine.name));
            machine.power = Power::Stopped {
                last_stop: Some(StopKind::Crashed),
            };
            self.save(&machine)?;
        }
        Ok(machine)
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

    fn tap_up(&self, slot: Slot) -> Result<()> {
        let tap = slot.tap();
        // A tap left behind by a crash would make `tuntap add` fail.
        let _ = self.sys.run("ip", &["link", "del", &tap]);
        self.sh("ip", &["tuntap", "add", "dev", &tap, "mode", "tap"])?;
        let addr = format!("{}/30", slot.host_ip());
        let configured = self
            .sh("ip", &["addr", "add", &addr, "dev", &tap])
            .and_then(|_| self.sh("ip", &["link", "set", "dev", &tap, "up"]));
        if let Err(err) = configured {
            self.tap_down(slot);
            return Err(err);
        }
        Ok(())
    }

    fn tap_down(&self, slot: Slot) {
        let _ = self.sys.run("ip", &["link", "del", &slot.tap()]);
    }

    fn grow_disk(&self, dataset: &str, gib: u32) -> Result<()> {
        self.sh("zfs", &["set", &format!("volsize={gib}G"), dataset])?;
        let dev = self.device(dataset);
        self.sys.wait_for_path(&dev, DEVICE_TIMEOUT)?;
        self.fill_filesystem(path_str(&dev)?)
    }

    /// Check the ext4 filesystem on `dev_s`, then grow it to the device size.
    fn fill_filesystem(&self, dev_s: &str) -> Result<()> {
        // e2fsck exits 1 when it corrected something, which is still a pass.
        let fsck = self.sys.run("e2fsck", &["-f", "-y", dev_s])?;
        if fsck.code > 1 {
            bail!(
                "e2fsck {dev_s} failed (exit {}): {}",
                fsck.code,
                fsck.stderr.trim()
            );
        }
        self.sh("resize2fs", &[dev_s])?;
        Ok(())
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

    /// Give a freshly cloned disk its own identity: hostname, machine-id, SSH
    /// host keys (recorded as the only trusted key for its address), and the
    /// operator key for root.
    fn personalize(&self, machine: &Machine) -> Result<()> {
        let operator = self.operator_public_key()?;
        let dev = self.device(&self.machine_dataset(&machine.name));
        self.sys.wait_for_path(&dev, DEVICE_TIMEOUT)?;
        let mnt = self.layout.mount_point(&machine.name);
        fs::create_dir_all(&mnt)?;
        // The disk's contents belong to whoever used the machine: never let
        // them run anything or reach devices on the host.
        if let Err(err) = self.sh(
            "mount",
            &[
                "-o",
                "nosuid,nodev,noexec",
                path_str(&dev)?,
                path_str(&mnt)?,
            ],
        ) {
            let _ = fs::remove_dir(&mnt);
            return Err(err);
        }
        let written = self.write_identity(machine, &mnt, &operator);
        if let Err(unmount) = self.retry_busy("umount", &[path_str(&mnt)?]) {
            return Err(match written {
                Ok(()) => unmount,
                Err(original) => Error::msg(format!("{original}; unmount failed: {unmount}")),
            });
        }
        // Only remove the empty host directory after the guest is unmounted;
        // never recursively traverse a still-mounted guest during rollback.
        let _ = fs::remove_dir(&mnt);
        written
    }

    /// Every path here is inside a disk the guest controls. A symlink in it
    /// is absolute or relative to the *host* while mounted, so directories are
    /// made real and files are recreated, never written through a link.
    fn write_identity(&self, machine: &Machine, mnt: &Path, operator: &str) -> Result<()> {
        let name = &machine.name;
        let etc = real_dir(mnt, "etc")?;
        replace_file(&etc.join("hostname"), &format!("{name}\n"), 0o644)?;
        replace_file(
            &etc.join("hosts"),
            &format!(
                "127.0.0.1 localhost\n127.0.1.1 {name}\n::1 localhost ip6-localhost ip6-loopback\n"
            ),
            0o644,
        )?;
        replace_file(
            &etc.join("machine-id"),
            &format!("{}\n", self.sys.random_hex(16)?),
            0o444,
        )?;

        let ssh_dir = real_dir(mnt, "etc/ssh")?;
        remove_host_keys(&ssh_dir)?;
        self.sh("ssh-keygen", &["-A", "-f", path_str(mnt)?])?;
        let host_key = fs::read_to_string(ssh_dir.join("ssh_host_ed25519_key.pub"))?;
        let mut fields = host_key.split_whitespace();
        let (Some(kind), Some(key)) = (fields.next(), fields.next()) else {
            bail!("generated host key for {name} is malformed");
        };
        fs::create_dir_all(self.layout.machine_dir(name))?;
        fs::write(
            self.layout.known_hosts(name),
            format!("{} {kind} {key}\n", machine.slot.guest_ip()),
        )?;

        let root_ssh = real_dir(mnt, "root/.ssh")?;
        fs::set_permissions(&root_ssh, fs::Permissions::from_mode(0o700))?;
        replace_file(
            &root_ssh.join("authorized_keys"),
            &format!("{operator}\n"),
            0o600,
        )?;
        self.write_cert_access(machine, mnt)
    }

    /// Certificate trust is exactly what this create/clone says: written when
    /// given, removed when not, so a disk cloned from another machine never
    /// keeps that machine's principals.
    fn write_cert_access(&self, machine: &Machine, mnt: &Path) -> Result<()> {
        let ssh_dir = real_dir(mnt, "etc/ssh")?;
        let principals_dir = real_dir(mnt, "etc/ssh/hearth_principals")?;
        let dropin_dir = real_dir(mnt, "etc/ssh/sshd_config.d")?;
        let ca = ssh_dir.join("hearth_user_ca.pub");
        let principals = principals_dir.join("root");
        let dropin = dropin_dir.join("hearth.conf");
        match &machine.cert_access {
            Some(access) => {
                replace_file(&ca, &format!("{}\n", access.ca_line()), 0o644)?;
                replace_file(
                    &principals,
                    &format!("{}\n", access.principals.join("\n")),
                    0o644,
                )?;
                replace_file(&dropin, SSHD_DROPIN, 0o644)?;
            }
            None => {
                for path in [&ca, &principals, &dropin] {
                    remove_entry(path)?;
                }
            }
        }
        Ok(())
    }
}

/// `base/rel` as a real directory: each component that is a symlink or a
/// non-directory is removed and recreated as a directory.
fn real_dir(base: &Path, rel: &str) -> Result<PathBuf> {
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
            Err(_) => fs::create_dir(&path)?,
        }
    }
    Ok(path)
}

/// Remove whatever is at `path` (a symlink is removed, not followed) and
/// create a new file exclusively.
fn replace_file(path: &Path, contents: &str, mode: u32) -> Result<()> {
    use std::io::Write;
    use std::os::unix::fs::OpenOptionsExt;
    match fs::symlink_metadata(path) {
        Ok(meta) if meta.is_dir() => bail!("{} is a directory", path.display()),
        Ok(_) => fs::remove_file(path)?,
        Err(_) => {}
    }
    let mut file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(mode)
        .open(path)?;
    file.write_all(contents.as_bytes())?;
    Ok(())
}

/// sshd settings for certificate login. NixOS guests set the same two lines in
/// `guest.nix`, since NixOS does not read `sshd_config.d`.
pub const SSHD_DROPIN: &str = "\
# Written by hearth-host. Certificates signed by the Hearth user CA log in as
# the users whose principals file lists one of the certificate's principals.
TrustedUserCAKeys /etc/ssh/hearth_user_ca.pub
AuthorizedPrincipalsFile /etc/ssh/hearth_principals/%u
";

/// Remove a file or symlink if present. The parent must already be a real
/// directory (see [`real_dir`]), so nothing outside the disk is touched.
fn remove_entry(path: &Path) -> Result<()> {
    match fs::symlink_metadata(path) {
        Ok(meta) if meta.is_dir() => bail!("{} is a directory", path.display()),
        Ok(_) => Ok(fs::remove_file(path)?),
        Err(_) => Ok(()),
    }
}

fn remove_host_keys(ssh_dir: &Path) -> Result<()> {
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
