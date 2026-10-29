//! Closed, operator-owned runtime selection. Model routes never name executables.
//! Bindings are immutable snapshots; their digest detects accidental corruption,
//! not forgery. Authorization remains the control plane's responsibility on use.

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::BTreeSet;
use std::fmt;
use std::str::FromStr;

mod native;
pub use native::NativeInstallation;

/// A provider selected from Hearth's closed registry.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProviderId {
    /// Hearth's built-in agent runtime.
    Builtin,
    /// The Codex runtime, when qualified by the operator.
    Codex,
    /// The Claude Agent runtime, when qualified by the operator.
    ClaudeAgent,
    /// An isolated test fixture, available only with the `synthetic` feature.
    #[cfg(feature = "synthetic")]
    Synthetic,
}

impl ProviderId {
    /// The stable identifier used in serialized registry data.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Builtin => "builtin",
            Self::Codex => "codex",
            Self::ClaudeAgent => "claude_agent",
            #[cfg(feature = "synthetic")]
            Self::Synthetic => "synthetic",
        }
    }
}

impl fmt::Display for ProviderId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for ProviderId {
    type Err = RegistryError;
    fn from_str(value: &str) -> Result<Self, Self::Err> {
        match value {
            "builtin" => Ok(Self::Builtin),
            "codex" => Ok(Self::Codex),
            "claude_agent" => Ok(Self::ClaudeAgent),
            #[cfg(feature = "synthetic")]
            "synthetic" => Ok(Self::Synthetic),
            _ => Err(RegistryError::UnknownProvider),
        }
    }
}

/// An operation a provider may be qualified and authorized to perform.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Capability {
    /// Send a text prompt to the provider.
    TextPrompt,
    /// Receive text incrementally.
    StreamText,
    /// Observe and manage tool calls.
    ToolLifecycle,
    /// Handle provider requests for permission.
    PermissionRequests,
    /// Read files through the runtime.
    FileRead,
    /// Write files through the runtime.
    FileWrite,
    /// Run terminal commands through the runtime.
    Terminal,
    /// Request cancellation of work.
    Cancel,
    /// Load an existing provider session.
    LoadSession,
    /// Use a native provider checkpoint.
    NativeCheckpoint,
    /// Select a model for the provider.
    ModelSelection,
    /// Configure provider options.
    ConfigOptions,
}

/// An ordered set of provider capabilities used in policies and bindings.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct CapabilitySet(BTreeSet<Capability>);

impl CapabilitySet {
    /// All capabilities known to this version, regardless of qualification.
    pub fn all() -> Self {
        Self::from([
            Capability::TextPrompt,
            Capability::StreamText,
            Capability::ToolLifecycle,
            Capability::PermissionRequests,
            Capability::FileRead,
            Capability::FileWrite,
            Capability::Terminal,
            Capability::Cancel,
            Capability::LoadSession,
            Capability::NativeCheckpoint,
            Capability::ModelSelection,
            Capability::ConfigOptions,
        ])
    }
    /// Whether this set includes the capability.
    pub fn contains(&self, capability: Capability) -> bool {
        self.0.contains(&capability)
    }
    /// Whether this set has no capabilities.
    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }
    /// Iterate in the capabilities' stable enum order.
    pub fn iter(&self) -> impl Iterator<Item = Capability> + '_ {
        self.0.iter().copied()
    }
    /// Capabilities present in both sets.
    pub fn intersection(&self, other: &Self) -> Self {
        Self(self.0.intersection(&other.0).copied().collect())
    }
}

impl<const N: usize> From<[Capability; N]> for CapabilitySet {
    fn from(value: [Capability; N]) -> Self {
        Self(value.into_iter().collect())
    }
}

