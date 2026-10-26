//! Code-adjacent project specifications, parsed and validated in the control plane.
mod graph;
pub mod http;

use crate::{Error, Result, sshexec, tools};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::BTreeSet;

/// Maximum number of documents retained in one complete snapshot.
pub const MAX_FILES: usize = 64;
/// Maximum raw UTF-8 bytes across all documents.
pub const MAX_BYTES: usize = 128 * 1024;
/// Maximum raw UTF-8 bytes in one document.
pub const MAX_FILE_BYTES: usize = 32 * 1024;
/// Bound including JSON escaping and duplicated parsed Markdown bodies.
pub const MAX_SNAPSHOT_BYTES: usize = 2 * 1024 * 1024;
/// Maximum encoded raw scanner response, including JSON escaping.
pub const MAX_SCAN_BYTES: usize = 1024 * 1024;
/// Fixed scanner timeout, including filesystem traversal.
pub const TIMEOUT: std::time::Duration = std::time::Duration::from_secs(30);

/// A document and its preserved source, with a content-derived identity.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Node {
    pub id: String,
    #[serde(rename = "type")]
    pub kind: String,
    pub title: String,
    pub status: String,
    pub parent: Option<String>,
    pub depends_on: Vec<String>,
    pub tags: Vec<String>,
    pub path: String,
    pub sha256: String,
    pub body: String,
    pub content: String,
}

/// A malformed document or graph inconsistency, never a silent omission.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Issue {
    pub code: String,
    pub path: String,
    pub message: String,
}

/// A complete scan, including diagnostics for documents that could not be parsed.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Snapshot {
    pub format: String,
    pub nodes: Vec<Node>,
    pub issues: Vec<Issue>,
    pub truncated: bool,
    pub files: usize,
    pub bytes: usize,
    /// All sources, including malformed documents, allow validation before retention.
    pub sources: Vec<Source>,
}

