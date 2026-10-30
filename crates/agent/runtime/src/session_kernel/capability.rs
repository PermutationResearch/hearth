//! Central provider/model compatibility knowledge.
//!
//! Company OS still decides which HostModelBinding is admitted. This registry
//! answers the separate compatibility question: which protocol features are
//! safe for that bound provider/model? Resolution has explicit precedence and
//! an explicit Unknown value so missing knowledge cannot masquerade as support.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

pub const CAPABILITY_SCHEMA_V1: &str = "hsm.agent.provider_capability.v1";

#[derive(Clone, Copy, Debug, Deserialize, Eq, Hash, Ord, PartialEq, PartialOrd, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Capability {
    ToolChoice,
    Reasoning,
    StrictSchemas,
    Streaming,
    TokenCounting,
    Compaction,
    ToolSearch,
    Multimodal,
    Retries,
    OutputRepair,
    GrammarDialect,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(tag = "value", rename_all = "snake_case")]
pub enum CapabilityValue {
    Supported,
    Unsupported,
    Unknown,
    Dialect { name: String, strict: bool },
    Limit { maximum: u64 },
}

impl CapabilityValue {
    #[must_use]
    pub const fn is_known(&self) -> bool {
        !matches!(self, Self::Unknown)
    }

    #[must_use]
    pub const fn is_supported(&self) -> bool {
        matches!(
            self,
            Self::Supported | Self::Dialect { .. } | Self::Limit { .. }
        )
    }

    fn validate(&self) -> Result<(), CapabilityError> {
        match self {
            Self::Dialect { name, .. } => {
                validate_token("dialect", name.clone())?;
            }
            Self::Limit { maximum } if *maximum == 0 => {
                return Err(CapabilityError::InvalidValue);
            }
            Self::Supported | Self::Unsupported | Self::Unknown | Self::Limit { .. } => {}
        }
        Ok(())
    }
}