/// The operating system on which a provider executes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OperatingSystem {
    /// Linux.
    Linux,
    /// macOS.
    Macos,
    /// Windows.
    Windows,
}
/// The instruction-set architecture on which a provider executes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Architecture {
    /// 64-bit ARM.
    Aarch64,
    /// 64-bit x86.
    X86_64,
}
/// The operating system and architecture required by a binding.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Platform {
    /// The operating system.
    pub os: OperatingSystem,
    /// The instruction-set architecture.
    pub architecture: Architecture,
}
impl Platform {
    /// Linux on 64-bit ARM.
    pub const LINUX_AARCH64: Self = Self {
        os: OperatingSystem::Linux,
        architecture: Architecture::Aarch64,
    };
    /// Linux on 64-bit x86.
    pub const LINUX_X86_64: Self = Self {
        os: OperatingSystem::Linux,
        architecture: Architecture::X86_64,
    };
}

/// The wire API used by the selected model route.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ModelApi {
    /// OpenAI Responses API.
    OpenaiResponses,
    /// OpenAI Chat Completions API.
    OpenaiChatCompletions,
    /// Anthropic Messages API.
    AnthropicMessages,
}
/// A model route and the control plane's authorization decision for it.
#[derive(Debug, Clone)]
pub struct ModelRoute {
    /// The control plane's route identifier.
    pub id: String,
    /// The route's model wire API.
    pub api: ModelApi,
    /// Whether the control plane authorized this route for the request.
    pub authorized: bool,
}

/// Whether a provider is available for selection, with a reason when it is not.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "state", rename_all = "snake_case", deny_unknown_fields)]
pub enum Deployment {
    /// The descriptor can be selected, subject to other checks.
    Available,
    /// An operator or registry policy disabled selection.
    Disabled {
        /// Explanation of the disabled state.
        reason: String,
    },
    /// The provider is not currently available.
    Unavailable {
        /// Explanation of the unavailable state.
        reason: String,
    },
}
/// Where and how a provider is executed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ExecutionKind {
    /// Execute in Hearth's built-in runtime.
    Builtin,
    /// Execute a native provider in a guest using ACP.
    GuestAcp,
    /// Execute the synthetic test fixture.
    #[cfg(feature = "synthetic")]
    SyntheticFixture,
}
/// An artifact reference, including built-in and unqualified providers.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum ArtifactReference {
    /// Built into the running control plane; this version is not a source hash.
    Embedded {
        /// Built-in runtime version identifier.
        version: String,
    },
    /// No production artifact is qualified yet; selection must remain disabled.
    Unqualified,
    /// Whole protected native bundle inventory, installed only by the operator.
    NativeBundle {
        /// Operator-owned bundle name.
        name: String,
        /// Lowercase hexadecimal SHA-256 of its manifest.
        manifest_sha256: String,
    },
    /// A synthetic test artifact, never a production bundle.
    #[cfg(feature = "synthetic")]
    SyntheticFixture {
        /// Fixture format version.
        version: u32,
    },
}

/// Registry-owned provider metadata used when resolving a binding.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProviderDescriptor {
    id: ProviderId,
    display_name: String,
    execution: ExecutionKind,
    artifact: ArtifactReference,
    platforms: BTreeSet<Platform>,
    model_apis: BTreeSet<ModelApi>,
    qualified_capabilities: CapabilitySet,
    deployment: Deployment,
    adapter_version: Option<String>,
    vendor_version: Option<String>,
    protocol_version: Option<String>,
    configuration_schema: String,
    policy_profile_digest: String,
    last_successful_probe: Option<String>,
}

