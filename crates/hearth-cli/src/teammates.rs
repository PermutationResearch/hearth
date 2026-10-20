//! `hearth teammate …`: named agents with a home machine, a brief and an
//! inbox (docs/plans/teammates.md). Each thread a teammate runs acts as the
//! person who asked.

use serde_json::{Value, json};

use crate::session::Session;
use crate::{Result, done, machine_ref, positional, s, seg, take_flag, take_num};

/// Flags shared by `add` and `edit`, and the field each sets.
const FIELDS: [(&str, &str); 7] = [
    ("--name", "name"),
    ("--brief", "brief"),
    ("--mode", "mode"),
    ("--workdir", "workdir"),
    ("--verify", "verify"),
    ("--model", "model"),
    ("--provider", "provider"),
];

pub async fn teammate(mut args: Vec<String>) -> Result<()> {
    let session = Session::load()?;
    let command = positional(&mut args, "teammate command")?;
    match command.as_str() {
        "list" => {
            let team = positional(&mut args, "team")?;
            done(&args)?;
            let mates = session
                .request(reqwest::Method::GET, &on(&team, ""), None)
                .await?;
            outln!(
                "{:<20} {:<16} {:<8} {:>7}  NOW",
                "HANDLE",
                "HOME",
                "STATUS",
                "WAITING"
            );
            for m in mates.as_array().into_iter().flatten() {
                outln!(
                    "{:<20} {:<16} {:<8} {:>7}  {}",
                    format!("@{}", s(m, "handle")),
                    m["machine"].as_str().unwrap_or("(deleted)"),
                    s(m, "status"),
                    m["waiting"],
                    m["current"]["title"].as_str().unwrap_or("-")
                );
            }
            Ok(())
        }
        "add" => {
            let (team, machine) = machine_ref(&positional(&mut args, "<team>/<machine>")?)?;
            let mut body = fields(&mut args)?;
            let handle = positional(&mut args, "the teammate's handle")?;
            done(&args)?;
            if body.get("brief").is_none() {
                return Err("say what the teammate is for with --brief '…'".into());
            }
            body["handle"] = json!(handle);
            body["machine"] = json!(machine);
            let m = session
                .request(reqwest::Method::POST, &on(&team, ""), Some(body))
                .await?;
            outln!("@{} lives on {}", s(&m, "handle"), s(&m, "machine"));
            Ok(())
        }
        "show" => {
            let team = positional(&mut args, "team")?;
            let handle = positional(&mut args, "handle")?;
            done(&args)?;
            let m = session
                .request(reqwest::Method::GET, &on(&team, &handle), None)
                .await?;
            print_teammate(&m);
            Ok(())
        }
        "edit" => {
            let team = positional(&mut args, "team")?;
            let handle = positional(&mut args, "handle")?;
            let body = fields(&mut args)?;
            done(&args)?;
            session
                .request(reqwest::Method::PATCH, &on(&team, &handle), Some(body))
                .await?;
            outln!("saved");
            Ok(())
        }
        "ask" => {
            let team = positional(&mut args, "team")?;
            let handle = positional(&mut args, "handle")?;
            let title = take_flag(&mut args, "--title")?;
            let attach = crate::take_switch(&mut args, "--attach");
            let message = positional(&mut args, "the ask, quoted")?;
            done(&args)?;
            let mut body = json!({"message": message});
            if let Some(title) = title {
                body["title"] = json!(title);
            }
            let ask = session
                .request(
                    reqwest::Method::POST,
                    &format!("{}/asks", on(&team, &handle)),
                    Some(body),
                )
                .await?;
            match ask["thread"]["id"].as_str() {
                Some(thread) if attach => {
                    errln!("thread {thread}");
                    crate::attach::attach(&session, thread, true, false, None).await
                }
                Some(thread) => {
                    outln!("{thread}");
                    Ok(())
                }
                None => {
                    outln!(
                        "ask {} is {}: @{} is busy and takes it next",
                        ask["id"],
                        s(&ask, "state"),
                        handle.trim_start_matches('@')
                    );
                    Ok(())
                }
            }
        }
        "cancel" => {
            let team = positional(&mut args, "team")?;
            let handle = positional(&mut args, "handle")?;
            let ask = positional(&mut args, "ask id (see `hearth teammate show`)")?;
            done(&args)?;
            session
                .request(
                    reqwest::Method::POST,
                    &format!("{}/asks/{}/cancel", on(&team, &handle), seg(&ask)),
                    None,
                )
                .await?;
            outln!("cancelled");
            Ok(())
        }
        "rm" => {
            let team = positional(&mut args, "team")?;
            let handle = positional(&mut args, "handle")?;
            done(&args)?;
            session
                .request(reqwest::Method::DELETE, &on(&team, &handle), None)
                .await?;
            outln!("removed");
            Ok(())
        }
        other => Err(format!("unknown teammate command {other:?}")),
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

fn on(team: &str, handle: &str) -> String {
    let base = format!("/api/v1/teams/{}/teammates", seg(team));
    match handle.trim_start_matches('@') {
        "" => base,
        h => format!("{base}/{}", seg(h)),
    }
}

fn print_teammate(m: &Value) {
    outln!(
        "@{} ({}) on {}",
        s(m, "handle"),
        s(m, "name"),
        m["machine"].as_str().unwrap_or("(deleted)")
    );
    outln!(
        "status:  {}{}",
        s(m, "status"),
        m["current"]["title"]
            .as_str()
            .map(|t| format!(", on \"{t}\""))
            .unwrap_or_default()
    );
    outln!("brief:   {}", s(m, "brief").lines().next().unwrap_or(""));
    outln!(
        "threads: mode {}, in {}, budget {}{}",
        s(m, "mode"),
        s(m, "workdir"),
        m["token_budget"],
        m["verify"]
            .as_str()
            .map(|v| format!(", checked with `{v}`"))
            .unwrap_or_default()
    );
    outln!("asks:");
    for a in m["asks"].as_array().into_iter().flatten().take(10) {
        outln!(
            "  {:>5} {:<10} {}  {}",
            a["id"],
            s(a, "state"),
            a["asked_by"].as_str().unwrap_or("?"),
            crate::threads::one_line(s(a, "message"), 60)
        );
    }
    outln!("recent work:");
    for w in m["work"].as_array().into_iter().flatten().take(10) {
        outln!("  {}  {:<16} {}", s(w, "id"), s(w, "state"), s(w, "title"));
    }
}