#[derive(Clone, Debug, Deserialize, Eq, Hash, Ord, PartialEq, PartialOrd, Serialize)]
pub struct CapabilityKey {
    pub provider: String,
    pub model: Option<String>,
    pub capability: Capability,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct CapabilityEntry {
    pub key: CapabilityKey,
    pub value: CapabilityValue,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum CapabilitySource {
    ExactModel,
    ProviderDefault,
    RegistryDefault,
    Unknown,
}

impl CapabilitySource {
    #[must_use]
    pub const fn precedence(self) -> u8 {
        match self {
            Self::ExactModel => 3,
            Self::ProviderDefault => 2,
            Self::RegistryDefault => 1,
            Self::Unknown => 0,
        }
    }
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct CapabilityResolution {
    pub schema: String,
    pub capability: Capability,
    pub value: CapabilityValue,
    pub source: CapabilitySource,
    pub precedence: u8,
    pub registry_version: u32,
    pub registry_digest: String,
}

impl CapabilityResolution {
    #[must_use]
    pub fn is_unknown(&self) -> bool {
        matches!(self.value, CapabilityValue::Unknown)
    }
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(try_from = "RegistryRepresentation", into = "RegistryRepresentation")]
pub struct ProviderCapabilityRegistry {
    pub schema: String,
    pub version: u32,
    model_entries: BTreeMap<CapabilityKey, CapabilityValue>,
    provider_defaults: BTreeMap<(String, Capability), CapabilityValue>,
    registry_defaults: BTreeMap<Capability, CapabilityValue>,
}

// JSON object keys must be strings; explicit entry lists also keep model,
// provider and registry defaults distinct when a provider is named `*`.
#[derive(Deserialize, Serialize)]
struct RegistryRepresentation {
    schema: String,
    version: u32,
    #[serde(deserialize_with = "deserialize_entries")]
    model_entries: Vec<CapabilityEntry>,
    #[serde(deserialize_with = "deserialize_entries")]
    provider_defaults: Vec<CapabilityEntry>,
    #[serde(deserialize_with = "deserialize_defaults")]
    registry_defaults: Vec<(Capability, CapabilityValue)>,
}

fn deserialize_entries<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> Result<Vec<CapabilityEntry>, D::Error> {
    #[derive(Deserialize)]
    #[serde(untagged)]
    enum Entries {
        Current(Vec<CapabilityEntry>),
        Legacy(BTreeMap<String, serde::de::IgnoredAny>),
    }
    match Entries::deserialize(deserializer)? {
        Entries::Current(entries) => Ok(entries),
        Entries::Legacy(entries) if entries.is_empty() => Ok(Vec::new()),
        Entries::Legacy(_) => Err(serde::de::Error::custom("legacy entry map must be empty")),
    }
}

fn deserialize_defaults<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> Result<Vec<(Capability, CapabilityValue)>, D::Error> {
    #[derive(Deserialize)]
    #[serde(untagged)]
    enum Defaults {
        Current(Vec<(Capability, CapabilityValue)>),
        Legacy(BTreeMap<Capability, CapabilityValue>),
    }
    Ok(match Defaults::deserialize(deserializer)? {
        Defaults::Current(entries) => entries,
        Defaults::Legacy(entries) => entries.into_iter().collect(),
    })
}

impl From<ProviderCapabilityRegistry> for RegistryRepresentation {
    fn from(registry: ProviderCapabilityRegistry) -> Self {
        Self {
            schema: registry.schema,
            version: registry.version,
            model_entries: registry
                .model_entries
                .into_iter()
                .map(|(key, value)| CapabilityEntry { key, value })
                .collect(),
            provider_defaults: registry
                .provider_defaults
                .into_iter()
                .map(|((provider, capability), value)| CapabilityEntry {
                    key: CapabilityKey {
                        provider,
                        model: None,
                        capability,
                    },
                    value,
                })
                .collect(),
            registry_defaults: registry.registry_defaults.into_iter().collect(),
        }
    }
}

impl TryFrom<RegistryRepresentation> for ProviderCapabilityRegistry {
    type Error = CapabilityError;

    fn try_from(representation: RegistryRepresentation) -> Result<Self, Self::Error> {
        if representation.schema != CAPABILITY_SCHEMA_V1 {
            return Err(CapabilityError::InvalidSchema);
        }
        let mut registry = Self::new(representation.version)?;
        for CapabilityEntry { key, value } in representation.model_entries {
            let model = key.model.ok_or(CapabilityError::InvalidValue)?;
            registry.register_model(key.provider, model, key.capability, value)?;
        }
        for CapabilityEntry { key, value } in representation.provider_defaults {
            if key.model.is_some() {
                return Err(CapabilityError::InvalidValue);
            }
            registry.register_provider(key.provider, key.capability, value)?;
        }
        for (capability, value) in representation.registry_defaults {
            registry.register_default(capability, value)?;
        }
        Ok(registry)
    }
}

impl Default for ProviderCapabilityRegistry {
    fn default() -> Self {
        Self::new(1).expect("the default capability registry version is valid")
    }
}

impl ProviderCapabilityRegistry {
    pub fn new(version: u32) -> Result<Self, CapabilityError> {
        if version == 0 {
            return Err(CapabilityError::InvalidVersion);
        }
        Ok(Self {
            schema: CAPABILITY_SCHEMA_V1.to_owned(),
            version,
            model_entries: BTreeMap::new(),
            provider_defaults: BTreeMap::new(),
            registry_defaults: BTreeMap::new(),
        })
    }

    pub fn validate(&self) -> Result<(), CapabilityError> {
        if self.schema != CAPABILITY_SCHEMA_V1 {
            return Err(CapabilityError::InvalidSchema);
        }
        if self.version == 0 {
            return Err(CapabilityError::InvalidVersion);
        }
        for value in self
            .model_entries
            .values()
            .chain(self.provider_defaults.values())
            .chain(self.registry_defaults.values())
        {
            value.validate()?;
        }
        Ok(())
    }

    pub fn register_model(
        &mut self,
        provider: impl Into<String>,
        model: impl Into<String>,
        capability: Capability,
        value: CapabilityValue,
    ) -> Result<(), CapabilityError> {
        let provider = validate_token("provider", provider.into())?;
        let model = validate_token("model", model.into())?;
        value.validate()?;
        let key = CapabilityKey {
            provider,
            model: Some(model),
            capability,
        };
        if self.model_entries.contains_key(&key) {
            return Err(CapabilityError::Duplicate);
        }
        self.model_entries.insert(key, value);
        Ok(())
    }

    pub fn register_provider(
        &mut self,
        provider: impl Into<String>,
        capability: Capability,
        value: CapabilityValue,
    ) -> Result<(), CapabilityError> {
        let provider = validate_token("provider", provider.into())?;
        value.validate()?;
        let key = (provider, capability);
        if self.provider_defaults.contains_key(&key) {
            return Err(CapabilityError::Duplicate);
        }
        self.provider_defaults.insert(key, value);
        Ok(())
    }

    pub fn register_default(
        &mut self,
        capability: Capability,
        value: CapabilityValue,
    ) -> Result<(), CapabilityError> {
        value.validate()?;
        if self.registry_defaults.contains_key(&capability) {
            return Err(CapabilityError::Duplicate);
        }
        self.registry_defaults.insert(capability, value);
        Ok(())
    }

    /// Resolves exact provider/model knowledge before provider defaults, then
    /// registry defaults. A missing value is never promoted to Supported.
    #[must_use]
    pub fn resolve(
        &self,
        provider: &str,
        model: &str,
        capability: Capability,
    ) -> CapabilityResolution {
        let value_and_source = self
            .model_entries
            .get(&CapabilityKey {
                provider: provider.to_owned(),
                model: Some(model.to_owned()),
                capability,
            })
            .map(|value| (value.clone(), CapabilitySource::ExactModel))
            .or_else(|| {
                self.provider_defaults
                    .get(&(provider.to_owned(), capability))
                    .cloned()
                    .map(|value| (value, CapabilitySource::ProviderDefault))
            })
            .or_else(|| {
                self.registry_defaults
                    .get(&capability)
                    .cloned()
                    .map(|value| (value, CapabilitySource::RegistryDefault))
            })
            .unwrap_or((CapabilityValue::Unknown, CapabilitySource::Unknown));
        CapabilityResolution {
            schema: CAPABILITY_SCHEMA_V1.to_owned(),
            capability,
            value: value_and_source.0,
            source: value_and_source.1,
            precedence: value_and_source.1.precedence(),
            registry_version: self.version,
            registry_digest: self.digest(),
        }
    }

    /// Resolves a semantic forced-tool request without leaking provider
    /// branches into callers. Unknown and explicitly unsupported capabilities
    /// use a prompt-level fallback; hosts can refuse that fallback when a
    /// native tool-choice guarantee is required by policy.
    #[must_use]
    pub fn tool_choice_plan(&self, provider: &str, model: &str, required: bool) -> ToolChoicePlan {
        if !required {
            return ToolChoicePlan::NotRequested;
        }
        let resolution = self.resolve(provider, model, Capability::ToolChoice);
        match resolution.value {
            CapabilityValue::Supported | CapabilityValue::Dialect { .. } => {
                ToolChoicePlan::Native { resolution }
            }
            CapabilityValue::Unsupported => ToolChoicePlan::PromptFallback { resolution },
            CapabilityValue::Unknown | CapabilityValue::Limit { .. } => {
                ToolChoicePlan::PromptFallback { resolution }
            }
        }
    }

    #[must_use]
    pub fn digest(&self) -> String {
        let material = serde_json::json!({
            "schema": self.schema,
            "version": self.version,
            "entries": self.entries(),
        });
        let bytes = serde_json::to_vec(&material).expect("capability registry serializes");
        let mut hasher = Sha256::new();
        hasher.update(bytes);
        format!("{:x}", hasher.finalize())
    }

    #[must_use]
    pub fn entries(&self) -> Vec<CapabilityEntry> {
        let mut entries = self
            .model_entries
            .iter()
            .map(|(key, value)| CapabilityEntry {
                key: key.clone(),
                value: value.clone(),
            })
            .collect::<Vec<_>>();
        entries.extend(
            self.provider_defaults
                .iter()
                .map(|((provider, capability), value)| CapabilityEntry {
                    key: CapabilityKey {
                        provider: provider.clone(),
                        model: None,
                        capability: *capability,
                    },
                    value: value.clone(),
                }),
        );
        entries.extend(
            self.registry_defaults
                .iter()
                .map(|(capability, value)| CapabilityEntry {
                    key: CapabilityKey {
                        provider: "*".into(),
                        model: None,
                        capability: *capability,
                    },
                    value: value.clone(),
                }),
        );
        entries
    }
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(tag = "plan", rename_all = "snake_case")]
pub enum ToolChoicePlan {
    NotRequested,
    Native { resolution: CapabilityResolution },
    PromptFallback { resolution: CapabilityResolution },
}

#[derive(Clone, Debug, Eq, PartialEq, thiserror::Error)]
pub enum CapabilityError {
    #[error("{field} is empty, oversized, or contains whitespace/control characters")]
    InvalidToken { field: &'static str },
    #[error("capability registry version must be non-zero")]
    InvalidVersion,
    #[error("capability entry already exists at the same precedence")]
    Duplicate,
    #[error("capability registry schema is invalid")]
    InvalidSchema,
    #[error("capability limit or dialect value is invalid")]
    InvalidValue,
}

fn validate_token(field: &'static str, value: String) -> Result<String, CapabilityError> {
    if value.is_empty()
        || value.len() > 256
        || value.chars().any(char::is_whitespace)
        || value.chars().any(char::is_control)
    {
        return Err(CapabilityError::InvalidToken { field });
    }
    Ok(value)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exact_model_precedes_provider_and_registry_defaults() {
        let mut registry = ProviderCapabilityRegistry::new(7).unwrap();
        registry
            .register_default(Capability::ToolChoice, CapabilityValue::Unsupported)
            .unwrap();
        registry
            .register_provider("openai", Capability::ToolChoice, CapabilityValue::Supported)
            .unwrap();
        registry
            .register_model(
                "openai",
                "gpt-test",
                Capability::ToolChoice,
                CapabilityValue::Unsupported,
            )
            .unwrap();
        let exact = registry.resolve("openai", "gpt-test", Capability::ToolChoice);
        assert_eq!(exact.source, CapabilitySource::ExactModel);
        assert_eq!(exact.value, CapabilityValue::Unsupported);
        let provider = registry.resolve("openai", "other", Capability::ToolChoice);
        assert_eq!(provider.source, CapabilitySource::ProviderDefault);
        let fallback = registry.resolve("unknown", "model", Capability::ToolChoice);
        assert_eq!(fallback.source, CapabilitySource::RegistryDefault);
    }

    #[test]
    fn unknown_is_explicit_and_forced_tool_has_auditable_fallback() {
        let registry = ProviderCapabilityRegistry::new(1).unwrap();
        let plan = registry.tool_choice_plan("local", "new-model", true);
        let ToolChoicePlan::PromptFallback { resolution } = plan else {
            panic!("unknown compatibility must not claim native support");
        };
        assert!(resolution.is_unknown());
        assert_eq!(resolution.precedence, 0);
    }

    #[test]
    fn duplicate_registration_does_not_replace_the_existing_value() {
        let mut registry = ProviderCapabilityRegistry::new(1).unwrap();
        registry
            .register_provider("openai", Capability::Streaming, CapabilityValue::Supported)
            .unwrap();
        assert_eq!(
            registry.register_provider(
                "openai",
                Capability::Streaming,
                CapabilityValue::Unsupported
            ),
            Err(CapabilityError::Duplicate)
        );
        assert_eq!(
            registry
                .resolve("openai", "model", Capability::Streaming)
                .value,
            CapabilityValue::Supported
        );
    }

    #[test]
    fn invalid_capability_values_are_refused_before_registration() {
        let mut registry = ProviderCapabilityRegistry::new(1).unwrap();
        assert_eq!(
            registry.register_default(
                Capability::TokenCounting,
                CapabilityValue::Limit { maximum: 0 }
            ),
            Err(CapabilityError::InvalidValue)
        );
        assert!(registry.entries().is_empty());
        assert!(registry.validate().is_ok());
    }
}