impl ProviderDescriptor {
    /// The provider's stable identifier.
    pub fn id(&self) -> ProviderId {
        self.id
    }
    /// A human-readable provider name.
    pub fn display_name(&self) -> &str {
        &self.display_name
    }
    /// The provider's execution kind.
    pub fn execution(&self) -> ExecutionKind {
        self.execution
    }
    /// The descriptor's availability for selection.
    pub fn deployment(&self) -> &Deployment {
        &self.deployment
    }
    /// The capabilities qualified for this descriptor, before policy or negotiation.
    pub fn qualified_capabilities(&self) -> &CapabilitySet {
        &self.qualified_capabilities
    }
    /// Platforms qualified for this descriptor.
    pub fn platforms(&self) -> &BTreeSet<Platform> {
        &self.platforms
    }
    /// Model wire APIs supported by this descriptor.
    pub fn model_apis(&self) -> &BTreeSet<ModelApi> {
        &self.model_apis
    }
    /// The descriptor's artifact reference.
    pub fn artifact(&self) -> &ArtifactReference {
        &self.artifact
    }
    /// A canonical corruption-detection digest, not a signature.
    pub fn digest(&self) -> String {
        canonical_digest(self)
    }
}

/// A validated policy revision and the capabilities it permits.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct PolicySnapshot {
    revision: String,
    allowed: CapabilitySet,
}
impl<'de> Deserialize<'de> for PolicySnapshot {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        #[derive(Deserialize)]
        #[serde(deny_unknown_fields)]
        struct StoredPolicy {
            revision: String,
            allowed: CapabilitySet,
        }
        let stored = StoredPolicy::deserialize(deserializer)?;
        Self::new(&stored.revision, stored.allowed).map_err(serde::de::Error::custom)
    }
}

impl PolicySnapshot {
    /// Validates the revision name and captures the allowed capabilities.
    pub fn new(revision: &str, allowed: CapabilitySet) -> Result<Self, RegistryError> {
        validate_name(revision)?;
        Ok(Self {
            revision: revision.into(),
            allowed,
        })
    }
    /// The validated policy revision identifier.
    pub fn revision(&self) -> &str {
        &self.revision
    }
    /// Capabilities allowed by this policy.
    pub fn allowed(&self) -> &CapabilitySet {
        &self.allowed
    }
    /// A canonical corruption-detection digest, not a signature.
    pub fn digest(&self) -> String {
        canonical_digest(self)
    }
}

