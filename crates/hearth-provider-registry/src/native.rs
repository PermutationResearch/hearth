//! Explicit operator installation; no repository or HTTP executable configuration.
use super::*;

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NativeInstallation {
    pub provider: ProviderId,
    pub platform: Platform,
    pub name: String,
    pub manifest_sha256: String,
}
impl ProviderRegistry {
    /// Compose an explicitly pinned installation. This does not install artifacts,
    /// enroll machine trust or turn on a running control plane's native runtime.
    pub fn with_native_installations(
        installations: Vec<NativeInstallation>,
    ) -> Result<Self, RegistryError> {
        let mut registry = Self::production();
        let mut seen = BTreeSet::new();
        for install in installations {
            if !matches!(
                install.provider,
                ProviderId::Codex | ProviderId::ClaudeAgent
            ) || install.platform != Platform::LINUX_AARCH64
                || !seen.insert(install.provider)
                || !valid_artifact(&install.name, &install.manifest_sha256)
            {
                return Err(RegistryError::InvalidConfiguration);
            }
            let descriptor = registry
                .descriptors
                .iter_mut()
                .find(|d| d.id == install.provider)
                .ok_or(RegistryError::UnknownProvider)?;
            descriptor.artifact = ArtifactReference::NativeBundle {
                name: install.name,
                manifest_sha256: install.manifest_sha256,
            };
            descriptor.platforms = BTreeSet::from([install.platform]);
            descriptor.qualified_capabilities = guarded_capabilities();
            descriptor.adapter_version = Some("1.0.0".into());
            descriptor.deployment = Deployment::Available;
        }
        Ok(registry)
    }
}
pub(super) fn valid_artifact(name: &str, sha: &str) -> bool {
    validate_name(name).is_ok()
        && sha.len() == 64
        && sha
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}
pub(super) fn guarded_capabilities() -> CapabilitySet {
    CapabilitySet::from([
        Capability::TextPrompt,
        Capability::StreamText,
        Capability::ToolLifecycle,
        Capability::PermissionRequests,
        Capability::FileRead,
        Capability::FileWrite,
        Capability::Terminal,
        Capability::Cancel,
        Capability::ModelSelection,
    ])
}
