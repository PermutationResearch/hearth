use std::net::Ipv4Addr;
use std::path::Path;

use hearth_host::firecracker::vm_config;
use hearth_host::model::{Machine, Power};
use hearth_host::net::{MAX_SLOT, Slot, allocate};

#[test]
fn slot_addresses_match_the_guest_mac_convention() {
    let slot = Slot(1);
    assert_eq!(slot.host_ip(), Ipv4Addr::new(172, 30, 0, 5));
    assert_eq!(slot.guest_ip(), Ipv4Addr::new(172, 30, 0, 6));
    // fcnet-setup.sh in the guest reads the IP back out of the last 4 bytes.
    assert_eq!(slot.mac(), "06:00:ac:1e:00:06");
    assert_eq!(slot.tap(), "hth1");
    assert_eq!(Slot(MAX_SLOT).guest_ip(), Ipv4Addr::new(172, 30, 255, 254));
}

#[test]
fn allocation_takes_the_lowest_free_slot_and_never_zero() {
    assert_eq!(allocate([]).unwrap(), Slot(1));
    assert_eq!(allocate([Slot(1), Slot(3)]).unwrap(), Slot(2));
    let full: Vec<Slot> = (1..=MAX_SLOT).map(Slot).collect();
    assert!(allocate(full).is_err());
}

#[test]
fn vm_config_wires_disk_network_and_size() {
    let machine = Machine {
        name: "dev".into(),
        image: "ubuntu".into(),
        vcpus: 4,
        mem_mib: 2048,
        disk_gib: 8,
        slot: Slot(7),
        power: Power::Stopped { last_stop: None },
        cloned_from: None,
        created_at_unix: 0,
        cert_access: None,
    };
    let cfg = vm_config(
        &machine,
        Path::new("/k/vmlinux"),
        Path::new("/dev/zvol/tank/machines/dev"),
        Path::new("/var/lib/hearth/machines/dev/vsock.sock"),
    );
    assert_eq!(cfg["machine-config"]["vcpu_count"], 4);
    assert_eq!(cfg["machine-config"]["mem_size_mib"], 2048);
    assert_eq!(
        cfg["drives"][0]["path_on_host"],
        "/dev/zvol/tank/machines/dev"
    );
    assert_eq!(cfg["drives"][0]["is_root_device"], true);
    assert_eq!(cfg["drives"][0]["is_read_only"], false);
    assert_eq!(cfg["network-interfaces"][0]["host_dev_name"], "hth7");
    assert_eq!(cfg["network-interfaces"][0]["guest_mac"], Slot(7).mac());
    assert_eq!(cfg["boot-source"]["kernel_image_path"], "/k/vmlinux");
    // A vsock device for the host's channel into the guest.
    assert_eq!(cfg["vsock"]["guest_cid"], 3);
    assert_eq!(
        cfg["vsock"]["uds_path"],
        "/var/lib/hearth/machines/dev/vsock.sock"
    );
}