/// Inputs to provider selection, including control-plane authorization.
#[derive(Debug, Clone)]
pub struct SelectionRequest {
    /// The requested provider; `None` selects the built-in provider.
    pub provider: Option<ProviderId>,
    /// Where the provider must be qualified to run.
    pub platform: Platform,
    /// The model route and its authorization decision.
    pub route: ModelRoute,
    /// Supplied by Hearth authorization, never by the provider or repository.
    pub authorized_providers: BTreeSet<ProviderId>,
    /// Absent external negotiation grants no external capability.
    pub negotiated: Option<CapabilitySet>,
    /// Policy whose allowed capabilities constrain the binding.
    pub policy: PolicySnapshot,
    /// Capabilities that must survive qualification, negotiation and policy.
    pub required: CapabilitySet,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct BindingSnapshot {
    version: u32,
    registry_version: u32,
    descriptor: ProviderDescriptor,
    platform: Platform,
    model_route: String,
    model_api: ModelApi,
    policy: PolicySnapshot,
    effective_capabilities: CapabilitySet,
}

/// An immutable selection snapshot with a digest for detecting corruption.
///
/// The digest is not a signature; a decoded binding still needs authorization
/// before execution.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ProviderBinding {
    snapshot: BindingSnapshot,
    digest: String,
}
impl ProviderBinding {
    /// The selected provider.
    pub fn provider(&self) -> ProviderId {
        self.snapshot.descriptor.id
    }
    /// The descriptor captured at selection time.
    pub fn descriptor(&self) -> &ProviderDescriptor {
        &self.snapshot.descriptor
    }
    /// The selected model route identifier.
    pub fn model_route(&self) -> &str {
        &self.snapshot.model_route
    }
    /// The selected model wire API.
    pub fn model_api(&self) -> ModelApi {
        self.snapshot.model_api
    }
    /// The platform captured in the binding.
    pub fn platform(&self) -> Platform {
        self.snapshot.platform
    }
    /// The policy captured in the binding.
    pub fn policy(&self) -> &PolicySnapshot {
        &self.snapshot.policy
    }
    /// The effective capabilities after selection checks.
    pub fn capabilities(&self) -> &CapabilitySet {
        &self.snapshot.effective_capabilities
    }
    /// The stored corruption-detection digest, not a signature.
    pub fn digest(&self) -> &str {
        &self.digest
    }
    /// The version of the registry snapshot format.
    pub fn registry_version(&self) -> u32 {
        self.snapshot.registry_version
    }
    /// Serialize the binding for storage.
    pub fn encode(&self) -> Result<String, RegistryError> {
        serde_json::to_string(self).map_err(|_| RegistryError::InvalidBinding)
    }
    /// Parses stored snapshots with integrity checks; does not authorize execution.
    pub fn decode(json: &str) -> Result<Self, RegistryError> {
        #[derive(Deserialize)]
        #[serde(deny_unknown_fields)]
        struct Stored {
            snapshot: BindingSnapshot,
            digest: String,
        }
        if json.len() > 65_536 {
            return Err(RegistryError::InvalidBinding);
        }
        let stored: Stored =
            serde_json::from_str(json).map_err(|_| RegistryError::InvalidBinding)?;
        if stored.snapshot.version != 1 || stored.snapshot.registry_version != 1 {
            return Err(RegistryError::InvalidBinding);
        }
        validate_name(&stored.snapshot.model_route)?;
        validate_name(stored.snapshot.policy.revision())?;
        if canonical_digest(&stored.snapshot) != stored.digest {
            return Err(RegistryError::BindingDigestMismatch);
        }
        let snapshot = &stored.snapshot;
        let descriptor = &snapshot.descriptor;
        let artifact_matches = match (&descriptor.artifact, descriptor.execution, descriptor.id) {
            (
                ArtifactReference::Embedded { version },
                ExecutionKind::Builtin,
                ProviderId::Builtin,
            ) => !version.is_empty(),
            (
                ArtifactReference::NativeBundle {
                    name,
                    manifest_sha256,
                },
                ExecutionKind::GuestAcp,
                ProviderId::Codex | ProviderId::ClaudeAgent,
            ) => {
                native::valid_artifact(name, manifest_sha256)
                    && descriptor.platforms == BTreeSet::from([Platform::LINUX_AARCH64])
                    && descriptor
                        .qualified_capabilities
                        .iter()
                        .all(|c| native::guarded_capabilities().contains(c))
            }
            #[cfg(feature = "synthetic")]
            (
                ArtifactReference::SyntheticFixture { version: 1 },
                ExecutionKind::SyntheticFixture,
                ProviderId::Synthetic,
            ) => true,
            _ => false,
        };
        if !artifact_matches
            || descriptor.deployment != Deployment::Available
            || !descriptor.platforms.contains(&snapshot.platform)
            || !descriptor.model_apis.contains(&snapshot.model_api)
            || snapshot.effective_capabilities.iter().any(|c| {
                !descriptor.qualified_capabilities.contains(c)
                    || !snapshot.policy.allowed.contains(c)
            })
        {
            return Err(RegistryError::InvalidBinding);
        }
        Ok(Self {
            snapshot: stored.snapshot,
            digest: stored.digest,
        })
    }
}

