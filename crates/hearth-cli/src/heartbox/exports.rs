//! Checksum-retained review downloads followed by local journaled export.
use super::api;
use super::export_journal::{self, MAX_BYTES, Request};
use super::review_api;
use crate::Result;
use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::path::Path;

pub async fn call(name: &str, args: &Value) -> Result<Option<Value>> {
    if name == "heartbox_undo_export" {
        api::fields(args, &["id"])?;
        let id = api::id(args, "id")?;
        return local(move || export_journal::undo(&id)).await.map(Some);
    }
    if name != "heartbox_export" {
        return Ok(None);
    }
    api::fields(
        args,
        &[
            "session_id",
            "review_id",
            "id",
            "output",
            "path",
            "side",
            "replace",
        ],
    )?;
    let path = args
        .get("path")
        .map(|_| api::text(args, "path").map(str::to_owned))
        .transpose()?;
    let side = args
        .get("side")
        .map(|_| api::text(args, "side").map(str::to_owned))
        .transpose()?
        .or_else(|| path.as_ref().map(|_| "after".to_owned()));
    match (&path, &side) {
        (Some(path), Some(side)) if matches!(side.as_str(), "before" | "after") => {
            review_api::selected_path(path)?
        }
        (None, None) => {}
        _ => return Err("side requires a file path and must be before or after".into()),
    }
    let replace = match args.get("replace") {
        Some(v) => v.as_bool().ok_or("replace must be boolean")?,
        None => false,
    };
    let output = export_journal::normalize_output(Path::new(api::text(args, "output")?))?;
    let request = Request {
        id: api::id(args, "id")?,
        session_id: api::id(args, "session_id")?,
        review_id: api::id(args, "review_id")?,
        path,
        side,
        output,
        replace,
    };
    let retry = request.clone();
    if let Some(reply) = local(move || export_journal::resume(&retry)).await? {
        return Ok(Some(reply));
    }
    let preflight = request.clone();
    local(move || export_journal::preflight(&preflight)).await?;
    let metadata = api::remote(
        "heartbox_review_status",
        &json!({"session_id":request.session_id,"review_id":request.review_id}),
    )
    .await?;
    if metadata["id"] != request.review_id || metadata["session_id"] != request.session_id {
        return Err("review metadata identity mismatch".into());
    }
    let mut fields = json!({"session_id":request.session_id,"review_id":request.review_id});
    let (tool, sha, total, mode) = if let (Some(path), Some(side)) = (&request.path, &request.side)
    {
        let entry = metadata["files"]
            .as_array()
            .ok_or("review metadata lacks files")?
            .iter()
            .find(|f| f["path"] == *path)
            .ok_or("path is not selected in this review")?;
        let image = entry
            .get(side)
            .filter(|v| !v.is_null())
            .ok_or("selected file image is absent on that side")?;
        let mode = image["mode"].as_u64().ok_or("file metadata lacks mode")?;
        if !matches!(mode, 33188 | 33261) {
            return Err("file metadata has unsupported Git mode".into());
        }
        fields["path"] = json!(path);
        fields["side"] = json!(side);
        (
            "heartbox_review_file",
            api::text(image, "sha256")?.to_owned(),
            image["bytes"].as_u64().ok_or("file metadata lacks bytes")?,
            mode as u32 & 0o777,
        )
    } else {
        (
            "heartbox_review_content",
            api::text(&metadata, "sha256")?.to_owned(),
            metadata["total_bytes"]
                .as_u64()
                .ok_or("review metadata lacks total_bytes")?,
            0o600,
        )
    };
    let max = if request.path.is_some() {
        api::MAX_FILE_BYTES
    } else {
        MAX_BYTES
    };
    if total > max as u64
        || sha.len() != 64
        || !sha
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
    {
        return Err("review download metadata exceeds bounds or has invalid SHA256".into());
    }
    let bytes = download(tool, fields, total, &sha).await?;
    local(move || export_journal::commit(request, bytes, mode))
        .await
        .map(Some)
}

async fn local<T: Send + 'static>(work: impl FnOnce() -> Result<T> + Send + 'static) -> Result<T> {
    tokio::task::spawn_blocking(work)
        .await
        .map_err(|e| format!("local export worker: {e}"))?
}
async fn download(tool: &str, mut fields: Value, total: u64, sha: &str) -> Result<Vec<u8>> {
    let mut bytes = Vec::with_capacity(total as usize);
    loop {
        let offset = bytes.len() as u64;
        fields["offset"] = json!(offset);
        fields["limit"] = json!(api::CHUNK_BYTES);
        let reply = api::remote(tool, &fields).await?;
        if reply["total_bytes"] != total || reply["sha256"] != sha {
            return Err("review chunk identity changed during export".into());
        }
        if reply.get("offset").is_some_and(|v| *v != offset) {
            return Err("review chunk offset is invalid".into());
        }
        let encoded = api::text(&reply, "data_base64")?;
        if encoded.len() > (api::CHUNK_BYTES as usize).div_ceil(3) * 4 {
            return Err("review chunk exceeds requested bound".into());
        }
        let chunk = STANDARD
            .decode(encoded)
            .map_err(|e| format!("review chunk base64: {e}"))?;
        let next = reply["next_offset"]
            .as_u64()
            .ok_or("review chunk lacks next_offset")?;
        if chunk.len() > api::CHUNK_BYTES as usize
            || offset.checked_add(chunk.len() as u64) != Some(next)
            || next > total
            || (next == offset && next != total)
        {
            return Err("review chunk offsets or size are invalid".into());
        }
        bytes.extend_from_slice(&chunk);
        if next == total {
            break;
        }
    }
    if format!("{:x}", Sha256::digest(&bytes)) != sha {
        return Err("review SHA256 mismatch; output was not written".into());
    }
    Ok(bytes)
}
