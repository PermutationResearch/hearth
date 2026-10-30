use std::path::Path;

use serde_json::{Value, json};

use crate::model::Machine;

pub const BOOT_ARGS: &str = "console=ttyS0 reboot=k panic=1";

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
) -> Value {
    let mut drive = json!({
        "drive_id": "rootfs",
        "path_on_host": disk,
        "is_root_device": true,
        "is_read_only": false,
    });
    if discard == BlockDiscard::On {
        // Discard needs the Sync engine, which is Firecracker's default.
        drive["discard"] = json!(true);
        drive["io_engine"] = json!("Sync");
    }
    json!({
        "boot-source": {
            "kernel_image_path": kernel,
            "boot_args": BOOT_ARGS,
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
