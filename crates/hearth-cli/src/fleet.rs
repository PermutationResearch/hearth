//! HTTP-only fleet control. Hearth's control plane owns authorization,
//! provisioning, command execution, verification, merging and cleanup.
use reqwest::Method;
use serde_json::{Value, json};

use crate::session::Session;
use crate::{Result, done, positional, print_json, s, seg, take_flag, take_switch};

pub async fn fleet(mut args: Vec<String>) -> Result<()> {
    let command = positional(&mut args, "fleet command")?;
    let (method, path, body, as_json, list) = match command.as_str() {
        "list" => {
            let thread = uuid(&positional(&mut args, "thread UUID")?)?;
            let as_json = take_switch(&mut args, "--json");
            done(&args)?;
            (
                Method::GET,
                format!("/api/v1/threads/{}/fleets", seg(&thread)),
                None,
                as_json,
                true,
            )
        }
        "show" => {
            let id = uuid(&positional(&mut args, "fleet UUID")?)?;
            let as_json = take_switch(&mut args, "--json");
            done(&args)?;
            (
                Method::GET,
                format!("/api/v1/fleets/{}", seg(&id)),
                None,
                as_json,
                false,
            )
        }
        "create" => {
            let coordinator = uuid(&positional(&mut args, "coordinator thread UUID")?)?;
            let repo = required(&mut args, "--repo")?;
            let target = required(&mut args, "--target")?;
            let verify = required(&mut args, "--verify")?;
            let parallel = limit(&mut args, "--parallel", 2, 1, 4)?;
            let attempts = limit(&mut args, "--attempts", 2, 1, 10)?;
            let timeout = limit(&mut args, "--timeout", 3600, 1, 86400)?;
            done(&args)?;
            if !repo.starts_with('/') || repo.len() > 4096 || repo.chars().any(char::is_control) {
                return Err("repository must be an absolute path of at most 4096 bytes without control characters".into());
            }
            target_ref(&target)?;
            if verify.trim().is_empty() || verify.len() > 16_384 || verify.contains('\0') {
                return Err("--verify needs a nonempty check script of at most 16384 bytes".into());
            }
            (
                Method::POST,
                "/api/v1/fleets".into(),
                Some(json!({
                    "coordinator": coordinator, "repo": repo, "target_ref": target, "verify": [verify],
                    "max_parallel": parallel, "max_attempts": attempts, "timeout_secs": timeout,
                })),
                false,
                false,
            )
        }
        "enqueue" => {
            let id = uuid(&positional(&mut args, "fleet UUID")?)?;
            let task = positional(&mut args, "task number")?;
            let task = task
                .parse::<i64>()
                .ok()
                .filter(|id| *id > 0)
                .ok_or("task number must be a positive integer")?;
            let paths = paths(&required(&mut args, "--paths")?)?;
            done(&args)?;
            (
                Method::POST,
                format!("/api/v1/fleets/{}/items", seg(&id)),
                Some(json!({"task": task, "paths": paths})),
                false,
                false,
            )
        }
        "retain" => {
            let id = uuid(&positional(&mut args, "fleet UUID")?)?;
            let attempt = uuid(&positional(&mut args, "attempt UUID")?)?;
            let resource = required(&mut args, "--resource")?;
            let hours = required(&mut args, "--hours")?
                .parse::<i32>()
                .ok()
                .filter(|value| (1..=168).contains(value))
                .ok_or("--hours must be an integer between 1 and 168")?;
            let acknowledged = take_switch(&mut args, "--discard-uncollected-changes");
            if !acknowledged {
                return Err("--discard-uncollected-changes is required to authorize permanent deletion of uncollected worker changes".into());
            }
            if resource.is_empty()
                || resource.len() > 200
                || !resource
                    .bytes()
                    .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_'))
            {
                return Err("resource must be a valid reported worker ID".into());
            }
            done(&args)?;
            (
                Method::POST,
                format!(
                    "/api/v1/fleets/{}/attempts/{}/retention",
                    seg(&id),
                    seg(&attempt)
                ),
                Some(json!({"resource":resource,"retain_hours":hours,"acknowledge_discard":true})),
                false,
                false,
            )
        }
        "cancel" | "complete" => {
            let id = uuid(&positional(&mut args, "fleet UUID")?)?;
            done(&args)?;
            (
                Method::POST,
                format!("/api/v1/fleets/{}/{}", seg(&id), command),
                None,
                false,
                false,
            )
        }
        other => return Err(format!("unknown fleet command {other:?}")),
    };
    // Validate the entire command before opening a session or making a request.
    // No CLI command interprets scripts or changes a local/backend workspace.
    let reply = Session::load()?.request(method, &path, body).await?;
    if list {
        let rows = reply
            .as_array()
            .ok_or("fleet list response must be an array")?;
        if as_json {
            print_json(&reply);
        } else if rows.is_empty() {
            outln!("No fleets for this thread.");
        } else {
            for run in rows {
                print_run(run)?;
            }
        }
    } else {
        validate_view(&reply)?;
        if as_json {
            print_json(&reply);
        } else {
            print_run(&reply)?;
        }
    }
    Ok(())
}