/// Operator-owned descriptors used to select qualified providers.
#[derive(Debug, Clone)]
pub struct ProviderRegistry {
    descriptors: Vec<ProviderDescriptor>,
}
impl Default for ProviderRegistry {
    fn default() -> Self {
        Self::production()
    }
}
impl ProviderRegistry {
    /// Construct production descriptors; native candidates start disabled.
    pub fn production() -> Self {
        let mut builtin = descriptor(ProviderId::Builtin, "Hearth", ExecutionKind::Builtin);
        builtin.artifact = ArtifactReference::Embedded {
            version: env!("CARGO_PKG_VERSION").into(),
        };
        builtin.model_apis = BTreeSet::from([
            ModelApi::OpenaiResponses,
            ModelApi::OpenaiChatCompletions,
            ModelApi::AnthropicMessages,
        ]);
        builtin.qualified_capabilities = CapabilitySet::from([
            Capability::TextPrompt,
            Capability::StreamText,
            Capability::ToolLifecycle,
            Capability::PermissionRequests,
            Capability::FileRead,
            Capability::FileWrite,
            Capability::Terminal,
            Capability::Cancel,
            Capability::ModelSelection,
        ]);
        builtin.deployment = Deployment::Available;
        let mut codex = descriptor(ProviderId::Codex, "Codex", ExecutionKind::GuestAcp);
        codex.model_apis.insert(ModelApi::OpenaiResponses);
        codex.vendor_version = Some("0.163.0".into());
        let mut claude = descriptor(
            ProviderId::ClaudeAgent,
            "Claude Agent",
            ExecutionKind::GuestAcp,
        );
        claude.model_apis.insert(ModelApi::AnthropicMessages);
        claude.vendor_version = Some("0.3.302".into());
        Self {
            descriptors: vec![builtin, codex, claude],
        }
    }
    /// Add the isolated synthetic provider to production descriptors for tests.
    #[cfg(feature = "synthetic")]
    pub fn synthetic_fixture() -> Self {
        let mut registry = Self::production();
        let mut synthetic = descriptor(
            ProviderId::Synthetic,
            "Synthetic fixture",
            ExecutionKind::SyntheticFixture,
        );
        synthetic.artifact = ArtifactReference::SyntheticFixture { version: 1 };
        synthetic.model_apis.insert(ModelApi::OpenaiResponses);
        synthetic.qualified_capabilities = CapabilitySet::from([
            Capability::TextPrompt,
            Capability::StreamText,
            Capability::PermissionRequests,
            Capability::Cancel,
        ]);
        synthetic.deployment = Deployment::Available;
        registry.descriptors.push(synthetic);
        registry
    }
    /// Isolated control-plane fixture for one wire API. Production descriptors
    /// and the original Responses fixture remain unchanged.
    #[cfg(feature = "synthetic")]
    pub fn synthetic_fixture_for_api(api: ModelApi) -> Self {
        let mut registry = Self::synthetic_fixture();
        let fixture = registry
            .descriptors
            .iter_mut()
            .find(|d| d.id == ProviderId::Synthetic)
            .expect("synthetic fixture constructor always supplies its descriptor");
        fixture.model_apis = BTreeSet::from([api]);
        registry
    }
    /// All descriptors in registry order.
    pub fn descriptors(&self) -> &[ProviderDescriptor] {
        &self.descriptors
    }
    /// Look up a descriptor without authorizing its use.
    pub fn descriptor(&self, id: ProviderId) -> Option<&ProviderDescriptor> {
        self.descriptors.iter().find(|d| d.id == id)
    }
    /// Resolves an authorized route and provider, refusing missing requirements.
    /// Effective capabilities are qualified and policy-allowed; external
    /// providers must also negotiate them. The built-in uses its qualified set.
    pub fn resolve(&self, request: &SelectionRequest) -> Result<ProviderBinding, RegistryError> {
        let provider = request.provider.unwrap_or(ProviderId::Builtin);
        if !request.authorized_providers.contains(&provider) {
            return Err(RegistryError::UnauthorizedProvider);
        }
        if !request.route.authorized {
            return Err(RegistryError::UnauthorizedRoute);
        }
        validate_name(&request.route.id)?;
        validate_name(request.policy.revision())?;
        let descriptor = self
            .descriptor(provider)
            .ok_or(RegistryError::UnknownProvider)?;
        match &descriptor.deployment {
            Deployment::Available => {}
            Deployment::Disabled { reason } => return Err(RegistryError::Disabled(reason.clone())),
            Deployment::Unavailable { reason } => {
                return Err(RegistryError::Unavailable(reason.clone()));
            }
        }
        if !descriptor.platforms.contains(&request.platform) {
            return Err(RegistryError::UnsupportedPlatform);
        }
        if !descriptor.model_apis.contains(&request.route.api) {
            return Err(RegistryError::IncompatibleModelRoute);
        }
        let negotiated = if provider == ProviderId::Builtin {
            descriptor.qualified_capabilities.clone()
        } else {
            request.negotiated.clone().unwrap_or_default()
        };
        let effective_capabilities = descriptor
            .qualified_capabilities
            .intersection(&negotiated)
            .intersection(request.policy.allowed());
        for capability in request.required.iter() {
            if !effective_capabilities.contains(capability) {
                return Err(RegistryError::UnsupportedCapability(capability));
            }
        }
        let snapshot = BindingSnapshot {
            version: 1,
            registry_version: 1,
            descriptor: descriptor.clone(),
            platform: request.platform,
            model_route: request.route.id.clone(),
            model_api: request.route.api,
            policy: request.policy.clone(),
            effective_capabilities,
        };
        let digest = canonical_digest(&snapshot);
        Ok(ProviderBinding { snapshot, digest })
    }
}

