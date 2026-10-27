use hearth_host::net::{MAX_SLOT, Slot};

#[test]
fn persisted_slots_reject_reserved_and_out_of_subnet_values() {
    for raw in [0_u16, MAX_SLOT + 1, u16::MAX] {
        let decoded = serde_json::from_str::<Slot>(&raw.to_string());
        assert!(
            decoded.is_err(),
            "invalid persisted network slot {raw} was accepted"
        );
    }
}

#[test]
fn every_raw_slot_obeys_the_range_and_wire_contract() {
    for raw in 0..=u16::MAX {
        let valid = (1..=MAX_SLOT).contains(&raw);
        let constructed = Slot::try_from(raw);
        let decoded = serde_json::from_str::<Slot>(&raw.to_string());
        assert_eq!(constructed.is_ok(), valid, "constructor, raw slot {raw}");
        assert_eq!(decoded.is_ok(), valid, "deserializer, raw slot {raw}");
        if let Ok(slot) = constructed {
            assert_eq!(decoded.unwrap(), slot);
            assert_eq!(slot.get(), raw);
            assert_eq!(serde_json::to_string(&slot).unwrap(), raw.to_string());
            let host = u32::from(slot.host_ip());
            let guest = u32::from(slot.guest_ip());
            assert_eq!(host >> 16, 0xac1e, "host left 172.30.0.0/16 for slot {raw}");
            assert_eq!(guest, host + 1);
            assert_eq!(host % 4, 1);
            assert_eq!(guest % 4, 2);
        }
    }
}