/// One raw file supplied by the fixed scanner.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Source {
    pub path: String,
    pub content: String,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Scan {
    format: String,
    files: Vec<Source>,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Metadata {
    id: String,
    #[serde(rename = "type")]
    kind: String,
    title: String,
    status: String,
    parent: Option<String>,
    #[serde(default)]
    depends_on: Vec<String>,
    #[serde(default)]
    tags: Vec<String>,
}

/// Build the fixed isolated scanner command; no project executables or Git hooks run.
pub fn script(workdir: &str) -> String {
    format!(
        "python3 -I - {} <<'HEARTH_SPEC_SCANNER'\n{}\nHEARTH_SPEC_SCANNER\n",
        sshexec::quote(workdir),
        include_str!("scan.py")
    )
}

fn invalid(message: impl Into<String>) -> Error {
    Error::Invalid(message.into())
}

/// Parse a complete bounded scanner response and compute all derived fields.
///
/// # Errors
/// Refuses malformed transport data, duplicate paths and exceeded bounds. Document
/// metadata errors are returned as diagnostics in the complete snapshot.
pub fn decode_scan(bytes: &[u8]) -> Result<Snapshot> {
    if bytes.len() > MAX_SCAN_BYTES {
        return Err(invalid("spec scanner response exceeds 1 MiB"));
    }
    let scan: Scan = serde_json::from_slice(bytes)?;
    if scan.format != "hearth.specs.scan.v1" {
        return Err(invalid("unsupported spec scan format"));
    }
    build(scan.files)
}

fn build(mut sources: Vec<Source>) -> Result<Snapshot> {
    if sources.len() > MAX_FILES {
        return Err(invalid("spec scan exceeds 64 files"));
    }
    sources.sort_by(|a, b| a.path.cmp(&b.path));
    let mut paths = BTreeSet::new();
    let mut bytes = 0;
    let mut nodes = Vec::new();
    let mut issues = Vec::new();
    for source in &sources {
        let parts: Vec<_> = source.path.split('/').collect();
        let candidate = parts.last() == Some(&"SPEC.md")
            || (parts.starts_with(&["docs", "specs"]) && source.path.ends_with(".md"));
        if !candidate
            || source.path.len() > 512
            || parts.iter().any(|p| {
                p.is_empty()
                    || *p == "."
                    || *p == ".."
                    || p.contains('\\')
                    || p.chars().any(char::is_control)
            })
        {
            return Err(invalid("invalid spec source path"));
        }
        if !paths.insert(&source.path) {
            return Err(invalid("duplicate spec source path"));
        }
        if source.content.len() > MAX_FILE_BYTES {
            return Err(invalid("spec file exceeds 32 KiB"));
        }
        if source.content.contains('\0') {
            return Err(invalid(format!(
                "spec source contains NUL bytes: {}",
                source.path
            )));
        }
        bytes += source.content.len();
        if bytes > MAX_BYTES {
            return Err(invalid("spec sources exceed 128 KiB"));
        }
        match parse(source) {
            Ok(node) => nodes.push(node),
            Err(message) => issues.push(Issue {
                code: "metadata".into(),
                path: source.path.clone(),
                message,
            }),
        }
    }
    issues.extend(graph::validate(&nodes));
    let snapshot = Snapshot {
        format: "hearth.specs.v1".into(),
        nodes,
        issues,
        truncated: false,
        files: sources.len(),
        bytes,
        sources,
    };
    if serde_json::to_vec(&snapshot)?.len() > MAX_SNAPSHOT_BYTES {
        return Err(invalid("spec snapshot exceeds 2 MiB"));
    }
    Ok(snapshot)
}

fn parse(source: &Source) -> std::result::Result<Node, String> {
    let mut lines = source.content.split_inclusive('\n');
    if lines.next().map(str::trim_end) != Some("+++") {
        return Err("document must start with +++ TOML frontmatter".into());
    }
    let mut offset = source
        .content
        .find('\n')
        .map_or(source.content.len(), |n| n + 1);
    let mut header = String::new();
    let mut closed = false;
    for line in lines {
        offset += line.len();
        if line.trim_end() == "+++" {
            closed = true;
            break;
        }
        header.push_str(line);
    }
    if !closed {
        return Err("frontmatter has no closing +++".into());
    }
    let meta: Metadata =
        toml::from_str(&header).map_err(|e| format!("invalid TOML metadata: {e}"))?;
    for (field, value) in [
        ("id", &meta.id),
        ("type", &meta.kind),
        ("title", &meta.title),
        ("status", &meta.status),
    ] {
        if value.trim().is_empty() || value.len() > 256 || value.chars().any(char::is_control) {
            return Err(format!(
                "{field} must be nonempty and at most 256 bytes without control characters"
            ));
        }
    }
    if meta.depends_on.len() > 64
        || meta.tags.len() > 64
        || meta
            .parent
            .iter()
            .chain(meta.depends_on.iter())
            .chain(meta.tags.iter())
            .any(|s| s.trim().is_empty() || s.len() > 256 || s.chars().any(char::is_control))
    {
        return Err(
            "links and tags must contain at most 64 nonempty values of at most 256 bytes".into(),
        );
    }
    Ok(Node {
        id: meta.id,
        kind: meta.kind,
        title: meta.title,
        status: meta.status,
        parent: meta.parent,
        depends_on: meta.depends_on,
        tags: meta.tags,
        path: source.path.clone(),
        sha256: tools::sha256_hex(source.content.as_bytes()),
        body: source.content[offset..].into(),
        content: source.content.clone(),
    })
}

/// Validate a snapshot before journaling or serving it, including all hashes and diagnostics.
///
/// # Errors
/// Refuses forged derived fields, unknown fields, incomplete scans or exceeded bounds.
pub fn check_snapshot(value: &Value) -> Result<Snapshot> {
    let encoded = serde_json::to_vec(value)?;
    decode_snapshot(std::str::from_utf8(&encoded).map_err(|_| invalid("invalid snapshot UTF-8"))?)
}

/// Decode and validate the full snapshot emitted by `spec_refresh`.
///
/// # Errors
/// Refuses snapshots that cannot be reproduced exactly from their retained sources.
pub fn decode_snapshot(text: &str) -> Result<Snapshot> {
    if text.len() > MAX_SNAPSHOT_BYTES {
        return Err(invalid("spec snapshot exceeds 2 MiB"));
    }
    let snapshot: Snapshot = serde_json::from_str(text)?;
    let rebuilt = build(snapshot.sources.clone())?;
    if rebuilt != snapshot {
        return Err(invalid("spec snapshot does not match its sources"));
    }
    Ok(snapshot)
}

/// Admit only complete, clean machine output before parsing its contents.
///
/// # Errors
/// Refuses failed, interrupted, truncated, stderr-bearing or malformed scans.
pub fn from_output(output: &sshexec::Output) -> Result<Snapshot> {
    if output.status != Some(0)
        || output.timed_out
        || output.cancelled
        || output.dropped != 0
        || !output.stderr.is_empty()
    {
        return Err(Error::Host(format!(
            "spec refresh did not complete cleanly: {}",
            tools::cut(String::from_utf8_lossy(&output.stderr).trim(), 500)
        )));
    }
    decode_scan(&output.stdout)
}

/// A compact model-facing receipt for a successfully retained snapshot.
pub fn summary(snapshot: &Snapshot) -> String {
    format!(
        "Project specs refreshed: {} documents, {} nodes, {} issues ({} bytes). Use spec_list, spec_get, spec_search, spec_graph or spec_validate to read the retained snapshot.",
        snapshot.files,
        snapshot.nodes.len(),
        snapshot.issues.len(),
        snapshot.bytes
    )
}

/// Query retained specs without filesystem or remote access.
///
/// # Errors
/// Rejects unsupported tools, malformed arguments, absent IDs and ambiguous duplicate IDs.
pub fn query(snapshot: &Snapshot, tool: &str, args: &Value) -> Result<Value> {
    let object = args
        .as_object()
        .ok_or_else(|| invalid("spec arguments must be an object"))?;
    let allowed: &[&str] = match tool {
        "spec_get" => &["id"],
        "spec_search" => &["query"],
        "spec_graph" => &["id", "depth"],
        "spec_list" | "spec_validate" => &[],
        _ => return Err(invalid("unknown spec tool")),
    };
    if object.keys().any(|key| !allowed.contains(&key.as_str())) {
        return Err(invalid("unknown spec argument"));
    }
    let text = |key: &str| -> Result<&str> {
        args[key]
            .as_str()
            .filter(|s| !s.trim().is_empty() && s.len() <= 256)
            .ok_or_else(|| {
                invalid(format!(
                    "{key} must be a nonempty string of at most 256 bytes"
                ))
            })
    };
    match tool {
        "spec_list" => Ok(
            json!({"nodes": snapshot.nodes.iter().map(|n| json!({"id":n.id,"type":n.kind,"title":n.title,"status":n.status,"path":n.path,"parent":n.parent,"depends_on":n.depends_on,"tags":n.tags})).collect::<Vec<_>>(), "issues":snapshot.issues,"refresh_required":false}),
        ),
        "spec_get" => {
            let id = text("id")?;
            let matches: Vec<_> = snapshot.nodes.iter().filter(|n| n.id == id).collect();
            if matches.len() != 1 {
                return Err(invalid(format!(
                    "spec ID {id} is missing or duplicated; use spec_validate"
                )));
            }
            Ok(json!(matches[0]))
        }
        "spec_search" => {
            let q = text("query")?.to_lowercase();
            Ok(
                json!({"nodes":snapshot.nodes.iter().filter(|n| n.id.to_lowercase().contains(&q) || n.title.to_lowercase().contains(&q) || n.body.to_lowercase().contains(&q) || n.tags.iter().any(|t| t.to_lowercase().contains(&q))).map(|n| json!({"id":n.id,"title":n.title,"path":n.path})).collect::<Vec<_>>() }),
            )
        }
        "spec_validate" => Ok(
            json!({"valid":snapshot.issues.is_empty(),"files":snapshot.files,"issues":snapshot.issues,"truncated":snapshot.truncated}),
        ),
        "spec_graph" => {
            let id = if object.contains_key("id") {
                Some(text("id")?)
            } else {
                None
            };
            let depth = if object.contains_key("depth") {
                args["depth"]
                    .as_u64()
                    .filter(|n| *n <= 16)
                    .ok_or_else(|| invalid("depth must be an integer from 0 through 16"))?
                    as usize
            } else {
                4
            };
            graph::query(snapshot, id, depth)
        }
        _ => Err(invalid("unknown spec tool")),
    }
}
