use hearth_provider_registry::*;
use std::collections::BTreeSet;

fn install(provider: ProviderId) -> NativeInstallation {
    NativeInstallation {
        provider,
        platform: Platform::LINUX_AARCH64,
        name: "hearth-acp-1".into(),
        manifest_sha256: "ab".repeat(32),
    }
}
fn request(provider: ProviderId) -> SelectionRequest {
    SelectionRequest {
        provider: Some(provider),
        platform: Platform::LINUX_AARCH64,
        route: ModelRoute {
            id: "managed".into(),
            api: if provider == ProviderId::Codex {
                ModelApi::OpenaiResponses
            } else {
                ModelApi::AnthropicMessages
            },
            authorized: true,
        },
        authorized_providers: BTreeSet::from([ProviderId::Builtin, provider]),
        negotiated: Some(CapabilitySet::all()),
        policy: PolicySnapshot::new("hearth-native-policy-v1", CapabilitySet::all()).unwrap(),
        required: CapabilitySet::from([Capability::TextPrompt]),
    }
}
#[test]
fn explicit_installation_keeps_builtin_default_and_other_provider_disabled() {
    let original = ProviderRegistry::production();
    let registry = ProviderRegistry::with_native_installations(vec![install(ProviderId::Codex)])
        .expect("explicit reviewed bundle installation must resolve a native descriptor");
    assert_eq!(
        registry.descriptor(ProviderId::Builtin).unwrap().digest(),
        original.descriptor(ProviderId::Builtin).unwrap().digest()
    );
    assert!(matches!(
        registry
            .descriptor(ProviderId::ClaudeAgent)
            .unwrap()
            .deployment(),
        Deployment::Disabled { .. }
    ));
    let mut req = request(ProviderId::Codex);
    req.provider = None;
    assert_eq!(
        registry.resolve(&req).unwrap().provider(),
        ProviderId::Builtin
    );
    assert!(original.resolve(&request(ProviderId::Codex)).is_err());
}
#[test]
fn native_binding_pins_bundle_identity_and_cannot_claim_unqualified_resume_or_platform() {
    for provider in [ProviderId::Codex, ProviderId::ClaudeAgent] {
        let registry = ProviderRegistry::with_native_installations(vec![install(provider)])
            .expect("native installation must be selectable through explicit operator composition");
        let mut req = request(provider);
        let binding = registry.resolve(&req).unwrap();
        assert_eq!(
            binding.descriptor().artifact(),
            &ArtifactReference::NativeBundle {
                name: "hearth-acp-1".into(),
                manifest_sha256: "ab".repeat(32)
            }
        );
        assert_eq!(
            ProviderBinding::decode(&binding.encode().unwrap()).unwrap(),
            binding
        );
        assert!(!binding.capabilities().contains(Capability::LoadSession));
        assert!(
            !binding
                .capabilities()
                .contains(Capability::NativeCheckpoint)
        );
        assert!(!binding.capabilities().contains(Capability::ConfigOptions));
        req.required = CapabilitySet::from([Capability::NativeCheckpoint]);
        assert!(registry.resolve(&req).is_err());
        req.required = CapabilitySet::from([Capability::TextPrompt]);
        req.platform = Platform::LINUX_X86_64;
        assert!(registry.resolve(&req).is_err());
        let other = ProviderRegistry::with_native_installations(vec![NativeInstallation {
            manifest_sha256: "cd".repeat(32),
            ..install(provider)
        }])
        .unwrap();
        assert_ne!(
            binding.descriptor().digest(),
            other.descriptor(provider).unwrap().digest()
        );
    }
}
#[test]
fn native_installation_rejects_ambiguous_or_unqualified_operator_inputs() {
    let good = install(ProviderId::Codex);
    for invalid in [
        install(ProviderId::Builtin),
        NativeInstallation {
            manifest_sha256: "NOT-A-HASH".into(),
            ..good.clone()
        },
        NativeInstallation {
            platform: Platform::LINUX_X86_64,
            ..good.clone()
        },
        NativeInstallation {
            name: "".into(),
            ..good.clone()
        },
    ] {
        assert!(ProviderRegistry::with_native_installations(vec![invalid]).is_err());
    }
    assert!(ProviderRegistry::with_native_installations(vec![good.clone(), good]).is_err());
}
