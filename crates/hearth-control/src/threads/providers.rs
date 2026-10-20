//! Closed runtime selection. Availability never confers machine authority.
use super::*;
use hearth_provider_registry::{
    Architecture, Capability, CapabilitySet, ModelApi, ModelRoute, OperatingSystem, Platform,
    PolicySnapshot, ProviderBinding, ProviderId, SelectionRequest,
};

impl Threads {
    pub(super) async fn check_provider_selection(
        &self,
        provider: Option<&str>,
        model: Option<&str>,
        machine: Uuid,
    ) -> Result<()> {
        let client = self.inner.pool.get().await?;
        let arch: String = client
            .query_one(
                "SELECT h.arch FROM machines m JOIN hosts h ON h.id = m.host_id WHERE m.id = $1",
                &[&machine],
            )
            .await?
            .get(0);
        self.select_provider(provider, model, platform(Some(&arch)), Some(machine))?;
        Ok(())
    }

    pub(super) fn select_provider(
        &self,
        provider: Option<&str>,
        model: Option<&str>,
        platform: Platform,
        machine: Option<Uuid>,
    ) -> Result<ProviderBinding> {
        let id = provider
            .map(str::parse::<ProviderId>)
            .transpose()
            .map_err(|e| Error::Invalid(format!("provider: {e}")))?;
        let name = model
            .or_else(|| self.inner.models.default_name())
            .ok_or_else(|| Error::Invalid("no model is configured for threads".into()))?;
        let model = self
            .inner
            .models
            .get(name)
            .ok_or_else(|| Error::Invalid(format!("no model named {name}")))?;
        let api = match model.config.kind {
            crate::models::ModelKind::OpenaiCompatible => ModelApi::OpenaiChatCompletions,
            crate::models::ModelKind::OpenaiResponses => ModelApi::OpenaiResponses,
            crate::models::ModelKind::Anthropic => ModelApi::AnthropicMessages,
        };
        #[allow(unused_mut)]
        let mut negotiated = None;
        #[cfg(feature = "synthetic-provider")]
        if id == Some(ProviderId::Synthetic) && self.inner.synthetic.is_some() {
            negotiated = self
                .inner
                .providers
                .descriptor(ProviderId::Synthetic)
                .map(|d| d.qualified_capabilities().clone());
        }
        if let (
            Some(provider @ (ProviderId::Codex | ProviderId::ClaudeAgent)),
            Some(machine),
            Some(native),
        ) = (id, machine, self.inner.native.as_ref())
            && native.machine(machine).is_ok()
        {
            negotiated = native
                .registry()
                .descriptor(provider)
                .map(|descriptor| descriptor.qualified_capabilities().clone());
        }
        self.inner
            .providers
            .resolve(&SelectionRequest {
                provider: id,
                platform,
                route: ModelRoute {
                    id: name.into(),
                    api,
                    authorized: true,
                },
                // Machine CreateThread authorization has already admitted this person.
                // The closed registry contains no configurable executable entries.
                authorized_providers: self
                    .inner
                    .providers
                    .descriptors()
                    .iter()
                    .map(|d| d.id())
                    .collect(),
                negotiated,
                policy: PolicySnapshot::new("hearth-thread-policy-v1", CapabilitySet::all())
                    .map_err(|e| Error::Internal(format!("provider policy: {e}")))?,
                required: CapabilitySet::from([Capability::TextPrompt]),
            })
            .map_err(|e| Error::Invalid(format!("provider: {e}")))
    }

    pub async fn providers<R: HostRpc>(
        &self,
        control: &Control<R>,
        who: &Principal,
        team: &str,
        machine: &str,
    ) -> Result<Vec<Value>> {
        control
            .machine_for(who, team, machine, Action::ViewThread)
            .await?;
        Ok(self.inner.providers.descriptors().iter().map(|d| {
            json!({"id": d.id(), "display_name": d.display_name(),
                "availability": d.deployment(), "capabilities": d.qualified_capabilities(),
                "execution": d.execution(), "model_apis": d.model_apis(), "platforms": d.platforms(), "descriptor_digest": d.digest()})
        }).collect())
    }

    /// Recheck the stored identity before dispatch, including corruption and
    /// descriptor drift. A legacy binding can only ever select the built-in loop.
    pub(super) fn checked_binding(&self, thread: &Thread) -> Result<Option<ProviderBinding>> {
        if thread.provider == "builtin"
            && thread.provider_binding == json!({"version":0,"provider":"builtin","legacy":true})
        {
            return Ok(None);
        }
        let binding = ProviderBinding::decode(&thread.provider_binding.to_string())
            .map_err(|e| Error::Conflict(format!("provider binding is invalid: {e}")))?;
        if binding.provider().as_str() != thread.provider || binding.model_route() != thread.model {
            return Err(Error::Conflict(
                "provider binding does not match this thread".into(),
            ));
        }
        let descriptor = self
            .inner
            .providers
            .descriptor(binding.provider())
            .ok_or_else(|| Error::Conflict("provider is no longer registered".into()))?;
        if descriptor.digest() != binding.descriptor().digest() {
            return Err(Error::Conflict(
                "provider descriptor changed; start a new thread".into(),
            ));
        }
        Ok(Some(binding))
    }
}

pub(super) fn platform(arch: Option<&str>) -> Platform {
    let architecture = match arch {
        Some("x86_64" | "amd64") => Architecture::X86_64,
        Some("aarch64" | "arm64") => Architecture::Aarch64,
        _ if cfg!(target_arch = "x86_64") => Architecture::X86_64,
        _ => Architecture::Aarch64,
    };
    Platform {
        os: OperatingSystem::Linux,
        architecture,
    }
}
