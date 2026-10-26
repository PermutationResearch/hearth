//! Selected review and configured-project publication HTTP mappings.
use super::api::{self, CHUNK_BYTES};
use crate::Result;
use reqwest::Method;
use serde_json::{Value, json};

type Request = (Method, String, Option<Value>);

pub fn request(name: &str, args: &Value) -> Result<Option<Request>> {
    if !matches!(
        name,
        "heartbox_review"
            | "heartbox_review_status"
            | "heartbox_review_content"
            | "heartbox_review_file"
            | "heartbox_import"
            | "heartbox_undo"
            | "heartbox_publication_status"
            | "heartbox_publication_cancel"
            | "heartbox_publication_reconcile"
    ) {
        return Ok(None);
    }
    let session = api::id(args, "session_id")?;
    let base = format!("/api/v1/heartboxes/{session}");
    let result = match name {
        "heartbox_review" => {
            api::fields(args, &["session_id", "id", "paths"])?;
            let values = args["paths"]
                .as_array()
                .ok_or("paths must be an array of exact file paths")?;
            if values.is_empty() || values.len() > 64 {
                return Err("select between 1 and 64 exact files".into());
            }
            let mut paths = Vec::with_capacity(values.len());
            for value in values {
                let path = value.as_str().ok_or("paths must contain strings")?;
                selected_path(path)?;
                paths.push(path);
            }
            paths.sort_unstable();
            if paths.windows(2).any(|pair| pair[0] == pair[1]) {
                return Err("duplicate selected path".into());
            }
            (
                Method::POST,
                format!("{base}/reviews"),
                Some(json!({"id":api::id(args,"id")?,"paths":paths})),
            )
        }
        "heartbox_review_status" => {
            api::fields(args, &["session_id", "review_id"])?;
            (
                Method::GET,
                format!("{base}/reviews/{}", api::id(args, "review_id")?),
                None,
            )
        }
        "heartbox_review_content" | "heartbox_review_file" => {
            let file = name == "heartbox_review_file";
            let allowed: &[&str] = if file {
                &["session_id", "review_id", "path", "side", "offset", "limit"]
            } else {
                &["session_id", "review_id", "offset", "limit"]
            };
            api::fields(args, allowed)?;
            let review = api::id(args, "review_id")?;
            let offset = api::number(args, "offset", 0, 0, u64::MAX)?;
            let limit = api::number(args, "limit", CHUNK_BYTES, 1, 1024 * 1024)?;
            let mut query = url::form_urlencoded::Serializer::new(String::new());
            if file {
                let path = api::text(args, "path")?;
                selected_path(path)?;
                let side = api::text(args, "side")?;
                if !matches!(side, "before" | "after") {
                    return Err("side must be before or after".into());
                }
                query.append_pair("path", path).append_pair("side", side);
            }
            query
                .append_pair("offset", &offset.to_string())
                .append_pair("limit", &limit.to_string());
            (
                Method::GET,
                format!(
                    "{base}/reviews/{review}/{}?{}",
                    if file { "file" } else { "content" },
                    query.finish()
                ),
                None,
            )
        }
        "heartbox_import" => {
            api::fields(args, &["session_id", "review_id", "id", "project"])?;
            let project = api::text(args, "project")?;
            if project.is_empty() {
                return Err("project must name an operator-configured project".into());
            }
            (
                Method::POST,
                format!("{base}/reviews/{}/import", api::id(args, "review_id")?),
                Some(json!({"id":api::id(args,"id")?,"project":project})),
            )
        }
        "heartbox_undo" => {
            api::fields(args, &["session_id", "publication_id", "id"])?;
            (
                Method::POST,
                format!(
                    "{base}/publications/{}/undo",
                    api::id(args, "publication_id")?
                ),
                Some(json!({"id":api::id(args,"id")?})),
            )
        }
        _ => {
            api::fields(args, &["session_id", "publication_id"])?;
            let publication = api::id(args, "publication_id")?;
            let suffix = match name {
                "heartbox_publication_cancel" => "/cancel",
                "heartbox_publication_reconcile" => "/reconcile",
                _ => "",
            };
            (
                if suffix.is_empty() {
                    Method::GET
                } else {
                    Method::POST
                },
                format!("{base}/publications/{publication}{suffix}"),
                None,
            )
        }
    };
    Ok(Some(result))
}

pub fn selected_path(path: &str) -> Result<()> {
    if path.is_empty()
        || path.len() > 4096
        || path.starts_with('/')
        || path.chars().any(char::is_control)
        || path.contains(['*', '?', '[', ']'])
        || path
            .split('/')
            .any(|part| matches!(part, "" | "." | ".." | ".git"))
    {
        return Err(
            "selection requires normalized exact relative file paths, without globs or .git".into(),
        );
    }
    Ok(())
}
