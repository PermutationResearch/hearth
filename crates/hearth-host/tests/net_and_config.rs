use std::net::Ipv4Addr;
use std::path::Path;

use hearth_host::firecracker::{BlockCache, BlockDiscard, GuestEgress, vm_config};
use hearth_host::model::{Machine, Power};
use hearth_host::net::{MAX_SLOT, Slot, allocate};

#[test]
fn slot_addresses_match_the_guest_mac_convention() {
    let slot = Slot::try_from(1).unwrap();
    assert_eq!(slot.host_ip(), Ipv4Addr::new(172, 30, 0, 5));
    assert_eq!(slot.guest_ip(), Ipv4Addr::new(172, 30, 0, 6));
    // fcnet-setup.sh in the guest reads the IP back out of the last 4 bytes.
    assert_eq!(slot.mac(), "06:00:ac:1e:00:06");
    assert_eq!(slot.tap(), "hth1");
    assert_eq!(
        Slot::try_from(MAX_SLOT).unwrap().guest_ip(),
        Ipv4Addr::new(172, 30, 255, 254)
    );
}

#[test]
fn allocation_takes_the_lowest_free_slot_and_never_zero() {
    assert_eq!(allocate([]).unwrap(), Slot::try_from(1).unwrap());
    assert_eq!(
        allocate([Slot::try_from(1).unwrap(), Slot::try_from(3).unwrap()]).unwrap(),
        Slot::try_from(2).unwrap()
    );
    let full: Vec<Slot> = (1..=MAX_SLOT).map(|n| Slot::try_from(n).unwrap()).collect();
    assert!(allocate(full).is_err());
}

#[test]
fn vm_config_wires_disk_network_and_size() {
    let machine = dev_machine();
    let cfg = vm_config(
        &machine,
        Path::new("/k/vmlinux"),
        Path::new("/dev/zvol/tank/machines/dev"),
        Path::new("/var/lib/hearth/machines/dev/vsock.sock"),
        BlockDiscard::Off,
        GuestEgress::Off,
        BlockCache::Unsafe,
    );
    assert_eq!(cfg["machine-config"]["vcpu_count"], 4);
    assert_eq!(cfg["machine-config"]["mem_size_mib"], 2048);
    assert_eq!(
        cfg["drives"][0]["path_on_host"],
        "/dev/zvol/tank/machines/dev"
    );
    assert_eq!(cfg["drives"][0]["is_root_device"], true);
    assert_eq!(cfg["drives"][0]["is_read_only"], false);
    // Stated, not left to Firecracker's default: the durability semantics
    // are part of the config a reviewer can read.
    assert_eq!(cfg["drives"][0]["cache_type"], "Unsafe");
    assert_eq!(cfg["network-interfaces"][0]["host_dev_name"], "hth7");
    assert_eq!(
        cfg["network-interfaces"][0]["guest_mac"],
        Slot::try_from(7).unwrap().mac()
    );
    assert_eq!(cfg["boot-source"]["kernel_image_path"], "/k/vmlinux");
    // A vsock device for the host's channel into the guest.
    assert_eq!(cfg["vsock"]["guest_cid"], 3);
    assert_eq!(
        cfg["vsock"]["uds_path"],
        "/var/lib/hearth/machines/dev/vsock.sock"
    );
}

#[test]
fn the_kernel_command_line_names_egress_only_when_the_host_proxies() {
    let boot_args = |egress| {
        vm_config(
            &dev_machine(),
            Path::new("/k/vmlinux"),
            Path::new("/dev/zvol/tank/machines/dev"),
            Path::new("/vsock.sock"),
            BlockDiscard::Off,
            egress,
            BlockCache::Unsafe,
        )["boot-source"]["boot_args"]
            .as_str()
            .unwrap()
            .to_owned()
    };
    assert_eq!(
        boot_args(GuestEgress::Off),
        "console=ttyS0 reboot=k panic=1",
        "a host without egress boots guests exactly as before"
    );
    assert_eq!(
        boot_args(GuestEgress::On),
        "console=ttyS0 reboot=k panic=1 hearth.egress=1"
    );
}

