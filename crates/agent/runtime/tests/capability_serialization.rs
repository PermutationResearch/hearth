use hearth_agent_runtime::session_kernel::{
    Capability, CapabilityValue, ProviderCapabilityRegistry,
};

#[test]
fn populated_capabilities_round_trip_through_json() {
    let mut registry = ProviderCapabilityRegistry::new(3).unwrap();
    registry
        .register_model(
            "openai",
            "model",
            Capability::Streaming,
            CapabilityValue::Supported,
        )
        .unwrap();
    registry
        .register_provider(
            "openai",
            Capability::ToolChoice,
            CapabilityValue::Unsupported,
        )
        .unwrap();
    registry
        .register_default(Capability::Reasoning, CapabilityValue::Unknown)
        .unwrap();
    registry
        .register_provider("*", Capability::Reasoning, CapabilityValue::Supported)
        .unwrap();

    let encoded = serde_json::to_string(&registry).expect("populated registry encodes as JSON");
    let restored: ProviderCapabilityRegistry = serde_json::from_str(&encoded).unwrap();
    assert_eq!(restored, registry);
    assert_eq!(restored.digest(), registry.digest());
}

#[test]
fn decoded_registry_rejects_duplicate_and_invalid_entries() {
    let mut registry = ProviderCapabilityRegistry::new(1).unwrap();
    registry
        .register_model(
            "openai",
            "model",
            Capability::Streaming,
            CapabilityValue::Supported,
        )
        .unwrap();
    let encoded = serde_json::to_value(&registry).unwrap();

    let mut duplicate = encoded.clone();
    let entries = duplicate["model_entries"].as_array_mut().unwrap();
    entries.push(entries[0].clone());
    assert!(serde_json::from_value::<ProviderCapabilityRegistry>(duplicate).is_err());

    let mut invalid = encoded.clone();
    invalid["model_entries"][0]["key"]["provider"] = "bad provider".into();
    assert!(serde_json::from_value::<ProviderCapabilityRegistry>(invalid).is_err());

    let mut wrong_scope = encoded;
    wrong_scope["model_entries"][0]["key"]["model"] = serde_json::Value::Null;
    assert!(serde_json::from_value::<ProviderCapabilityRegistry>(wrong_scope).is_err());
}

#[test]
fn accepts_the_previously_serializable_registry_json() {
    let legacy = serde_json::json!({
        "schema": "hsm.agent.provider_capability.v1",
        "version": 2,
        "model_entries": {},
        "provider_defaults": {},
        "registry_defaults": { "streaming": { "value": "supported" } }
    });
    let registry: ProviderCapabilityRegistry = serde_json::from_value(legacy).unwrap();
    assert_eq!(
        registry.resolve("any", "any", Capability::Streaming).value,
        CapabilityValue::Supported
    );
}
