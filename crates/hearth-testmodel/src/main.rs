//! `hearth-testmodel`: run the scripted model server as a process, for smoke
//! tests that drive a real control plane.
//!
//!   hearth-testmodel --script replies.json [--listen 127.0.0.1:0] [--record requests.jsonl]
//!
//! `replies.json` is a JSON array of replies (see the library's `Reply`). It
//! prints `listening http://<addr>/v1` and serves until killed.

use std::net::SocketAddr;
use std::path::PathBuf;
use std::process::ExitCode;

use hearth_testmodel::{Reply, ScriptedModel};

const USAGE: &str = "usage: hearth-testmodel --script FILE [--listen ADDR] [--record FILE]";

#[tokio::main(flavor = "current_thread")]
async fn main() -> ExitCode {
    match run().await {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("hearth-testmodel: {error}");
            ExitCode::FAILURE
        }
    }
}

async fn run() -> Result<(), String> {
    let mut script = None;
    let mut listen: SocketAddr = ([127, 0, 0, 1], 0).into();
    let mut record = None;
    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        let mut value = || {
            args.next()
                .ok_or_else(|| format!("{arg} needs a value\n{USAGE}"))
        };
        match arg.as_str() {
            "--script" => script = Some(PathBuf::from(value()?)),
            "--listen" => listen = value()?.parse().map_err(|e| format!("--listen: {e}"))?,
            "--record" => record = Some(PathBuf::from(value()?)),
            _ => return Err(USAGE.to_owned()),
        }
    }
    let script = script.ok_or_else(|| USAGE.to_owned())?;
    let text =
        std::fs::read_to_string(&script).map_err(|e| format!("{}: {e}", script.display()))?;
    let replies: Vec<Reply> =
        serde_json::from_str(&text).map_err(|e| format!("{}: {e}", script.display()))?;
    let server = ScriptedModel::serve(listen, replies, record)
        .await
        .map_err(|e| e.to_string())?;
    println!("listening {}", server.base_url());
    std::future::pending::<()>().await;
    Ok(())
}
