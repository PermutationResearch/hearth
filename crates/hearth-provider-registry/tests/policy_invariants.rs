use hearth_provider_registry::{CapabilitySet, PolicySnapshot};

#[test]
fn deserialization_enforces_the_same_revision_contract_as_construction() {
    for revision in [
        String::new(),
        "x".repeat(129),
        "policy\nnext".into(),
        "\0".into(),
    ] {
        assert!(PolicySnapshot::new(&revision, CapabilitySet::all()).is_err());
        let wire = serde_json::json!({ "revision": revision, "allowed": [] });
        assert!(
            serde_json::from_value::<PolicySnapshot>(wire).is_err(),
            "invalid policy revision {revision:?} entered through serde"
        );
    }
}

#[test]
fn valid_policy_serialization_and_unknown_field_rejection_are_preserved() {
    let original = PolicySnapshot::new("policy-v1", CapabilitySet::all()).unwrap();
    let wire = serde_json::to_value(&original).unwrap();
    let restored: PolicySnapshot = serde_json::from_value(wire.clone()).unwrap();
    assert_eq!(restored, original);
    assert_eq!(restored.digest(), original.digest());
    let mut extra = wire;
    extra["unexpected"] = true.into();
    assert!(serde_json::from_value::<PolicySnapshot>(extra).is_err());
}
