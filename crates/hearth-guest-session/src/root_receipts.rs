//! Explicit root identity and retained, authenticated lifecycle evidence.
use crate::rootfs;
use crate::*;
use ed25519_dalek::SigningKey;
use std::io::Read;
use std::os::unix::fs::MetadataExt;
use std::path::Path;
use std::sync::Arc;
use uuid::Uuid;
pub(crate) fn boot_id() -> LaunchResult<Uuid> {
    let mut bytes = Vec::new();
    std::fs::File::open("/proc/sys/kernel/random/boot_id")?
        .take(129)
        .read_to_end(&mut bytes)?;
    if bytes.len() > 128 {
        return Err(LaunchError::Invalid("kernel boot identity"));
    }
    std::str::from_utf8(&bytes)
        .ok()
        .and_then(|s| Uuid::parse_str(s.trim()).ok())
        .filter(|b| !b.is_nil())
        .ok_or(LaunchError::Invalid("kernel boot identity"))
}
pub(crate) struct RootAttestor {
    machine: Uuid,
    boot: Uuid,
    key: Arc<SigningKey>,
}
pub(crate) struct BoundRootAttestor {
    attestor: RootAttestor,
    binding: LaunchBinding,
}
impl RootAttestor {
    pub(crate) fn open(path: &Path, machine: Uuid, issuer: &[u8]) -> LaunchResult<Self> {
        rootfs::require_root()?;
        let mut file = rootfs::root_file(path)?;
        let metadata = file.metadata()?;
        if metadata.mode() & 0o077 != 0 || metadata.nlink() != 1 || metadata.len() != 32 {
            return Err(LaunchError::Invalid(
                "private distinct root receipt seed required",
            ));
        }
        let mut seed = [0u8; 32];
        file.read_exact(&mut seed)?;
        let key = SigningKey::from_bytes(&seed);
        seed.fill(0);
        if key.verifying_key().to_bytes().as_slice() == issuer {
            return Err(LaunchError::Invalid(
                "root observer key must differ from issuer",
            ));
        }
        Ok(Self {
            machine,
            boot: boot_id()?,
            key: Arc::new(key),
        })
    }
    fn bound(&self, binding: &LaunchBinding) -> LaunchResult<BoundRootAttestor> {
        if binding.machine != self.machine {
            return Err(Error::WrongMachine.into());
        }
        Ok(BoundRootAttestor {
            attestor: Self {
                machine: self.machine,
                boot: self.boot,
                key: self.key.clone(),
            },
            binding: binding.clone(),
        })
    }
    fn receipt(
        &self,
        binding: LaunchBinding,
        challenge: RootChallenge,
        payload: RootReceiptPayload,
    ) -> LaunchResult<SignedRootReceipt> {
        challenge.validate()?;
        let now = rootfs::now()?;
        if now < challenge.issued_at {
            return Err(Error::Future.into());
        }
        if now >= challenge.expires_at {
            return Err(Error::Expired.into());
        }
        if binding.machine != self.machine {
            return Err(Error::WrongMachine.into());
        }
        let handle = SessionHandle {
            thread: binding.thread,
            run: binding.run,
            epoch: binding.epoch,
        };
        Ok(SignedRootReceipt::sign(
            RootReceiptClaims {
                version: 1,
                machine: self.machine,
                boot_id: self.boot,
                binding,
                handle,
                challenge,
                issued_at: now,
                payload,
            },
            &self.key,
        )?)
    }
}
impl BoundRootAttestor {
    pub(crate) fn sign_gateway(
        &self,
        request: RootGatewayRequest,
        now: u64,
    ) -> LaunchResult<SignedRootReceipt> {
        let challenge = RootChallenge {
            nonce: format!("{}{}", Uuid::new_v4().simple(), Uuid::new_v4().simple()),
            issued_at: now,
            expires_at: now
                .checked_add(15)
                .ok_or(LaunchError::Invalid("gateway freshness overflow"))?,
        };
        self.attestor.receipt(
            self.binding.clone(),
            challenge,
            RootReceiptPayload::GatewayRequest { request },
        )
    }
}
impl RootService {
    pub(crate) fn validate_root_challenge(&self, challenge: &RootChallenge) -> LaunchResult<()> {
        self.attestor().ok_or(LaunchError::Unqualified(
            "explicit root receipt identity required",
        ))?;
        challenge.validate()?;
        let now = rootfs::now()?;
        if now < challenge.issued_at {
            return Err(Error::Future.into());
        }
        if now >= challenge.expires_at {
            return Err(Error::Expired.into());
        }
        Ok(())
    }
    /// Explicit distinct root key; legacy open never discovers ambient signing identity.
    pub async fn open_authenticated(config: &Path, receipt_key: &Path) -> LaunchResult<Self> {
        Self::open_inner(config, Some(receipt_key)).await
    }
    /// Signs recorded readiness for an active session owned by `peer_uid`.
    ///
    /// Returns an error when the root identity is unavailable, the session is no
    /// longer active, readiness is missing, or the challenge is invalid or expired.
    pub async fn admission_receipt(
        &self,
        peer_uid: u32,
        handle: &SessionHandle,
        challenge: RootChallenge,
    ) -> LaunchResult<SignedRootReceipt> {
        let attestor = self.attestor().ok_or(LaunchError::Unqualified(
            "explicit root receipt identity required",
        ))?;
        let binding = self.active_binding(peer_uid, handle).await?;
        let record = self.lifecycle().lock().await.record(peer_uid, handle)?;
        if record.binding != binding || record.completed.is_some() {
            return Err(Error::NotActive.into());
        }
        let ready = record
            .ready
            .ok_or(LaunchError::Invalid("root readiness not recorded"))?;
        attestor.receipt(binding, challenge, RootReceiptPayload::Admission { ready })
    }
    /// Waits for recorded completion and signs the resulting stop report.
    ///
    /// Returns an error when the root identity or completion evidence is unavailable,
    /// the peer or handle is invalid, or the challenge is invalid or expired. The
    /// challenge must still be current when the report is signed.
    pub async fn stopped_receipt(
        &self,
        peer_uid: u32,
        handle: &SessionHandle,
        challenge: RootChallenge,
    ) -> LaunchResult<SignedRootReceipt> {
        let attestor = self.attestor().ok_or(LaunchError::Unqualified(
            "explicit root receipt identity required",
        ))?;
        challenge.validate()?;
        let report = self.wait_stopped(peer_uid, handle).await?;
        let record = self.lifecycle().lock().await.record(peer_uid, handle)?;
        if record.completed.is_none() {
            return Err(LaunchError::CleanupUncertain);
        }
        attestor.receipt(
            record.binding,
            challenge,
            RootReceiptPayload::Stopped { report },
        )
    }
    pub(crate) async fn gateway_attestor(
        &self,
        peer_uid: u32,
        handle: &SessionHandle,
    ) -> LaunchResult<BoundRootAttestor> {
        self.attestor()
            .ok_or(LaunchError::Unqualified(
                "explicit root receipt identity required",
            ))?
            .bound(&self.active_binding(peer_uid, handle).await?)
    }
}
