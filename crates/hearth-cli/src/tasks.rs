//! `hearth task …`: a machine's task graph for people (docs/plans/tasks-surface.md
//! TS-D7). People list, show, add and close tasks, release a thread's claim,
//! and start a thread on a ready task, which holds the task from its first
//! moment. A task is named by its machine and its number.

use serde_json::{Value, json};

use crate::session::Session;
use crate::{Result, done, machine_ref, positional, print_json, s, seg, take_flag, take_switch};

pub async fn task(mut args: Vec<String>) -> Result<()> {
    let session = Session::load()?;
    let command = positional(&mut args, "task command")?;
    match command.as_str() {
        "list" => {
            let target = positional(&mut args, "<team> or <team>/<machine>")?;
            let ready = take_switch(&mut args, "--ready");
            let all = take_switch(&mut args, "--all");
            let as_json = take_switch(&mut args, "--json");
            done(&args)?;
            if ready && all {
                return Err("--ready and --all do not go together".into());
            }
            // A team's list: open tasks and those closed in the last 7 days,
            // on every machine you hold a role on.
            let (rows, team_wide, truncated) = match target.split_once('/') {
                None => {
                    if all {
                        return Err("--all needs <team>/<machine>; a team's list keeps 7 days of closed tasks".into());
                    }
                    let state = if ready { "?state=ready" } else { "" };
                    let r = session
                        .request(
                            reqwest::Method::GET,
                            &format!("/api/v1/teams/{}/tasks{state}", seg(&target)),
                            None,
                        )
                        .await?;
                    (r["tasks"].clone(), true, r["truncated"] == true)
                }
                Some(_) => {
                    let (team, machine) = machine_ref(&target)?;
                    let query = if all { "?all=true" } else { "" };
                    let r = session
                        .request(
                            reqwest::Method::GET,
                            &format!("{}{query}", on(&team, &machine)),
                            None,
                        )
                        .await?;
                    let rows: Vec<Value> = r
                        .as_array()
                        .into_iter()
                        .flatten()
                        .filter(|t| !ready || t["state"] == "ready")
                        .cloned()
                        .collect();
                    (Value::Array(rows), false, false)
                }
            };
            if as_json {
                print_json(&rows);
            } else {
                print_rows(&rows, team_wide);
            }
            if truncated {
                errln!("only the first 500 tasks are shown; name a machine to see the rest");
            }
            Ok(())
        }
        "show" => {
            let (team, machine) = machine_ref(&positional(&mut args, "<team>/<machine>")?)?;
            let id = number(&positional(&mut args, "task number")?)?;
            let as_json = take_switch(&mut args, "--json");
            done(&args)?;
            let t = session
                .request(
                    reqwest::Method::GET,
                    &format!("{}/{id}", on(&team, &machine)),
                    None,
                )
                .await?;
            if as_json {
                print_json(&t);
            } else {
                print_task(&t);
            }
            Ok(())
        }
        "add" => {
            let (team, machine) = machine_ref(&positional(&mut args, "<team>/<machine>")?)?;
            let detail = take_flag(&mut args, "--detail")?;
            let blocked_by = take_flag(&mut args, "--blocked-by")?;
            let parent = take_flag(&mut args, "--parent")?;
            let title = positional(&mut args, "the task's title, quoted")?;
            done(&args)?;
            let mut body = json!({"title": title});
            if let Some(detail) = detail {
                body["detail"] = json!(detail);
            }
            if let Some(list) = blocked_by {
                body["blocked_by"] = json!(
                    list.split(',')
                        .map(|n| number(n.trim()))
                        .collect::<Result<Vec<_>>>()?
                );
            }
            if let Some(parent) = parent {
                body["parent"] = json!(number(&parent)?);
            }
            let t = session
                .request(reqwest::Method::POST, &on(&team, &machine), Some(body))
                .await?;
            outln!("#{}", t["id"]);
            errln!("{}", s(&t, "state"));
            Ok(())
        }
        "close" => {
            let (team, machine) = machine_ref(&positional(&mut args, "<team>/<machine>")?)?;
            let id = number(&positional(&mut args, "task number")?)?;
            let outcome = positional(&mut args, "done or dropped")?;
            let note = positional(&mut args, "a note: what verified it, or why it was dropped")?;
            done(&args)?;
            if !matches!(outcome.as_str(), "done" | "dropped") {
                return Err(format!("{outcome:?} is not done or dropped"));
            }
            session
                .request(
                    reqwest::Method::POST,
                    &format!("{}/{id}/close", on(&team, &machine)),
                    Some(json!({"outcome": outcome, "note": note})),
                )
                .await?;
            outln!("closed #{id} as {outcome}");
            Ok(())
        }
        "release" => {
            let (team, machine) = machine_ref(&positional(&mut args, "<team>/<machine>")?)?;
            let id = number(&positional(&mut args, "task number")?)?;
            done(&args)?;
            session
                .request(
                    reqwest::Method::POST,
                    &format!("{}/{id}/release", on(&team, &machine)),
                    None,
                )
                .await?;
            outln!("released #{id}");
            Ok(())
        }
        "start" => {
            let (team, machine) = machine_ref(&positional(&mut args, "<team>/<machine>")?)?;
            let id = number(&positional(&mut args, "task number")?)?;
            let mode = take_flag(&mut args, "--mode")?;
            let message = take_flag(&mut args, "--message")?;
            let attach = take_switch(&mut args, "--attach");
            done(&args)?;
            let mut body = json!({});
            if let Some(mode) = mode {
                body["mode"] = json!(mode);
            }
            if let Some(message) = message {
                body["message"] = json!(message);
            }
            let thread = session
                .request(
                    reqwest::Method::POST,
                    &format!("{}/{id}/start", on(&team, &machine)),
                    Some(body),
                )
                .await?;
            let thread = s(&thread, "id").to_owned();
            if attach {
                errln!("thread {thread}");
                return crate::attach::attach(&session, &thread, true, false, None).await;
            }
            outln!("{thread}");
            Ok(())
        }
        other => Err(format!("unknown task command {other:?}")),
    }
}

