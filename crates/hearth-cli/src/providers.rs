//! Machine-scoped provider discovery and the CLI's public thread projection.
use serde_json::{Map, Value, json};

use crate::session::Session;
use crate::{Result, done, machine_ref, positional, s, seg};

pub async fn provider(mut args: Vec<String>) -> Result<()> {
    let command = positional(&mut args, "provider command")?;
    if command != "list" {
        return Err(format!("unknown provider command {command:?}"));
    }
    let (team, machine) = machine_ref(&positional(&mut args, "<team>/<machine>")?)?;
    done(&args)?;
    let providers = Session::load()?
        .request(
            reqwest::Method::GET,
            &format!(
                "/api/v1/teams/{}/machines/{}/providers",
                seg(&team),
                seg(&machine)
            ),
            None,
        )
        .await?;
    let rows = providers
        .as_array()
        .ok_or("provider registry response must be an array")?;
    outln!("{:<16} {:<20} {:<12} REASON", "ID", "NAME", "STATE");
    for provider in rows {
        outln!(
            "{:<16} {:<20} {:<12} {}",
            crate::threads::one_line(s(provider, "id"), 80),
            crate::threads::one_line(s(provider, "display_name"), 80),
            crate::threads::one_line(s(&provider["availability"], "state"), 40),
            crate::threads::one_line(s(&provider["availability"], "reason"), 160),
        );
    }
    Ok(())
}

/// Keep the pre-registry thread JSON fields available to scripts. Runtime
/// bindings and future native execution fields are deliberately not projected.
const PUBLIC_THREAD_FIELDS: &[&str] = &[
    "id",
    "team_id",
    "machine_id",
    "started_by",
    "title",
    "model",
    "mode",
    "state",
    "token_budget",
    "tokens_used",
    "created_at_unix",
    "updated_at_unix",
    "workdir",
    "requires_workspace_migration",
    "requires_verify_review",
    "verify",
    "last_seq",
    "team",
    "machine",
    "parent_thread_id",
    "depth",
    "routine_id",
    "routine_name",
    "teammate_id",
    "teammate_handle",
    "preamble",
];

pub fn thread_projection(thread: &Value) -> Result<Value> {
    if !thread.is_object() {
        return Err("thread response must be an object".into());
    }
    let mut projected = Map::new();
    for &field in PUBLIC_THREAD_FIELDS {
        if let Some(value) = thread.get(field) {
            projected.insert(field.to_owned(), value.clone());
        }
    }
    let provider = match s(thread, "provider") {
        "" => "builtin",
        provider => provider,
    };
    let name = match provider {
        "builtin" => "Built-in",
        "codex" => "Codex",
        "claude_agent" => "Claude",
        _ => "Other provider",
    };
    projected.insert("provider".into(), json!(provider));
    projected.insert("provider_name".into(), json!(name));
    Ok(Value::Object(projected))
}
