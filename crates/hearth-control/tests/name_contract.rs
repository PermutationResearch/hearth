//! Control and host must agree on machine names across their boundary.
use hearth_control::service::validate_label;
use hearth_host::names;
use proptest::prelude::*;

proptest! {
    #[test]
    fn machine_name_rules_agree(name in "[a-z0-9-]{0,45}") {
        prop_assert_eq!(validate_label("machine", &name).is_ok(), names::validate("machine", &name).is_ok());
    }
}

#[test]
fn machine_name_limit_agrees_at_the_boundary() {
    for name in ["a".repeat(39), "a".repeat(40), "a".repeat(41)] {
        assert_eq!(
            validate_label("machine", &name).is_ok(),
            names::validate("machine", &name).is_ok(),
            "name length {}",
            name.len()
        );
    }
}
