//! Root-origin lifecycle evidence. These wire types grant no execution authority.
use crate::{CleanupReport, Error, LaunchBinding, SessionHandle, Status};
use ed25519_dalek::{Signer, SigningKey, VerifyingKey};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

pub const ROOT_RECEIPT_MAX_BYTES: usize = 16 * 1024;
/// Reconstructed by the fixed transport; all other accepted fields are signed end-to-end.
pub const ROOT_GATEWAY_TRANSPORT_HEADERS: &[&str] =
    &["host", "content-length", "connection", "keep-alive"];
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BootstrapReady {
    pub handle: SessionHandle,
    pub workspace_device: u64,
    pub workspace_inode: u64,
    pub payload_pid: u32,
    #[serde(default)]
    pub payload_start_time: String,
    pub gateway_url: String,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ExitReport {
    pub handle: SessionHandle,
    pub unit: String,
    pub status: Status,
    pub local_exit: Option<i32>,
    pub stderr_bytes: u64,
    pub cleanup: CleanupReport,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RootChallenge {
    pub nonce: String,
    pub issued_at: u64,
    pub expires_at: u64,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum RootReceiptPayload {
    GatewayRequest { request: RootGatewayRequest },
    Admission { ready: BootstrapReady },
    Stopped { report: ExitReport },
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RootGatewayRequest {
    pub method: String,
    pub path: String,
    pub body_sha256: String,
    /// Domain-separated digest of both credential header names and their exact values.
    pub authorization_sha256: String,
    pub headers_sha256: String,
    pub content_type: Option<String>,
    pub content_encoding: Option<String>,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RootReceiptClaims {
    pub version: u32,
    pub machine: Uuid,
    pub boot_id: Uuid,
    pub binding: LaunchBinding,
    pub handle: SessionHandle,
    pub challenge: RootChallenge,
    pub issued_at: u64,
    pub payload: RootReceiptPayload,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SignedRootReceipt {
    pub claims: RootReceiptClaims,
    pub signature: String,
}
const ROOT_RECEIPT_DOMAIN: &[u8] = b"hearth.guest-session.root-receipt.v1\0";
impl RootChallenge {
    pub(crate) fn validate(&self) -> Result<(), Error> {
        if self.nonce.len() != 64
            || !self
                .nonce
                .bytes()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
            || self.issued_at >= self.expires_at
            || self.expires_at - self.issued_at > 30
        {
            return Err(Error::Invalid("fresh bounded root challenge required"));
        }
        Ok(())
    }
}
impl RootGatewayRequest {
    /// Shared parsed-HTTP observation seam; no network, identity or trust is inferred here.
    pub fn from_http(
        method: &str,
        path: &str,
        headers: &[(String, Vec<u8>)],
        body: &[u8],
    ) -> Result<Self, Error> {
        crate::http_metadata::observe(method, path, headers, body)
    }
    pub(crate) fn validate(&self) -> Result<(), Error> {
        fn digest(value: &str) -> bool {
            value.len() == 64
                && value
                    .bytes()
                    .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
        }
        fn field(value: &Option<String>) -> bool {
            value
                .as_ref()
                .is_none_or(|s| s.len() <= 512 && s.bytes().all(|b| (32..=126).contains(&b)))
        }
        if self.method.is_empty()
            || self.method.len() > 16
            || !self.method.bytes().all(|b| b.is_ascii_uppercase())
            || !self.path.starts_with('/')
            || self.path.starts_with("//")
            || self.path.len() > 2048
            || !self
                .path
                .bytes()
                .all(|b| (33..=126).contains(&b) && b != b'#')
            || !digest(&self.body_sha256)
            || !digest(&self.authorization_sha256)
            || !digest(&self.headers_sha256)
            || !field(&self.content_type)
            || !field(&self.content_encoding)
        {
            return Err(Error::Invalid(
                "bounded unambiguous HTTP request metadata required",
            ));
        }
        Ok(())
    }
}
impl RootReceiptClaims {
    fn validate(&self) -> Result<(), Error> {
        self.challenge.validate()?;
        let b = &self.binding;
        if self.version != 1
            || self.machine.is_nil()
            || self.boot_id.is_nil()
            || self.machine != b.machine
            || b.epoch == 0
            || [b.team, b.person, b.thread, b.run].iter().any(Uuid::is_nil)
            || self.handle.thread() != b.thread
            || self.handle.run() != b.run
            || self.handle.epoch() != b.epoch
            || self.issued_at < self.challenge.issued_at
            || self.issued_at >= self.challenge.expires_at
        {
            return Err(Error::Invalid("root receipt scope"));
        }
        match &self.payload {
            RootReceiptPayload::GatewayRequest { request } => {
                request.validate()?;
                if self.challenge.expires_at - self.challenge.issued_at > 15 {
                    return Err(Error::Invalid("short root gateway freshness required"));
                }
            }
            RootReceiptPayload::Admission { ready } => {
                let actor = ready.payload_start_time.parse::<u64>().ok();
                let port = ready
                    .gateway_url
                    .strip_prefix("http://127.0.0.1:")
                    .and_then(|v| v.parse::<u16>().ok());
                if ready.handle != self.handle
                    || ready.payload_pid <= 1
                    || actor.is_none_or(|n| n == 0)
                    || ready.payload_start_time.len() > 20
                    || !ready.payload_start_time.bytes().all(|b| b.is_ascii_digit())
                    || ready.workspace_inode == 0
                    || port.is_none_or(|p| p == 0)
                {
                    return Err(Error::Invalid("root admission actor"));
                }
            }
            RootReceiptPayload::Stopped { report } => {
                if report.handle != self.handle
                    || report.status != Status::Stopped
                    || !report.cleanup.cgroup_empty
                    || !report.cleanup.leader_reaped
                    || !report.cleanup.ipc_closed
                    || report.unit
                        != format!(
                            "hearth-provider-test-{}-e{}.service",
                            self.handle.run().simple(),
                            self.handle.epoch()
                        )
                {
                    return Err(Error::StopUnproven);
                }
            }
        }
        Ok(())
    }
}
impl SignedRootReceipt {
    /// Privileged signing primitive, not evidence that a root service observed these claims.
    pub fn sign(claims: RootReceiptClaims, key: &SigningKey) -> Result<Self, Error> {
        claims.validate()?;
        let signature = crate::lease::hex(
            &key.sign(&crate::lease::canonical(ROOT_RECEIPT_DOMAIN, &claims)?)
                .to_bytes(),
        );
        let signed = Self { claims, signature };
        if serde_json::to_vec(&signed)
            .map_err(|_| Error::Invalid("root receipt encode"))?
            .len()
            > ROOT_RECEIPT_MAX_BYTES
        {
            return Err(Error::Invalid("root receipt wire bound"));
        }
        Ok(signed)
    }
    pub fn from_json(bytes: &[u8]) -> Result<Self, Error> {
        if bytes.len() > ROOT_RECEIPT_MAX_BYTES {
            return Err(Error::Invalid("root receipt wire bound"));
        }
        serde_json::from_slice(bytes).map_err(|_| Error::Invalid("root receipt document"))
    }
    pub fn verify_signature(&self, key: &VerifyingKey) -> Result<(), Error> {
        self.claims.validate()?;
        let signature = crate::lease::decode_signature(&self.signature)?;
        key.verify_strict(
            &crate::lease::canonical(ROOT_RECEIPT_DOMAIN, &self.claims)?,
            &signature,
        )
        .map_err(|_| Error::Signature)
    }
}
