//! Hearth-owned native composition. Operator trust is distinct from guest observations.
use super::*;
use crate::native_transport::NativeTransportVerifier;
use hearth_provider_registry::{NativeInstallation, ProviderRegistry};
use std::collections::BTreeMap;
mod gateway;
mod observations;
mod prompt;
mod runner;
mod transport;
pub use gateway::{NativeGatewayFactory, NativeGatewaySession, validate_gateway_scope};

/// Exact machine incarnation enrolled by an operator. Never deserialized from a
/// thread, repository, ACP update, relay response or gateway request.
#[derive(Clone)]
pub struct NativeMachineTrust {
    machine: Uuid,
    boot: Uuid,
    key: [u8; 32],
}
impl NativeMachineTrust {
    pub fn new(machine: Uuid, boot: Uuid, key: [u8; 32]) -> Result<Self> {
        NativeTransportVerifier::new(machine, boot, key)
            .map_err(|_| Error::Invalid("invalid enrolled native machine trust".into()))?;
        Ok(Self { machine, boot, key })
    }
    pub fn machine(&self) -> Uuid {
        self.machine
    }
    pub fn boot(&self) -> Uuid {
        self.boot
    }
    pub fn key_sha256(&self) -> String {
        format!("{:x}", Sha256::digest(self.key))
    }
    pub(crate) fn verifier(&self) -> Result<NativeTransportVerifier> {
        NativeTransportVerifier::new(self.machine, self.boot, self.key)
            .map_err(|_| Error::Invalid("invalid enrolled native machine trust".into()))
    }
}

/// Immutable installation/trust set; constructing it does not enable dispatch.
#[derive(Clone)]
pub struct NativeRuntime {
    registry: ProviderRegistry,
    machines: BTreeMap<Uuid, NativeMachineTrust>,
    services: Option<Arc<NativeServices>>,
}
impl NativeRuntime {
    pub fn new(
        installations: Vec<NativeInstallation>,
        machines: Vec<NativeMachineTrust>,
    ) -> Result<Self> {
        if installations.is_empty()
            || installations.len() > 2
            || machines.is_empty()
            || machines.len() > 1024
        {
            return Err(Error::Invalid(
                "native composition requires bounded explicit installations and enrolled machines"
                    .into(),
            ));
        }
        let registry = ProviderRegistry::with_native_installations(installations)
            .map_err(|_| Error::Invalid("invalid immutable native installation".into()))?;
        let mut enrolled = BTreeMap::new();
        for trust in machines {
            if enrolled.insert(trust.machine, trust).is_some() {
                return Err(Error::Invalid("duplicate native machine enrollment".into()));
            }
        }
        Ok(Self {
            registry,
            machines: enrolled,
            services: None,
        })
    }
    /// Explicit operator composition. No key, transport or executable discovery.
    pub fn with_services(
        mut self,
        issuer: ed25519_dalek::SigningKey,
        gateway: Arc<dyn NativeGatewayFactory>,
    ) -> Result<Self> {
        if self
            .machines
            .values()
            .any(|trust| trust.key == issuer.verifying_key().to_bytes())
        {
            return Err(Error::Invalid(
                "root receipt and control lease signing keys must be separate".into(),
            ));
        }
        self.services = Some(Arc::new(NativeServices { issuer, gateway }));
        Ok(self)
    }
    pub fn is_composed(&self) -> bool {
        self.services.is_some()
    }
    pub fn registry(&self) -> &ProviderRegistry {
        &self.registry
    }
    pub fn machine(&self, machine: Uuid) -> Result<&NativeMachineTrust> {
        self.machines.get(&machine).ok_or_else(|| {
            Error::Denied("native machine has no explicit root receipt trust".into())
        })
    }
}

struct NativeServices {
    issuer: ed25519_dalek::SigningKey,
    gateway: Arc<dyn NativeGatewayFactory>,
}
