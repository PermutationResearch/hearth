//! One authenticated HTTP mapping for CLI and MCP calls.
use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use reqwest::Method;
use serde_json::{Value, json};
use uuid::Uuid;

use crate::Result;
use crate::session::Session;

pub const MAX_SEED_BYTES: usize = 64 * 1024 * 1024;
pub const CHUNK_BYTES: u64 = 65_536;
pub const MAX_FILE_BYTES: usize = 1024 * 1024;

pub async fn call(name: &str, args: &Value) -> Result<Value> {
    if let Some(result) = super::exports::call(name, args).await? {
        return Ok(result);
    }
    let local = if name == "heartbox_create" && args.get("repo").is_some() {
        Some(local_seed(args).await?)
    } else {
        None
    };
    remote(name, local.as_ref().unwrap_or(args)).await
}

pub(super) async fn remote(name: &str, args: &Value) -> Result<Value> {
    let (method, path, body) = request(name, args)?;
    Session::load()?.request(method, &path, body).await
}

async fn local_seed(args: &Value) -> Result<Value> {
    if args.get("seed_head").is_some() || args.get("bundle_base64").is_some() {
        return Err(
            "create accepts either local repo or seed_head plus bundle_base64, not both".into(),
        );
    }
    fields(args, &["id", "team", "repo"])?;
    let id = id(args, "id")?;
    let team = text(args, "team")?;
    let repo = text(args, "repo")?;
    if repo.is_empty() {
        return Err("repo must be a nonempty local repository path".into());
    }
    let (seed, bundle) = super::bundle::committed_head(std::path::PathBuf::from(repo)).await?;
    Ok(json!({"id":id,"team":team,"seed_head":seed,"bundle_base64":bundle}))
}

