//! One-shot verification of root-signed lifecycle evidence over untrusted person stdio.
//! A local SSH exit or JSON assertion cannot construct a verified cleanup value.
use ed25519_dalek::VerifyingKey;
use hearth_guest_session::{
    BootstrapReady, ExitReport, LaunchBinding, RootChallenge, RootGatewayRequest,
    RootReceiptClaims, RootReceiptPayload, SignedRootReceipt,
};
use sha2::{Digest, Sha256};
use uuid::Uuid;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RootTransportError {
    Unqualified,
    Invalid,
    Signature,
    Mismatch,
    Expired,
}
impl std::fmt::Display for RootTransportError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{self:?}")
    }
}
impl std::error::Error for RootTransportError {}

/// Trust must come from explicit machine enrollment, never the relay response.
pub struct NativeTransportVerifier {
    machine: Uuid,
    boot: Uuid,
    key: [u8; 32],
}
/// Not Clone: a verification attempt consumes this fresh challenge.
pub struct PendingRootReceipt {
    verifier: NativeTransportVerifier,
    binding: LaunchBinding,
    challenge: RootChallenge,
}
impl NativeTransportVerifier {
    pub fn new(machine: Uuid, boot: Uuid, key: [u8; 32]) -> Result<Self, RootTransportError> {
        let public = VerifyingKey::from_bytes(&key).map_err(|_| RootTransportError::Invalid)?;
        if machine.is_nil() || boot.is_nil() || public.is_weak() {
            return Err(RootTransportError::Invalid);
        }
        Ok(Self { machine, boot, key })
    }
    /// Root-origin freshness; the ingress must atomically consume the returned nonce.
    pub fn verify_gateway_request(
        &self,
        bytes: &[u8],
        binding: &LaunchBinding,
        request: &RootGatewayRequest,
        now: u64,
    ) -> Result<VerifiedGatewayRequest, RootTransportError> {
        let signed =
            SignedRootReceipt::from_json(bytes).map_err(|_| RootTransportError::Invalid)?;
        let public =
            VerifyingKey::from_bytes(&self.key).map_err(|_| RootTransportError::Invalid)?;
        signed
            .verify_signature(&public)
            .map_err(|_| RootTransportError::Signature)?;
        let claims = signed.claims;
        if claims.machine != self.machine
            || claims.boot_id != self.boot
            || &claims.binding != binding
        {
            return Err(RootTransportError::Mismatch);
        }
        if now < claims.challenge.issued_at
            || now >= claims.challenge.expires_at
            || claims.issued_at > now
        {
            return Err(RootTransportError::Expired);
        }
        let RootReceiptPayload::GatewayRequest {
            request: signed_request,
        } = claims.payload
        else {
            return Err(RootTransportError::Mismatch);
        };
        if &signed_request != request {
            return Err(RootTransportError::Mismatch);
        }
        Ok(VerifiedGatewayRequest {
            binding: claims.binding,
            boot: claims.boot_id,
            key_digest: format!("{:x}", Sha256::digest(self.key)),
            request: signed_request,
            challenge: claims.challenge,
            digest: format!("{:x}", Sha256::digest(bytes)),
            bytes: bytes.to_vec(),
        })
    }
    pub fn challenge(
        &self,
        binding: LaunchBinding,
        now: u64,
    ) -> Result<PendingRootReceipt, RootTransportError> {
        if binding.machine != self.machine {
            return Err(RootTransportError::Mismatch);
        }
        Ok(PendingRootReceipt {
            verifier: Self {
                machine: self.machine,
                boot: self.boot,
                key: self.key,
            },
            binding,
            challenge: RootChallenge {
                nonce: format!("{}{}", Uuid::new_v4().simple(), Uuid::new_v4().simple()),
                issued_at: now,
                expires_at: now.checked_add(30).ok_or(RootTransportError::Invalid)?,
            },
        })
    }
}
impl PendingRootReceipt {
    pub fn challenge(&self) -> &RootChallenge {
        &self.challenge
    }
    fn verify(
        self,
        bytes: &[u8],
        now: u64,
    ) -> Result<(RootReceiptClaims, String), RootTransportError> {
        if now < self.challenge.issued_at || now >= self.challenge.expires_at {
            return Err(RootTransportError::Expired);
        }
        let signed =
            SignedRootReceipt::from_json(bytes).map_err(|_| RootTransportError::Invalid)?;
        let key = VerifyingKey::from_bytes(&self.verifier.key)
            .map_err(|_| RootTransportError::Invalid)?;
        signed
            .verify_signature(&key)
            .map_err(|_| RootTransportError::Signature)?;
        let claims = signed.claims;
        if claims.machine != self.verifier.machine
            || claims.boot_id != self.verifier.boot
            || claims.binding != self.binding
            || claims.challenge != self.challenge
        {
            return Err(RootTransportError::Mismatch);
        }
        if claims.issued_at > now {
            return Err(RootTransportError::Expired);
        }
        Ok((claims, format!("{:x}", Sha256::digest(self.verifier.key))))
    }
    pub fn verify_admission(
        self,
        bytes: &[u8],
        now: u64,
    ) -> Result<VerifiedAdmission, RootTransportError> {
        let (claims, key_digest) = self.verify(bytes, now)?;
        let RootReceiptPayload::Admission { ready } = claims.payload else {
            return Err(RootTransportError::Mismatch);
        };
        Ok(VerifiedAdmission {
            binding: claims.binding,
            boot: claims.boot_id,
            ready,
            key_digest,
            digest: format!("{:x}", Sha256::digest(bytes)),
            bytes: bytes.to_vec(),
        })
    }
    pub fn verify_cleanup(
        self,
        bytes: &[u8],
        now: u64,
    ) -> Result<VerifiedCleanup, RootTransportError> {
        let (claims, key_digest) = self.verify(bytes, now)?;
        let RootReceiptPayload::Stopped { report } = claims.payload else {
            return Err(RootTransportError::Mismatch);
        };
        Ok(VerifiedCleanup {
            binding: claims.binding,
            boot: claims.boot_id,
            report,
            key_digest,
            digest: format!("{:x}", Sha256::digest(bytes)),
            bytes: bytes.to_vec(),
        })
    }
}
/// Can only be created by successful challenge-bound root signature verification.
/// Deliberately has no Deserialize or public JSON/boolean constructor.
#[derive(Debug)]
pub struct VerifiedCleanup {
    binding: LaunchBinding,
    boot: Uuid,
    report: ExitReport,
    key_digest: String,
    digest: String,
    bytes: Vec<u8>,
}
impl VerifiedCleanup {
    pub fn binding(&self) -> &LaunchBinding {
        &self.binding
    }
    pub fn machine_boot_id(&self) -> Uuid {
        self.boot
    }
    pub fn report(&self) -> &ExitReport {
        &self.report
    }
    pub fn signing_key_sha256(&self) -> &str {
        &self.key_digest
    }
    pub fn receipt_digest(&self) -> &str {
        &self.digest
    }
    pub fn receipt_bytes(&self) -> &[u8] {
        &self.bytes
    }
}
#[derive(Debug)]
pub struct VerifiedAdmission {
    binding: LaunchBinding,
    boot: Uuid,
    ready: BootstrapReady,
    key_digest: String,
    digest: String,
    bytes: Vec<u8>,
}
impl VerifiedAdmission {
    pub fn binding(&self) -> &LaunchBinding {
        &self.binding
    }
    pub fn machine_boot_id(&self) -> Uuid {
        self.boot
    }
    pub fn ready(&self) -> &BootstrapReady {
        &self.ready
    }
    pub fn signing_key_sha256(&self) -> &str {
        &self.key_digest
    }
    pub fn receipt_digest(&self) -> &str {
        &self.digest
    }
    pub fn receipt_bytes(&self) -> &[u8] {
        &self.bytes
    }
}

#[derive(Debug)]
pub struct VerifiedGatewayRequest {
    binding: LaunchBinding,
    boot: Uuid,
    key_digest: String,
    request: RootGatewayRequest,
    challenge: RootChallenge,
    digest: String,
    bytes: Vec<u8>,
}
impl VerifiedGatewayRequest {
    pub fn binding(&self) -> &LaunchBinding {
        &self.binding
    }
    pub fn machine_boot_id(&self) -> Uuid {
        self.boot
    }
    pub fn signing_key_sha256(&self) -> &str {
        &self.key_digest
    }
    pub fn request(&self) -> &RootGatewayRequest {
        &self.request
    }
    pub fn challenge(&self) -> &RootChallenge {
        &self.challenge
    }
    pub fn receipt_digest(&self) -> &str {
        &self.digest
    }
    pub fn receipt_bytes(&self) -> &[u8] {
        &self.bytes
    }
}
