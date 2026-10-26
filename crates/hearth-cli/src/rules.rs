//! `hearth rules …`: a team's approval rules (docs/plans/approval-rules.md).
//! Members list them; team admins add and remove them. A rule denies, asks
//! before, or allows a tool's calls, and for `bash` the commands that begin
//! with its words. Rules guard against mistakes; they are not a security
//! boundary, since an agent can run what a rule names through a script it
//! wrote, a variable or another interpreter.

use serde_json::{Value, json};

use crate::session::Session;
use crate::{Result, done, positional, print_json, s, seg, take_flag, take_switch};

pub async fn rules(mut args: Vec<String>) -> Result<()> {
    let session = Session::load()?;
    let command = positional(&mut args, "rules command")?;
    match command.as_str() {
        "list" => {
            let team = positional(&mut args, "<team>")?;
            let as_json = take_switch(&mut args, "--json");
            done(&args)?;
            let listing = session
                .request(reqwest::Method::GET, &on(&team), None)
                .await?;
            if as_json {
                print_json(&listing);
            } else {
                print_rules(&listing);
            }
            Ok(())
        }
        "add" => {
            let team = positional(&mut args, "<team>")?;
            let command = take_flag(&mut args, "--command")?;
            let reason = take_flag(&mut args, "--reason")?.ok_or("missing --reason '<why>'")?;
            let decision = positional(&mut args, "deny, ask or allow")?;
            let tool = positional(&mut args, "<tool>")?;
            done(&args)?;
            let mut body = json!({"decision": decision, "tool": tool, "reason": reason});
            if let Some(command) = command {
                body["command"] = json!(words(&command)?);
            }
            let listing = session
                .request(reqwest::Method::POST, &on(&team), Some(body))
                .await?;
            print_rules(&listing);
            Ok(())
        }
        "remove" | "rm" => {
            let team = positional(&mut args, "<team>")?;
            let id = positional(&mut args, "rule id")?;
            done(&args)?;
            let id: i64 = id
                .trim_start_matches('#')
                .parse()
                .map_err(|_| format!("{id:?} is not a rule id"))?;
            session
                .request(
                    reqwest::Method::DELETE,
                    &format!("{}/{id}", on(&team)),
                    None,
                )
                .await?;
            outln!("Removed rule #{id}. It no longer applies from each thread's next call.");
            Ok(())
        }
        other => Err(format!(
            "unknown rules command {other:?} (see hearth --help)"
        )),
    }
}

fn on(team: &str) -> String {
    format!("/api/v1/teams/{}/approval-rules", seg(team))
}

/// The command as `sh` would split plain words. Anything else is refused,
/// so a rule never holds words the person did not mean.
fn words(command: &str) -> Result<Vec<String>> {
    let words: Vec<String> = command.split_whitespace().map(str::to_owned).collect();
    if words.is_empty() {
        return Err("--command needs at least one word".into());
    }
    if let Some(word) = words.iter().find(|w| !w.chars().all(plain)) {
        return Err(format!(
            "{word:?} is not a plain word: a rule's command is words as `sh` splits them, with no quotes, globs or operators"
        ));
    }
    Ok(words)
}

/// A character `sh` takes literally outside quotes (as the server's
/// matcher for allow rules has it).
fn plain(c: char) -> bool {
    c.is_alphanumeric() || matches!(c, '-' | '_' | '.' | '/' | ':' | ',' | '=' | '+' | '@' | '%')
}

fn print_rules(listing: &Value) {
    let rules = listing["rules"].as_array().cloned().unwrap_or_default();
    if rules.is_empty() {
        outln!("No approval rules: each thread's mode decides its calls.");
        return;
    }
    outln!("{:<7} {:<6} {:<40} REASON", "ID", "RULE", "MATCHES");
    for r in &rules {
        let matches = match r["command"].as_array() {
            Some(words) => format!(
                "{} {}",
                s(r, "tool"),
                words
                    .iter()
                    .filter_map(Value::as_str)
                    .collect::<Vec<_>>()
                    .join(" ")
            ),
            None => format!("every {} call", s(r, "tool")),
        };
        outln!(
            "{:<7} {:<6} {:<40} {}",
            format!("#{}", r["id"]),
            s(r, "decision"),
            matches,
            s(r, "reason")
        );
    }
    outln!(
        "{} of {} rules. Deny beats ask, ask beats allow; an outside tool always waits.",
        listing["used"],
        listing["cap"]
    );
}
