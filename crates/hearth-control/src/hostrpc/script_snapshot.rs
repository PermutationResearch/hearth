//! Bounded transport for immutable script snapshots on a Hearth host.
//! A caller must journal the returned reference before it can authorize a call.
use super::HostRpc;
use crate::{Error, Result, registry::Host};
use base64::{Engine, engine::general_purpose::STANDARD};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use uuid::Uuid;

const MAX_BYTES: usize = 8 * 1024 * 1024;
const CHUNK_BYTES: usize = 32 * 1024;
const READ_CHUNK_BYTES: usize = 1024 * 1024;

/// A host and immutable content identity suitable for a journal event.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SnapshotReference {
    pub host: Uuid,
    pub sha256: String,
    pub bytes: u64,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Chunk {
    data: String,
    eof: bool,
    bytes: u64,
}

fn valid_hash(hash: &str) -> bool {
    hash.len() == 64
        && hash
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
}

// These host operations are retryable even if the first response was lost:
// append verifies overlapping bytes and finish verifies the published digest.
async fn retry_publication<R: HostRpc>(rpc: &R, host: &Host, request: &Value) -> Result<Value> {
    match rpc.call(host, request).await {
        Err(Error::Host(_)) => rpc.call(host, request).await,
        result => result,
    }
}

/// Upload a snapshot and return its reference only after the host has verified
/// and synced it. Retrying an interrupted upload with the same bytes is safe.
pub async fn publish<R: HostRpc>(rpc: &R, host: &Host, bytes: &[u8]) -> Result<SnapshotReference> {
    if bytes.is_empty() || bytes.len() > MAX_BYTES {
        return Err(Error::Invalid(
            "script snapshot exceeds its size limit".into(),
        ));
    }
    let sha256 = format!("{:x}", Sha256::digest(bytes));
    let total = bytes.len() as u64;
    for (index, chunk) in bytes.chunks(CHUNK_BYTES).enumerate() {
        let offset = (index * CHUNK_BYTES) as u64;
        let response = retry_publication(rpc, host, &json!({"op":"script_snapshot_append", "sha256":sha256, "offset":offset, "data":STANDARD.encode(chunk)})).await?;
        let observed = response["bytes"]
            .as_u64()
            .ok_or_else(|| Error::Host("snapshot append has no byte count".into()))?;
        if observed < offset + chunk.len() as u64 || observed > total {
            return Err(Error::Host(
                "snapshot append returned an invalid byte count".into(),
            ));
        }
    }
    let response = retry_publication(
        rpc,
        host,
        &json!({"op":"script_snapshot_finish", "sha256":sha256}),
    )
    .await?;
    if response["bytes"].as_u64() != Some(total) {
        return Err(Error::Host(
            "snapshot publication returned a different byte count".into(),
        ));
    }
    Ok(SnapshotReference {
        host: host.id,
        sha256,
        bytes: total,
    })
}

/// Read exactly the journaled object from its host and verify its complete digest.
pub async fn load<R: HostRpc>(
    rpc: &R,
    host: &Host,
    reference: &SnapshotReference,
) -> Result<Vec<u8>> {
    if reference.host != host.id
        || !valid_hash(&reference.sha256)
        || reference.bytes == 0
        || reference.bytes > MAX_BYTES as u64
    {
        return Err(Error::Invalid("invalid script snapshot reference".into()));
    }
    let expected = reference.bytes as usize;
    let mut bytes = Vec::with_capacity(expected);
    let mut read_chunk = READ_CHUNK_BYTES;
    while bytes.len() < expected {
        let limit = read_chunk.min(expected - bytes.len());
        let response = match rpc.call(host, &json!({"op":"script_snapshot_read", "sha256":reference.sha256, "offset":bytes.len(), "limit":limit})).await {
            // Older hosts explicitly refuse reads above 32 KiB. Other errors
            // remain errors, rather than silently masking a failed read.
            Err(Error::Host(message)) if limit > CHUNK_BYTES && message == "invalid snapshot read limit" => {
                read_chunk = CHUNK_BYTES;
                continue;
            }
            result => result?,
        };
        let chunk: Chunk = serde_json::from_value(response)
            .map_err(|_| Error::Host("invalid snapshot read response".into()))?;
        if chunk.data.len() > limit.div_ceil(3) * 4 {
            return Err(Error::Host(
                "snapshot chunk exceeds its encoded limit".into(),
            ));
        }
        let decoded = STANDARD
            .decode(chunk.data)
            .map_err(|_| Error::Host("invalid snapshot chunk encoding".into()))?;
        if chunk.bytes != reference.bytes
            || decoded.is_empty()
            || decoded.len() > limit
            || chunk.eof != (bytes.len() + decoded.len() == expected)
        {
            return Err(Error::Host("inconsistent snapshot read response".into()));
        }
        bytes.extend_from_slice(&decoded);
    }
    if format!("{:x}", Sha256::digest(&bytes)) != reference.sha256 {
        return Err(Error::Host("script snapshot digest mismatch".into()));
    }
    Ok(bytes)
}