fn descriptor(id: ProviderId, display: &str, execution: ExecutionKind) -> ProviderDescriptor {
    ProviderDescriptor {
        id,
        display_name: display.into(),
        execution,
        artifact: ArtifactReference::Unqualified,
        platforms: BTreeSet::from([Platform::LINUX_AARCH64, Platform::LINUX_X86_64]),
        model_apis: BTreeSet::new(),
        qualified_capabilities: CapabilitySet::default(),
        deployment: Deployment::Disabled {
            reason: "Native policy, guest supervision and recovery qualification are incomplete"
                .into(),
        },
        adapter_version: None,
        vendor_version: None,
        protocol_version: (execution == ExecutionKind::GuestAcp).then(|| "acp-v1".into()),
        configuration_schema: "hearth-provider-config-v1:no-user-launch-configuration".into(),
        policy_profile_digest: canonical_digest(&"hearth-managed-deny-unknown-v1"),
        last_successful_probe: None,
    }
}

fn canonical_digest(value: &impl Serialize) -> String {
    // All maps/sets in the snapshot are ordered and schemas use stable field order.
    let bytes = serde_json::to_vec(value)
        .expect("registry snapshots contain only infallibly serializable fields");
    format!("sha256:{:x}", Sha256::digest(bytes))
}
fn validate_name(value: &str) -> Result<(), RegistryError> {
    if value.is_empty() || value.len() > 128 || value.chars().any(char::is_control) {
        Err(RegistryError::InvalidConfiguration)
    } else {
        Ok(())
    }
}

/// A rejected registry configuration, selection or stored binding.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RegistryError {
    /// The requested provider has no descriptor.
    UnknownProvider,
    /// The control plane did not authorize the requested provider.
    UnauthorizedProvider,
    /// The control plane did not authorize the model route.
    UnauthorizedRoute,
    /// The provider descriptor is disabled, with its recorded reason.
    Disabled(String),
    /// The provider descriptor is unavailable, with its recorded reason.
    Unavailable(String),
    /// The requested platform is not qualified.
    UnsupportedPlatform,
    /// The model route's wire API is not supported by the provider.
    IncompatibleModelRoute,
    /// A required capability is absent from the effective capability set.
    UnsupportedCapability(Capability),
    /// An operator input or validated name is invalid.
    InvalidConfiguration,
    /// A stored binding is malformed or violates registry invariants.
    InvalidBinding,
    /// A stored binding's digest does not match its snapshot.
    BindingDigestMismatch,
}
impl fmt::Display for RegistryError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{self:?}")
    }
}
impl std::error::Error for RegistryError {}
