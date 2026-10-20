use std::path::Path;

use serde_json::{Value, json};

use crate::model::Machine;

pub const BOOT_ARGS: &str = "console=ttyS0 reboot=k panic=1";

/// The `--config-file` document for one boot. Firecracker appends
/// `root=/dev/vda rw` itself because the drive is the root device. `vsock` is
/// the Unix socket backing the guest's vsock device ([`crate::vsock`]).
pub fn vm_config(machine: &Machine, kernel: &Path, disk: &Path, vsock: &Path) -> Value {
    json!({
        "boot-source": {
            "kernel_image_path": kernel,
            "boot_args": BOOT_ARGS,
        },
        "drives": [{
            "drive_id": "rootfs",
            "path_on_host": disk,
            "is_root_device": true,
            "is_read_only": false,
        }],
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
    })
}