fn request(name: &str, args: &Value) -> Result<(Method, String, Option<Value>)> {
    if !args.is_object() {
        return Err("tool arguments must be an object".into());
    }
    if name == "heartbox_list" {
        fields(args, &[])?;
        return Ok((Method::GET, "/api/v1/heartboxes".into(), None));
    }
    if name == "heartbox_create" {
        fields(args, &["id", "team", "seed_head", "bundle_base64"])?;
        let id = id(args, "id")?;
        let team = text(args, "team")?;
        if team.is_empty() || !team.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-') {
            return Err("team must be a nonempty team slug".into());
        }
        let head = text(args, "seed_head")?;
        if !matches!(head.len(), 40 | 64) || !head.bytes().all(|b| b.is_ascii_hexdigit()) {
            return Err("seed_head must be a complete 40- or 64-character commit hash".into());
        }
        let encoded = text(args, "bundle_base64")?;
        if encoded.len() > MAX_SEED_BYTES.div_ceil(3) * 4 {
            return Err("committed Git bundle exceeds 64 MiB".into());
        }
        let bundle = STANDARD
            .decode(encoded)
            .map_err(|e| format!("bundle_base64: {e}"))?;
        if bundle.is_empty() || bundle.len() > MAX_SEED_BYTES {
            return Err("committed Git bundle must contain 1 byte through 64 MiB".into());
        }
        return Ok((
            Method::POST,
            "/api/v1/heartboxes".into(),
            Some(json!({"id":id,"team":team,"seed_head":head,"bundle_base64":encoded})),
        ));
    }
    if let Some(request) = super::review_api::request(name, args)? {
        return Ok(request);
    }
    let session = id(args, "session_id")?;
    let base = format!("/api/v1/heartboxes/{session}");
    let (method, path, body) = match name {
        "heartbox_exec" => {
            fields(args, &["session_id", "id", "argv", "timeout_secs"])?;
            let operation = id(args, "id")?;
            let argv = args
                .get("argv")
                .and_then(Value::as_array)
                .filter(|v| !v.is_empty())
                .ok_or("argv must be a nonempty array of strings")?;
            if argv
                .iter()
                .any(|v| v.as_str().is_none_or(|s| s.contains('\0')))
            {
                return Err("argv must contain strings without NUL".into());
            }
            let mut body = json!({"id":operation,"argv":argv});
            if args.get("timeout_secs").is_some() {
                body["timeout_secs"] = json!(number(args, "timeout_secs", 300, 1, 3600)?);
            }
            (Method::POST, format!("{base}/exec"), Some(body))
        }
        "heartbox_read_file" | "heartbox_write_file" => {
            let allowed: &[&str] = if name == "heartbox_write_file" {
                &["session_id", "id", "path", "content_base64"]
            } else {
                &["session_id", "id", "path"]
            };
            fields(args, allowed)?;
            let operation = id(args, "id")?;
            let path = text(args, "path")?;
            relative_path(path)?;
            let mut body = json!({"id":operation,"path":path});
            let suffix = if name == "heartbox_write_file" {
                let content = text(args, "content_base64")?;
                if content.len() > MAX_FILE_BYTES.div_ceil(3) * 4 {
                    return Err("file content exceeds the 1 MiB limit".into());
                }
                let bytes = STANDARD
                    .decode(content)
                    .map_err(|e| format!("content_base64: {e}"))?;
                if bytes.len() > MAX_FILE_BYTES {
                    return Err("file content exceeds the 1 MiB limit".into());
                }
                body["content_base64"] = json!(content);
                "write"
            } else {
                "read"
            };
            (Method::POST, format!("{base}/{suffix}"), Some(body))
        }
        "heartbox_diff" | "heartbox_collect" => {
            fields(args, &["session_id", "id"])?;
            let suffix = if name == "heartbox_diff" {
                "diff"
            } else {
                "collect"
            };
            (
                Method::POST,
                format!("{base}/{suffix}"),
                Some(json!({"id":id(args,"id")?})),
            )
        }
        "heartbox_status" => {
            fields(args, &["session_id", "operation_id"])?;
            let path = if args.get("operation_id").is_some() {
                format!("{base}/commands/{}", id(args, "operation_id")?)
            } else {
                base
            };
            (Method::GET, path, None)
        }
        "heartbox_cancel" => {
            fields(args, &["session_id", "operation_id"])?;
            (
                Method::POST,
                format!("{base}/commands/{}/cancel", id(args, "operation_id")?),
                None,
            )
        }
        "heartbox_output" | "heartbox_artifact" => {
            let allowed: &[&str] = if name == "heartbox_output" {
                &["session_id", "operation_id", "stream", "offset", "limit"]
            } else {
                &["session_id", "artifact_id", "offset", "limit"]
            };
            fields(args, allowed)?;
            let offset = number(args, "offset", 0, 0, u64::MAX)?;
            let limit = number(args, "limit", CHUNK_BYTES, 1, 1024 * 1024)?;
            let path = if name == "heartbox_output" {
                let stream = match args.get("stream") {
                    None => "stdout",
                    Some(value) => value.as_str().ok_or("stream must be stdout or stderr")?,
                };
                if !matches!(stream, "stdout" | "stderr") {
                    return Err("stream must be stdout or stderr".into());
                }
                format!(
                    "{base}/commands/{}/output?stream={stream}&offset={offset}&limit={limit}",
                    id(args, "operation_id")?
                )
            } else {
                format!(
                    "{base}/artifacts/{}/content?offset={offset}&limit={limit}",
                    id(args, "artifact_id")?
                )
            };
            (Method::GET, path, None)
        }
        "heartbox_destroy" => {
            fields(args, &["session_id", "discard_uncollected_changes"])?;
            let discard = match args.get("discard_uncollected_changes") {
                Some(value) => value
                    .as_bool()
                    .ok_or("discard_uncollected_changes must be boolean")?,
                None => false,
            };
            (
                Method::POST,
                format!("{base}/destroy"),
                Some(json!({"discard_uncollected_changes":discard})),
            )
        }
        _ => return Err(format!("unknown Heartbox tool {name}")),
    };
    Ok((method, path, body))
}

pub fn id(args: &Value, key: &str) -> Result<String> {
    Uuid::parse_str(text(args, key)?)
        .map(|id| id.to_string())
        .map_err(|_| format!("{key} must be a UUID"))
}
pub fn text<'a>(args: &'a Value, key: &str) -> Result<&'a str> {
    args.get(key)
        .and_then(Value::as_str)
        .ok_or_else(|| format!("{key} must be a string"))
}
pub fn number(args: &Value, key: &str, default: u64, min: u64, max: u64) -> Result<u64> {
    let value = match args.get(key) {
        Some(value) => value
            .as_u64()
            .ok_or_else(|| format!("{key} must be an unsigned integer"))?,
        None => default,
    };
    if !(min..=max).contains(&value) {
        return Err(format!("{key} must be between {min} and {max}"));
    }
    Ok(value)
}
pub(super) fn fields(args: &Value, allowed: &[&str]) -> Result<()> {
    for key in args
        .as_object()
        .ok_or("arguments must be an object")?
        .keys()
    {
        if !allowed.contains(&key.as_str()) {
            return Err(format!("unexpected tool argument {key}"));
        }
    }
    Ok(())
}
fn relative_path(path: &str) -> Result<()> {
    if path.is_empty()
        || path.starts_with('/')
        || path.contains('\0')
        || path.split('/').any(|part| part == ".." || part == ".git")
    {
        return Err("path must be relative, without traversal or .git components".into());
    }
    Ok(())
}
