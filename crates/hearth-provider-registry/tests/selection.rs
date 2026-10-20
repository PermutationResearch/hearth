use hearth_provider_registry::*;
use std::collections::BTreeSet;

fn request() -> SelectionRequest {
    SelectionRequest {
        provider: None,
        platform: Platform::LINUX_AARCH64,
        route: ModelRoute {
            id: "fixture-model".into(),
            api: ModelApi::OpenaiResponses,
            authorized: true,
        },
        authorized_providers: BTreeSet::from([ProviderId::Builtin]),
        negotiated: None,
        policy: PolicySnapshot::new("policy-v1", CapabilitySet::all()).unwrap(),
        required: CapabilitySet::from([Capability::TextPrompt]),
    }
}

#[test]
fn absent_selection_preserves_builtin_and_pins_a_stable_binding() {
    let registry = ProviderRegistry::production();
    let binding = registry.resolve(&request()).unwrap();
    assert_eq!(binding.provider(), ProviderId::Builtin);
    assert_eq!(
        binding.digest(),
        registry.resolve(&request()).unwrap().digest()
    );
    assert_eq!(binding.model_route(), "fixture-model");
    assert_eq!(
        ProviderBinding::decode(&binding.encode().unwrap()).unwrap(),
        binding
    );
}

#[cfg(feature = "synthetic")]
#[test]
fn alternate_fixture_api_preserves_production_and_original_fixture_bindings() {
    let original = ProviderRegistry::synthetic_fixture();
    let same = ProviderRegistry::synthetic_fixture_for_api(ModelApi::OpenaiResponses);
    let alternate = ProviderRegistry::synthetic_fixture_for_api(ModelApi::AnthropicMessages);
    for descriptor in ProviderRegistry::production().descriptors() {
        assert_eq!(
            alternate.descriptor(descriptor.id()).unwrap().digest(),
            descriptor.digest()
        );
        assert_eq!(
            same.descriptor(descriptor.id()).unwrap().digest(),
            descriptor.digest()
        );
    }
    let mut req = request();
    req.provider = Some(ProviderId::Synthetic);
    req.authorized_providers.insert(ProviderId::Synthetic);
    req.negotiated = Some(CapabilitySet::all());
    assert_eq!(original.resolve(&req).unwrap(), same.resolve(&req).unwrap());
    req.route.api = ModelApi::AnthropicMessages;
    let binding = alternate.resolve(&req).unwrap();
    assert_eq!(
        binding.descriptor().execution(),
        ExecutionKind::SyntheticFixture
    );
    assert!(original.resolve(&req).is_err());
    assert_ne!(
        binding.descriptor().digest(),
        original.descriptor(ProviderId::Synthetic).unwrap().digest()
    );
}

#[test]
fn unknown_and_unauthorized_selection_are_rejected() {
    assert!("repo-supplied-executable".parse::<ProviderId>().is_err());
    let mut req = request();
    req.authorized_providers.clear();
    assert_eq!(
        ProviderRegistry::production().resolve(&req).unwrap_err(),
        RegistryError::UnauthorizedProvider
    );
    req.authorized_providers.insert(ProviderId::Builtin);
    req.route.authorized = false;
    assert_eq!(
        ProviderRegistry::production().resolve(&req).unwrap_err(),
        RegistryError::UnauthorizedRoute
    );
}

#[test]
fn native_candidates_remain_disabled_even_when_authorized() {
    let registry = ProviderRegistry::production();
    for provider in [ProviderId::Codex, ProviderId::ClaudeAgent] {
        let mut req = request();
        req.provider = Some(provider);
        req.authorized_providers.insert(provider);
        assert!(matches!(
            registry.resolve(&req),
            Err(RegistryError::Disabled(_))
        ));
        assert!(matches!(
            registry.descriptor(provider).unwrap().deployment(),
            Deployment::Disabled { .. }
        ));
    }
}

#[test]
fn policy_changes_change_binding_and_tampering_is_rejected() {
    let registry = ProviderRegistry::production();
    let req = request();
    let a = registry.resolve(&req).unwrap();
    let mut changed = req.clone();
    changed.policy = PolicySnapshot::new("policy-v2", CapabilitySet::all()).unwrap();
    assert_ne!(a.digest(), registry.resolve(&changed).unwrap().digest());
    let mut json: serde_json::Value = serde_json::from_str(&a.encode().unwrap()).unwrap();
    json["snapshot"]["model_route"] = "changed-route".into();
    assert_eq!(
        ProviderBinding::decode(&json.to_string()).unwrap_err(),
        RegistryError::BindingDigestMismatch
    );
}

#[test]
fn malformed_policy_is_rejected_and_discovery_is_closed() {
    assert!(PolicySnapshot::new("", CapabilitySet::all()).is_err());
    let registry = ProviderRegistry::production();
    assert_eq!(registry.descriptors().len(), 3);
    assert!(
        registry
            .descriptors()
            .iter()
            .all(|d| d.id() == ProviderId::Builtin
                || matches!(d.deployment(), Deployment::Disabled { .. }))
    );
}

#[cfg(feature = "synthetic")]
#[test]
fn negotiated_policy_intersection_and_platform_route_guards() {
    let registry = ProviderRegistry::synthetic_fixture();
    let mut req = request();
    req.provider = Some(ProviderId::Synthetic);
    req.authorized_providers.insert(ProviderId::Synthetic);
    req.negotiated = Some(CapabilitySet::from([
        Capability::TextPrompt,
        Capability::Cancel,
    ]));
    let binding = registry.resolve(&req).unwrap();
    assert_eq!(
        binding.descriptor().execution(),
        ExecutionKind::SyntheticFixture
    );
    assert!(binding.capabilities().contains(Capability::Cancel));
    assert!(
        !binding
            .capabilities()
            .contains(Capability::NativeCheckpoint)
    );
    req.policy =
        PolicySnapshot::new("restricted", CapabilitySet::from([Capability::TextPrompt])).unwrap();
    assert!(
        !registry
            .resolve(&req)
            .unwrap()
            .capabilities()
            .contains(Capability::Cancel)
    );
    req.required = CapabilitySet::from([Capability::Cancel]);
    assert_eq!(
        registry.resolve(&req).unwrap_err(),
        RegistryError::UnsupportedCapability(Capability::Cancel)
    );
    req.required = CapabilitySet::default();
    req.platform = Platform {
        os: OperatingSystem::Macos,
        architecture: Architecture::Aarch64,
    };
    assert_eq!(
        registry.resolve(&req).unwrap_err(),
        RegistryError::UnsupportedPlatform
    );
    req.platform = Platform::LINUX_AARCH64;
    req.route.api = ModelApi::AnthropicMessages;
    assert_eq!(
        registry.resolve(&req).unwrap_err(),
        RegistryError::IncompatibleModelRoute
    );
    req.route.api = ModelApi::OpenaiResponses;
    req.negotiated = None;
    assert!(registry.resolve(&req).unwrap().capabilities().is_empty());
}
