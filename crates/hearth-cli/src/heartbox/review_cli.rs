//! CLI selected review, local exports and verified publication commands.
use super::api;
use crate::{Result, done, positional, print_json, take_flag, take_num, take_switch};
use serde_json::{Value, json};
use std::time::{Duration, Instant};

pub fn handles(command: &str) -> bool {
    matches!(
        command,
        "review"
            | "export"
            | "undo-export"
            | "import"
            | "undo"
            | "publication"
            | "cancel-publication"
            | "reconcile"
    )
}

pub async fn run(command: &str, mut args: Vec<String>) -> Result<()> {
    let _json = take_switch(&mut args, "--json");
    let wait = take_num(&mut args, "--wait-secs")?.unwrap_or(600);
    if !(1..=86400).contains(&wait) {
        return Err("--wait-secs must be between 1 and 86400".into());
    }
    let (tool, fields, waits) = match command {
        "review" => {
            let session = positional(&mut args, "session UUID")?;
            if let Some(review) = take_flag(&mut args, "--review")? {
                done(&args)?;
                (
                    "heartbox_review_status",
                    json!({"session_id":session,"review_id":review}),
                    false,
                )
            } else {
                let id = super::client_id(&mut args)?;
                let mut paths = Vec::new();
                while let Some(path) = take_flag(&mut args, "--path")? {
                    paths.push(path);
                }
                done(&args)?;
                (
                    "heartbox_review",
                    json!({"session_id":session,"id":id,"paths":paths}),
                    true,
                )
            }
        }
        "export" => {
            let session = positional(&mut args, "session UUID")?;
            let review = positional(&mut args, "review UUID")?;
            let output =
                take_flag(&mut args, "--output")?.ok_or("export requires --output DEST")?;
            let id = super::client_id(&mut args)?;
            let replace = take_switch(&mut args, "--replace");
            let path = take_flag(&mut args, "--path")?;
            let side = take_flag(&mut args, "--side")?;
            done(&args)?;
            let mut fields = json!({"session_id":session,"review_id":review,"id":id,"output":output,"replace":replace});
            if let Some(path) = path {
                fields["path"] = json!(path);
            }
            if let Some(side) = side {
                fields["side"] = json!(side);
            }
            ("heartbox_export", fields, false)
        }
        "undo-export" => {
            let id = positional(&mut args, "export UUID")?;
            done(&args)?;
            ("heartbox_undo_export", json!({"id":id}), false)
        }
        "import" => {
            let session = positional(&mut args, "session UUID")?;
            let review = positional(&mut args, "review UUID")?;
            let project =
                take_flag(&mut args, "--project")?.ok_or("import requires --project NAME")?;
            let id = super::client_id(&mut args)?;
            done(&args)?;
            (
                "heartbox_import",
                json!({"session_id":session,"review_id":review,"project":project,"id":id}),
                true,
            )
        }
        "undo" => {
            let session = positional(&mut args, "session UUID")?;
            let publication = positional(&mut args, "publication UUID")?;
            let id = super::client_id(&mut args)?;
            done(&args)?;
            (
                "heartbox_undo",
                json!({"session_id":session,"publication_id":publication,"id":id}),
                true,
            )
        }
        _ => {
            let session = positional(&mut args, "session UUID")?;
            let publication = positional(&mut args, "publication UUID")?;
            done(&args)?;
            let tool = match command {
                "cancel-publication" => "heartbox_publication_cancel",
                "reconcile" => "heartbox_publication_reconcile",
                _ => "heartbox_publication_status",
            };
            (
                tool,
                json!({"session_id":session,"publication_id":publication}),
                command == "reconcile",
            )
        }
    };
    if fields.get("id").is_some() {
        errln!("Heartbox {command} ID: {}", api::id(&fields, "id")?);
    }
    let mut reply = api::call(tool, &fields).await?;
    if tool == "heartbox_review" {
        reply = super::wait_for(tool, &fields, reply, Duration::from_secs(wait)).await?;
        if let Err(error) = super::completed(&reply, tool) {
            print_json(&reply);
            return Err(error);
        }
        reply = api::call(
            "heartbox_review_status",
            &json!({"session_id":fields["session_id"],"review_id":fields["id"]}),
        )
        .await?;
    } else if waits {
        let publication = fields
            .get("id")
            .unwrap_or(&fields["publication_id"])
            .clone();
        reply = wait_publication(
            &fields["session_id"],
            &publication,
            reply,
            Duration::from_secs(wait),
        )
        .await?;
        print_json(&reply);
        if reply["state"] != "published" {
            return Err("publication did not publish; retained evidence is available through publication status".into());
        }
        return Ok(());
    }
    print_json(&reply);
    Ok(())
}

async fn wait_publication(
    session: &Value,
    id: &Value,
    mut reply: Value,
    timeout: Duration,
) -> Result<Value> {
    let started = Instant::now();
    loop {
        let state = reply["state"]
            .as_str()
            .ok_or("publication response lacks state")?;
        if matches!(
            state,
            "uncertain" | "published" | "not_published" | "rejected" | "conflict" | "cancelled"
        ) {
            return Ok(reply);
        }
        if !matches!(state, "queued" | "preparing" | "verified" | "reconciling") {
            return Err(format!(
                "unexpected publication state {state}; inspect session {session} publication {id}"
            ));
        }
        let expired = || {
            format!(
                "wait expired; inspect session {session} publication {id}; server work was not replayed"
            )
        };
        let remaining = timeout.checked_sub(started.elapsed()).ok_or_else(expired)?;
        tokio::time::sleep(Duration::from_millis(250).min(remaining)).await;
        let remaining = timeout.checked_sub(started.elapsed()).ok_or_else(expired)?;
        reply = tokio::time::timeout(
            remaining,
            api::call(
                "heartbox_publication_status",
                &json!({"session_id":session,"publication_id":id}),
            ),
        )
        .await
        .map_err(|_| expired())?
        .map_err(|e| {
            format!("{e}; inspect session {session} publication {id}; request was not replayed")
        })?;
    }
}