fn on(team: &str, machine: &str) -> String {
    format!(
        "/api/v1/teams/{}/machines/{}/tasks",
        seg(team),
        seg(machine)
    )
}

fn number(value: &str) -> Result<i64> {
    value
        .trim_start_matches('#')
        .parse()
        .map_err(|_| format!("{value:?} is not a task number"))
}

fn print_rows(rows: &Value, team_wide: bool) {
    if team_wide {
        outln!(
            "{:<7} {:<16} {:<9} {:<8} TITLE",
            "ID",
            "MACHINE",
            "STATE",
            "UNBLOCKS"
        );
    } else {
        outln!("{:<7} {:<9} {:<8} TITLE", "ID", "STATE", "UNBLOCKS");
    }
    for t in rows.as_array().into_iter().flatten() {
        let id = format!("#{}", t["id"]);
        if team_wide {
            outln!(
                "{:<7} {:<16} {:<9} {:<8} {}",
                id,
                s(t, "machine"),
                s(t, "state"),
                t["unblocks"],
                s(t, "title")
            );
        } else {
            outln!(
                "{:<7} {:<9} {:<8} {}",
                id,
                s(t, "state"),
                t["unblocks"],
                s(t, "title")
            );
        }
    }
}

fn print_task(t: &Value) {
    outln!("#{} [{}] {}", t["id"], s(t, "state"), s(t, "title"));
    if !s(t, "detail").is_empty() {
        outln!("{}", s(t, "detail"));
    }
    if let Some(parent) = t["parent"].as_i64() {
        outln!("part of #{parent}");
    }
    let blockers: Vec<String> = t["blocked_by"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|b| format!("#{} ({})", b["id"], s(b, "status")))
        .collect();
    if !blockers.is_empty() {
        outln!("waits on: {}", blockers.join(", "));
    }
    if t["unblocks"].as_i64().unwrap_or(0) > 0 {
        outln!("unblocks {} open tasks", t["unblocks"]);
    }
    if let Some(holder) = t["claimed_by"]
        .as_str()
        .filter(|_| s(t, "status") == "open")
    {
        let stale = if t["claim_stale"] == true {
            ", which has stopped"
        } else {
            ""
        };
        outln!("claimed by thread {holder}{stale}");
    }
    if let Some(note) = t["note"].as_str() {
        outln!("note: {note}");
    }
    outln!("history:");
    for e in t["events"].as_array().into_iter().flatten() {
        let who = match (e["thread"].as_str(), e["user_name"].as_str()) {
            (Some(thread), _) => format!("thread {thread}"),
            (None, Some(name)) => name.to_owned(),
            (None, None) => "a person".to_owned(),
        };
        let what = match s(e, "kind") {
            "created" => "added".to_owned(),
            "claimed" => "claimed".to_owned(),
            "released" => "claim released".to_owned(),
            "closed" => format!("closed as {}", s(&e["detail"], "outcome")),
            other => other.to_owned(),
        };
        outln!("  {} {what} by {who}", utc(e["at_unix"].as_i64()));
    }
}

fn utc(unix: Option<i64>) -> String {
    unix.and_then(|t| jiff::Timestamp::from_second(t).ok())
        .map(|t| t.strftime("%Y-%m-%d %H:%M").to_string())
        .unwrap_or_else(|| "-".into())
}