fn required(args: &mut Vec<String>, flag: &str) -> Result<String> {
    take_flag(args, flag)?.ok_or_else(|| format!("missing {flag} value"))
}
fn limit(args: &mut Vec<String>, flag: &str, default: u32, min: u32, max: u32) -> Result<u32> {
    match take_flag(args, flag)? {
        None => Ok(default),
        Some(value) => value
            .parse::<u32>()
            .ok()
            .filter(|n| (min..=max).contains(n))
            .ok_or_else(|| format!("{flag} must be an integer between {min} and {max}")),
    }
}
fn uuid(value: &str) -> Result<String> {
    let valid = value.len() == 36
        && value.bytes().enumerate().all(|(i, b)| {
            if [8, 13, 18, 23].contains(&i) {
                b == b'-'
            } else {
                b.is_ascii_hexdigit()
            }
        })
        && value.bytes().any(|b| b != b'0' && b != b'-');
    if !valid {
        return Err(
            "fleet, attempt and thread identifiers must be nonzero hyphenated UUID values".into(),
        );
    }
    Ok(value.to_ascii_lowercase())
}
fn target_ref(value: &str) -> Result<()> {
    if !value.starts_with("refs/heads/")
        || value.len() > 1024
        || value.contains("..")
        || value.contains("@{")
        || value
            .chars()
            .any(|c| c.is_control() || " ~^:?*[\\".contains(c))
        || value.split('/').any(|part| {
            part.is_empty()
                || part.starts_with('.')
                || part.ends_with('.')
                || part.ends_with(".lock")
        })
    {
        return Err("target must be a valid full branch ref such as refs/heads/main".into());
    }
    Ok(())
}
fn paths(value: &str) -> Result<Vec<String>> {
    let mut paths = Vec::new();
    for field in value.split(',') {
        let mut path = field.trim();
        while let Some(rest) = path.strip_prefix("./") {
            path = rest;
        }
        path = path.trim_end_matches('/');
        if path.is_empty()
            || path.len() > 4096
            || path.chars().any(char::is_control)
            || path.starts_with('/')
            || path.contains('\\')
            || path
                .split('/')
                .any(|part| part.is_empty() || matches!(part, "." | ".." | ".git"))
        {
            return Err("scope must be a repository-relative file/directory or * and cannot escape the repository".into());
        }
        if !paths.iter().any(|old| old == path) {
            paths.push(path.to_owned());
        }
    }
    if paths.is_empty() || paths.len() > 100 {
        return Err("scope must contain between 1 and 100 paths".into());
    }
    Ok(paths)
}
fn validate_view(value: &Value) -> Result<()> {
    if !value.is_object() || s(value, "id").is_empty() || s(value, "state").is_empty() {
        return Err("fleet response must name its identity and actual state".into());
    }
    Ok(())
}
fn line(value: &Value, field: &str) -> String {
    crate::threads::one_line(s(value, field), 500)
}
fn print_run(run: &Value) -> Result<()> {
    validate_view(run)?;
    outln!(
        "{} [{}] {} -> {}",
        line(run, "id"),
        line(run, "state"),
        line(run, "repo"),
        line(run, "target_ref")
    );
    for item in run["items"].as_array().into_iter().flatten() {
        let task = item["task_id"]
            .as_i64()
            .map(|id| id.to_string())
            .unwrap_or_else(|| "?".into());
        outln!("  task #{task} [{}]", line(item, "state"));
        for attempt in item["attempts"].as_array().into_iter().flatten() {
            let epoch = attempt["epoch"]
                .as_i64()
                .map(|epoch| epoch.to_string())
                .unwrap_or_else(|| "?".into());
            outln!("    attempt {epoch} [{}]", line(attempt, "state"));
            let environment = &attempt["environment"];
            if !s(environment, "resource_id").is_empty() {
                outln!(
                    "      worker {} [{}]",
                    line(environment, "resource_id"),
                    line(environment, "state")
                );
            }
            if !s(attempt, "proposal_head").is_empty() {
                outln!("      proposal {}", line(attempt, "proposal_head"));
            }
            if !s(&attempt["integration"], "state").is_empty() {
                outln!(
                    "      integration {}",
                    line(&attempt["integration"], "state")
                );
            }
            if !s(attempt, "cleanup_state").is_empty() {
                outln!("      cleanup {}", line(attempt, "cleanup_state"));
            }
            if attempt["receipt"]["durable"] == true {
                outln!("      artifact receipt recorded");
            }
            if let Some(retention) = attempt.get("retention").filter(|value| value.is_object()) {
                let hours = retention["retain_hours"]
                    .as_i64()
                    .map(|value| value.to_string())
                    .unwrap_or_else(|| "not reported".into());
                outln!(
                    "      retention {}: {hours} hours; delete after {}",
                    line(retention, "operation_id"),
                    line(retention, "delete_after")
                );
                if retention["receipt"].is_object() {
                    outln!("      retirement receipt recorded");
                } else {
                    outln!("      retirement pending");
                }
            }
            if !s(attempt, "error").is_empty() {
                outln!("      error: {}", line(attempt, "error"));
            }
        }
    }
    if s(run, "state") == "cancelled" {
        outln!("Cancellation is recorded; worker shutdown is reported separately.");
    }
    Ok(())
}
