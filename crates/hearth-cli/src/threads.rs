//! `hearth thread …`: start the machine's agent, follow it, and decide the
//! calls it waits on. Threads are named by id (`hearth thread list` shows
//! them); the agent's whole definition is the `new` command line.

use serde_json::{Value, json};

use crate::session::Session;
use crate::{Result, done, machine_ref, positional, print_json, s, seg, take_flag, take_num};

pub async fn thread(mut args: Vec<String>) -> Result<()> {
    let session = Session::load()?;
    let command = positional(&mut args, "thread command")?;
    match command.as_str() {
        "new" => {
            let (team, machine) = machine_ref(&positional(&mut args, "<team>/<machine>")?)?;
            let mut body = json!({});
            for (flag, key) in [
                ("--mode", "mode"),
                ("--workdir", "workdir"),
                ("--verify", "verify"),
                ("--model", "model"),
                ("--title", "title"),
            ] {
                if let Some(v) = take_flag(&mut args, flag)? {
                    body[key] = json!(v);
                }
            }
            if let Some(budget) = take_num(&mut args, "--budget")? {
                body["token_budget"] = json!(budget);
            }
            let attach = crate::take_switch(&mut args, "--attach");
            let message = positional(&mut args, "the task, quoted")?;
            done(&args)?;
            body["message"] = json!(message);
            let thread = session
                .request(
                    reqwest::Method::POST,
                    &format!(
                        "/api/v1/teams/{}/machines/{}/threads",
                        seg(&team),
                        seg(&machine)
                    ),
                    Some(body),
                )
                .await?;
            let id = s(&thread, "id").to_owned();
            if attach {
                eprintln!("thread {id}");
                return crate::attach::attach(&session, &id, true, false, None).await;
            }
            println!("{id}");
            Ok(())
        }
        "list" => {
            let (team, machine) = machine_ref(&positional(&mut args, "<team>/<machine>")?)?;
            done(&args)?;
            let threads = session
                .request(
                    reqwest::Method::GET,
                    &format!(
                        "/api/v1/teams/{}/machines/{}/threads",
                        seg(&team),
                        seg(&machine)
                    ),
                    None,
                )
                .await?;
            println!(
                "{:<36}  {:<16} {:<5} {:>9}  TITLE",
                "ID", "STATE", "MODE", "TOKENS"
            );
            for t in threads.as_array().into_iter().flatten() {
                println!(
                    "{:<36}  {:<16} {:<5} {:>9}  {}",
                    s(t, "id"),
                    s(t, "state"),
                    s(t, "mode"),
                    t["tokens_used"],
                    s(t, "title")
                );
            }
            Ok(())
        }
        "show" => {
            let id = positional(&mut args, "thread id")?;
            done(&args)?;
            print_json(
                &session
                    .request(reqwest::Method::GET, &path(&id, ""), None)
                    .await?,
            );
            Ok(())
        }
        "attach" => {
            let id = positional(&mut args, "thread id")?;
            let follow = crate::take_switch(&mut args, "--follow");
            done(&args)?;
            crate::attach::attach(&session, &id, true, follow, None).await
        }
        "send" => {
            let id = positional(&mut args, "thread id")?;
            let attach = crate::take_switch(&mut args, "--attach");
            let text = positional(&mut args, "the message, quoted")?;
            done(&args)?;
            let messages = path(&id, "/messages");
            let send = session.request(
                reqwest::Method::POST,
                &messages,
                Some(json!({"text": text})),
            );
            if attach {
                let then: crate::attach::Then = Box::pin(async move { send.await.map(|_| ()) });
                return crate::attach::attach(&session, &id, false, false, Some(then)).await;
            }
            send.await.map(|_| ())
        }
        "calls" => {
            let id = positional(&mut args, "thread id")?;
            done(&args)?;
            let calls = session
                .request(reqwest::Method::GET, &path(&id, "/tool-calls"), None)
                .await?;
            println!(
                "{:<28} {:<17} {:<8} {:<11}  ARGUMENTS",
                "CALL", "STATE", "CLASS", "TOOL"
            );
            for c in calls.as_array().into_iter().flatten() {
                println!(
                    "{:<28} {:<17} {:<8} {:<11}  {}",
                    s(c, "call_id"),
                    s(c, "state"),
                    s(c, "class"),
                    s(c, "tool"),
                    one_line(&c["arguments"].to_string(), 80)
                );
            }
            Ok(())
        }
        "approve" | "deny" => {
            let id = positional(&mut args, "thread id")?;
            let call = positional(&mut args, "call id (see `hearth thread calls`)")?;
            let attach = crate::take_switch(&mut args, "--attach");
            done(&args)?;
            let decision = path(&id, &format!("/tool-calls/{}/{command}", seg(&call)));
            let decide = session.request(reqwest::Method::POST, &decision, None);
            if attach {
                let then: crate::attach::Then = Box::pin(async move { decide.await.map(|_| ()) });
                return crate::attach::attach(&session, &id, false, false, Some(then)).await;
            }
            decide.await?;
            println!(
                "{}",
                if command == "approve" {
                    "approved"
                } else {
                    "denied"
                }
            );
            Ok(())
        }
        "mode" => {
            let id = positional(&mut args, "thread id")?;
            let mode = positional(&mut args, "auto or ask")?;
            done(&args)?;
            let thread = session
                .request(
                    reqwest::Method::PATCH,
                    &path(&id, ""),
                    Some(json!({"mode": mode})),
                )
                .await?;
            println!("mode {}", s(&thread, "mode"));
            Ok(())
        }
        "budget" => {
            let id = positional(&mut args, "thread id")?;
            let value = positional(&mut args, "tokens, or `none`")?;
            done(&args)?;
            let budget = match value.as_str() {
                "none" => Value::Null,
                n => json!(
                    n.parse::<u64>()
                        .map_err(|_| format!("{n:?} is not a number of tokens"))?
                ),
            };
            let thread = session
                .request(
                    reqwest::Method::PATCH,
                    &path(&id, ""),
                    Some(json!({"token_budget": budget})),
                )
                .await?;
            println!(
                "budget {} ({} used)",
                thread["token_budget"], thread["tokens_used"]
            );
            Ok(())
        }
        "cancel" => {
            let id = positional(&mut args, "thread id")?;
            done(&args)?;
            session
                .request(reqwest::Method::POST, &path(&id, "/cancel"), None)
                .await?;
            println!("cancelled");
            Ok(())
        }
        other => Err(format!("unknown thread command {other:?}")),
    }
}

fn path(id: &str, rest: &str) -> String {
    format!("/api/v1/threads/{}{rest}", seg(id))
}

/// The first line of `text`, at most `chars` characters.
pub fn one_line(text: &str, chars: usize) -> String {
    let line = text.lines().next().unwrap_or("");
    let mut out: String = line.chars().take(chars).collect();
    if line.chars().count() > chars || text.lines().nth(1).is_some() {
        out.push('…');
    }
    out
}