#[test]
fn every_guest_gets_an_entropy_device() {
    for discard in [BlockDiscard::Off, BlockDiscard::On] {
        let cfg = vm_config(
            &dev_machine(),
            Path::new("/k/vmlinux"),
            Path::new("/dev/zvol/tank/machines/dev"),
            Path::new("/vsock.sock"),
            discard,
            GuestEgress::Off,
            BlockCache::Unsafe,
        );
        assert_eq!(
            cfg["entropy"],
            serde_json::json!({}),
            "{discard:?}: the guest needs virtio-rng to seed its kernel"
        );
    }
}

#[test]
fn a_drive_names_discard_only_when_the_host_turns_it_on() {
    let config = |discard| {
        vm_config(
            &dev_machine(),
            Path::new("/k/vmlinux"),
            Path::new("/dev/zvol/tank/machines/dev"),
            Path::new("/vsock.sock"),
            discard,
            GuestEgress::Off,
            BlockCache::Unsafe,
        )
    };
    let on = config(BlockDiscard::On);
    assert_eq!(on["drives"][0]["discard"], true);
    assert_eq!(
        on["drives"][0]["io_engine"], "Sync",
        "discard needs the Sync engine"
    );
    // A Firecracker before v1.17.0 refuses a config file naming the field.
    let off = config(BlockDiscard::Off);
    let drive = off["drives"][0].as_object().unwrap();
    assert!(
        !drive.contains_key("discard") && !drive.contains_key("io_engine"),
        "a Firecracker before v1.17.0 refuses this drive: {drive:?}"
    );
}

#[test]
fn the_discard_setting_accepts_only_one_or_zero() {
    assert_eq!(BlockDiscard::from_setting("1").unwrap(), BlockDiscard::On);
    assert_eq!(BlockDiscard::from_setting("0").unwrap(), BlockDiscard::Off);
    assert_eq!(BlockDiscard::from_setting("").unwrap(), BlockDiscard::Off);
    for value in ["true", "yes", "2", " 1"] {
        assert!(BlockDiscard::from_setting(value).is_err(), "{value:?}");
    }
}

#[test]
fn a_drive_names_the_cache_mode_it_was_given() {
    // The mode is only ever the one asked for; the default stays
    // Firecracker's `Unsafe` until a measurement justifies changing it.
    let config = |cache| {
        vm_config(
            &dev_machine(),
            Path::new("/k/vmlinux"),
            Path::new("/dev/zvol/tank/machines/dev"),
            Path::new("/vsock.sock"),
            BlockDiscard::Off,
            GuestEgress::Off,
            cache,
        )
    };
    assert_eq!(
        config(BlockCache::Unsafe)["drives"][0]["cache_type"],
        "Unsafe"
    );
    assert_eq!(
        config(BlockCache::Writeback)["drives"][0]["cache_type"],
        "Writeback"
    );
    assert_eq!(BlockCache::from_setting("").unwrap(), BlockCache::Unsafe);
    assert_eq!(
        BlockCache::from_setting("unsafe").unwrap(),
        BlockCache::Unsafe
    );
    assert_eq!(
        BlockCache::from_setting("Writeback").unwrap(),
        BlockCache::Writeback
    );
    for value in ["1", "write-through", "write back"] {
        assert!(BlockCache::from_setting(value).is_err(), "{value:?}");
    }
}

fn dev_machine() -> Machine {
    Machine {
        name: "dev".into(),
        image: "ubuntu".into(),
        vcpus: 4,
        mem_mib: 2048,
        disk_gib: 8,
        slot: Slot::try_from(7).unwrap(),
        power: Power::Stopped { last_stop: None },
        cloned_from: None,
        created_at_unix: 0,
        cert_access: None,
    }
}
