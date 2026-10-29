//! Download a retained archive without overwriting a local file.
use super::api;
use crate::Result;
use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::fs::OpenOptions;
use std::io::Write;
use std::os::unix::fs::OpenOptionsExt;
use std::path::Path;

pub async fn download(session: &str, artifact: &str, path: &Path) -> Result<Value> {
    let mut file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(path)
        .map_err(|e| format!("{}: {e}; existing output is never replaced", path.display()))?;
    let result = transfer(session, artifact, &mut file).await;
    match result {
        Ok(mut result) => {
            result["output"] = json!(path);
            Ok(result)
        }
        Err(error) => Err(format!(
            "{error}; incomplete output retained at {}",
            path.display()
        )),
    }
}
async fn transfer(session: &str, artifact: &str, file: &mut std::fs::File) -> Result<Value> {
    let mut offset = 0_u64;
    let mut identity: Option<(u64, String)> = None;
    let mut hash = Sha256::new();
    loop {
        let reply = api::call(
            "heartbox_artifact",
            &json!({"session_id":session,
            "artifact_id":artifact,"offset":offset,"limit":api::CHUNK_BYTES}),
        )
        .await?;
        let total = reply["total_bytes"]
            .as_u64()
            .ok_or("artifact lacks total_bytes")?;
        let sha = api::text(&reply, "sha256")?.to_owned();
        if total > 2 * 1024 * 1024 {
            return Err("artifact exceeds the 2 MiB capture bound".into());
        }
        match &identity {
            Some(expected) if expected != &(total, sha.clone()) => {
                return Err("artifact identity changed during download".into());
            }
            None => identity = Some((total, sha.clone())),
            _ => {}
        }
        let bytes = STANDARD
            .decode(api::text(&reply, "data_base64")?)
            .map_err(|e| format!("artifact base64: {e}"))?;
        let next = reply["next_offset"]
            .as_u64()
            .ok_or("artifact lacks next_offset")?;
        if bytes.len() > api::CHUNK_BYTES as usize
            || next > total
            || offset.checked_add(bytes.len() as u64) != Some(next)
            || (next == offset && next != total)
        {
            return Err("artifact chunk offsets or size are invalid".into());
        }
        file.write_all(&bytes)
            .map_err(|e| format!("write artifact: {e}"))?;
        hash.update(&bytes);
        offset = next;
        if offset == total {
            let actual = format!("{:x}", hash.finalize());
            if actual != sha {
                return Err("artifact SHA256 mismatch".into());
            }
            file.flush().map_err(|e| format!("flush artifact: {e}"))?;
            return Ok(json!({"artifact_id":artifact,"bytes":offset,"sha256":actual}));
        }
    }
}
