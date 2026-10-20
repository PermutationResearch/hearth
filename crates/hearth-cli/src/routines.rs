//! `hearth routine …`: scheduled prompts (T-D16). A routine is a thread's
//! definition plus a schedule; each firing starts a fresh thread as the
//! person it runs as. Routines are named by id (`hearth routine list`).

use serde_json::{Value, json};

use crate::session::Session;
use crate::{Result, done, machine_ref, positional, s, seg, take_flag, take_num};

/// Flags shared by `add` and `edit`, and the field each sets.
const FIELDS: [(&str, &str); 8] = [
    ("--zone", "time_zone"),
    ("--mode", "mode"),
    ("--workdir", "workdir"),
    ("--verify", "verify"),
    ("--model", "model"),
    ("--provider", "provider"),
    ("--name", "name"),
    ("--teammate", "teammate"),
];

pub async fn routine(mut args: Vec<String>) -> Result<()> {
    let session = Session::load()?;
    let command = positional(&mut args, "routine command")?;
    match command.as_str() {
        "list" => {
            let (team, machine) = machine_ref(&positional(&mut args, "<team>/<machine>")?)?;
            done(&args)?;
            let routines = session
                .request(reqwest::Method::GET, &on(&team, &machine), None)
                .await?;
            outln!(
                "{:<36}  {:<20} {:<18} {:<22} {:<16} LAST",
                "ID",
                "NAME",
                "SCHEDULE",
                "NEXT (UTC)",
                "RUNS AS"
            );
            for r in routines.as_array().into_iter().flatten() {
                outln!(
                    "{:<36}  {:<20} {:<18} {:<22} {:<16} {}",
                    s(r, "id"),
                    s(r, "name"),
                    format!("{} {}", s(r, "schedule"), zone_note(r)),
                    next(r),
                    s(r, "runs_as_email"),
                    last(&r["last"])
                );
            }
            Ok(())
        }
        "add" => {
            let (team, machine) = machine_ref(&positional(&mut args, "<team>/<machine>")?)?;
            let mut body = fields(&mut args)?;
            let name = positional(&mut args, "the routine's name")?;
            let schedule = positional(&mut args, "the schedule, e.g. '0 9 * * 1-5'")?;
            let message = positional(&mut args, "the task, quoted")?;
            done(&args)?;
            body["name"] = json!(name);
            body["schedule"] = json!(schedule);
            body["message"] = json!(message);
            let r = session
                .request(reqwest::Method::POST, &on(&team, &machine), Some(body))
                .await?;
            outln!("{}", s(&r, "id"));
            errln!("next: {}", next(&r));
            Ok(())
        }
        "edit" => {
            let id = positional(&mut args, "routine id")?;
            let mut body = fields(&mut args)?;
            for (flag, key) in [("--schedule", "schedule"), ("--message", "message")] {
                if let Some(v) = take_flag(&mut args, flag)? {
                    body[key] = json!(v);
                }
            }
            done(&args)?;
            let r = session
                .request(reqwest::Method::PATCH, &path(&id, ""), Some(body))
                .await?;
            outln!("runs as {}; next: {}", s(&r, "runs_as_email"), next(&r));
            Ok(())
        }
        "pause" | "resume" => {
            let id = positional(&mut args, "routine id")?;
            done(&args)?;
            let r = session
                .request(
                    reqwest::Method::PATCH,
                    &path(&id, ""),
                    Some(json!({"enabled": command == "resume"})),
                )
                .await?;
            if command == "resume" {
                outln!(
                    "resumed, runs as {}; next: {}",
                    s(&r, "runs_as_email"),
                    next(&r)
                );
            } else {
                outln!("paused");
            }
            Ok(())
        }
        "run" => {
            let id = positional(&mut args, "routine id")?;
            let attach = crate::take_switch(&mut args, "--attach");
            done(&args)?;
            let fired = session
                .request(reqwest::Method::POST, &path(&id, "/run"), None)
                .await?;
            let thread = s(&fired, "thread").to_owned();
            if attach {
                errln!("thread {thread}");
                return crate::attach::attach(&session, &thread, true, false, None).await;
            }
            outln!("{thread}");
            Ok(())
        }
        "firings" => {
            let id = positional(&mut args, "routine id")?;
            done(&args)?;
            let firings = session
                .request(reqwest::Method::GET, &path(&id, "/firings"), None)
                .await?;
            outln!(
                "{:<22} {:<15} {:<36}  DETAIL",
                "DUE (UTC)",
                "OUTCOME",
                "THREAD"
            );
            for f in firings.as_array().into_iter().flatten() {
                outln!(
                    "{:<22} {:<15} {:<36}  {}",
                    utc(f["due_at_unix"].as_i64()),
                    f["outcome"].as_str().unwrap_or("starting"),
                    f["thread"]["id"].as_str().unwrap_or("-"),
                    f["detail"]
                        .as_str()
                        .map(str::to_owned)
                        .or_else(|| f["manual_by"].as_str().map(|by| format!("run by {by}")))
                        .unwrap_or_default()
                );
            }
            Ok(())
        }
        "rm" => {
            let id = positional(&mut args, "routine id")?;
            done(&args)?;
            session
                .request(reqwest::Method::DELETE, &path(&id, ""), None)
                .await?;
            outln!("removed");
            Ok(())
        }
        other => Err(format!("unknown routine command {other:?}")),
    }
}

fn fields(args: &mut Vec<String>) -> Result<Value> {
    let mut body = json!({});
    for (flag, key) in FIELDS {
        if let Some(v) = take_flag(args, flag)? {
            body[key] = json!(v);
        }
    }
    if let Some(budget) = take_num(args, "--budget")? {
        body["token_budget"] = json!(budget);
    }
    Ok(body)
}

fn on(team: &str, machine: &str) -> String {
    format!(
        "/api/v1/teams/{}/machines/{}/routines",
        seg(team),
        seg(machine)
    )
}

fn path(id: &str, rest: &str) -> String {
    format!("/api/v1/routines/{}{rest}", seg(id))
}

fn zone_note(r: &Value) -> String {
    match s(r, "time_zone") {
        "UTC" => String::new(),
        zone => format!("({zone})"),
    }
}

fn next(r: &Value) -> String {
    match r["next_due_at_unix"].as_i64() {
        Some(_) => utc(r["next_due_at_unix"].as_i64()),
        None => match r["paused_reason"].as_str() {
            Some(why) => format!("paused: {why}"),
            None => "paused".into(),
        },
    }
}

fn last(f: &Value) -> String {
    if f.is_null() {
        return "never".into();
    }
    format!(
        "{} {}",
        f["outcome"].as_str().unwrap_or("starting"),
        utc(f["fired_at_unix"].as_i64())
    )
}

fn utc(unix: Option<i64>) -> String {
    unix.and_then(|t| jiff::Timestamp::from_second(t).ok())
        .map(|t| t.strftime("%Y-%m-%d %H:%M").to_string())
        .unwrap_or_else(|| "-".into())
}
