//! Create a journal-bound app and receive its initial ingest grant.
use crate::session::Session;
use crate::{Result, done, positional, print_json, seg, take_flag};
use serde_json::json;

pub async fn app(mut args: Vec<String>) -> Result<()> {
    let command = positional(&mut args, "app command")?;
    if command != "new" {
        return Err("expected `hearth app new`".into());
    }
    let name = positional(&mut args, "app name")?;
    let team = take_flag(&mut args, "--team")?.ok_or("select a team with --team")?;
    let thread =
        take_flag(&mut args, "--thread")?.ok_or("select a journal thread with --thread")?;
    done(&args)?;
    let result = Session::load()?
        .request(
            reqwest::Method::POST,
            &format!("/api/v1/teams/{}/apps", seg(&team)),
            Some(json!({"name":name,"thread_id":thread})),
        )
        .await?;
    print_json(&result);
    Ok(())
}
