use std::path::Path;

use serde_json::{Value, json};

use crate::model::Machine;

pub const BOOT_ARGS: &str = "console=ttyS0 reboot=k panic=1";

/// On the kernel command line when the host proxies the guest's egress. The
/// guest image reads it to add its default route, resolver and proxy
/// settings (`images/nixos/guest.nix`, `hearth-net`); without it the guest
/// keeps no route at all, so nothing waits on a proxy that is not there.
pub const EGRESS_BOOT_ARG: &str = "hearth.egress=1";

/// Whether this host proxies its guests' egress (docs/plans/guest-egress.md).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum GuestEgress {
    #[default]
    Off,
    On,
}

/// Whether a guest's discards (`fstrim`, `-o discard`) reach its zvol. A
/// sparse zvol never gets deleted guest blocks back without them. Firecracker
/// takes a drive's `discard` field from v1.17.0 and refuses a config file that
/// names it before, so it is on only when the host says its Firecracker is new
/// enough.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum BlockDiscard {
    #[default]
    Off,
    On,
}

impl BlockDiscard {
    /// `HEARTH_BLOCK_DISCARD`: `1` turns discard on, `0` or empty leaves it off.
    pub fn from_setting(value: &str) -> crate::Result<Self> {
        match value {
            "1" => Ok(BlockDiscard::On),
            "0" | "" => Ok(BlockDiscard::Off),
            _ => crate::bail!("HEARTH_BLOCK_DISCARD expects 1 or 0, got {value:?}"),
        }
    }
}

/// A drive's host-side cache mode. Firecracker's own default is `Unsafe`,
/// which does not offer the guest a flush: the guest is told its `fsync`
/// finished once the blocks are in the host's page cache, where a snapshot
/// cannot see them (docs/verification/checkpoint-flush-2026-10-30).
/// `Writeback` makes each guest flush a real `fsync` on the device. The
/// default here stays `Unsafe`; changing it is a measured decision
/// (`scripts/latency-cache.sh`), not a silent one.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum BlockCache {
    #[default]
    Unsafe,
    Writeback,
}

impl BlockCache {
    /// `HEARTH_BLOCK_CACHE`: `unsafe` (default) or `writeback`.
    pub fn from_setting(value: &str) -> crate::Result<Self> {
        match value.trim().to_ascii_lowercase().as_str() {
            "unsafe" | "" => Ok(BlockCache::Unsafe),
            "writeback" => Ok(BlockCache::Writeback),
            other => crate::bail!("HEARTH_BLOCK_CACHE expects unsafe or writeback, got {other:?}"),
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            BlockCache::Unsafe => "Unsafe",
            BlockCache::Writeback => "Writeback",
        }
    }
}

/// How `stop` asks a guest to shut down so that its Firecracker exits.
///
/// Firecracker ends when the guest powers off on aarch64 (PSCI `SYSTEM_OFF`),
/// but on x86_64 a guest poweroff only halts the vCPUs and the VMM keeps
/// running. There it exits when the guest resets the CPU, which a
/// ctrl-alt-del does: the guest's init shuts down in order and reboots
/// through the keyboard controller (`reboot=k` in [`BOOT_ARGS`]). Measured
/// in docs/verification/real-stack-gate-2026-11-23.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GuestShutdown {
    /// The operator key's forced `systemctl poweroff` over SSH.
    Poweroff,
    /// Firecracker's `SendCtrlAltDel` API action, which exists on x86_64 only.
    CtrlAltDel,
}

impl GuestShutdown {
    /// The request that ends Firecracker on the architecture this host runs.
    /// Guests run the host's architecture.
    pub fn native() -> Self {
        if cfg!(target_arch = "x86_64") {
            GuestShutdown::CtrlAltDel
        } else {
            GuestShutdown::Poweroff
        }
    }
}

/// The `--config-file` document for one boot. Firecracker appends
/// `root=/dev/vda rw` itself because the drive is the root device. `vsock` is
/// the Unix socket backing the guest's vsock device ([`crate::vsock`]). The
/// entropy device (virtio-rng) gives the guest kernel a seed of its own: a
/// machine starts from a copy of its image's disk, random seed file included.
pub fn vm_config(
    machine: &Machine,
    kernel: &Path,
    disk: &Path,
    vsock: &Path,
    discard: BlockDiscard,
    egress: GuestEgress,
    cache: BlockCache,
) -> Value {
    let mut drive = json!({
        "drive_id": "rootfs",
        "path_on_host": disk,
        "is_root_device": true,
        "is_read_only": false,
    });
    // Stated explicitly, so a Firecracker default change cannot move the
    // durability semantics without this file changing too.
    drive["cache_type"] = json!(cache.as_str());
    if discard == BlockDiscard::On {
        // Discard needs the Sync engine, which is Firecracker's default.
        drive["discard"] = json!(true);
        drive["io_engine"] = json!("Sync");
    }
    let boot_args = match egress {
        GuestEgress::Off => BOOT_ARGS.to_owned(),
        GuestEgress::On => format!("{BOOT_ARGS} {EGRESS_BOOT_ARG}"),
    };
    json!({
        "boot-source": {
            "kernel_image_path": kernel,
            "boot_args": boot_args,
        },
        "drives": [drive],
        "network-interfaces": [{
            "iface_id": "eth0",
            "guest_mac": machine.slot.mac(),
            "host_dev_name": machine.slot.tap(),
        }],
        "machine-config": {
            "vcpu_count": machine.vcpus,
            "mem_size_mib": machine.mem_mib,
        },
        "vsock": {
            "guest_cid": crate::vsock::GUEST_CID,
            "uds_path": vsock,
        },
        "entropy": {},
    })
}
