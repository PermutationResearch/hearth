//! Read-only journal following through the control plane's authenticated SSE endpoint.
use std::io::{self, Write};
use std::time::Duration;

use serde_json::Value;

use crate::{Result, done, positional, seg, session::Session, take_flag};

pub async fn watch(mut args: Vec<String>) -> Result<()> {
    let id = positional(&mut args, "thread id")?;
    let mut after = match take_flag(&mut args, "--after")? {
        Some(value) => value
            .parse::<u64>()
            .map_err(|_| "--after must be a non-negative sequence number")?,
        None => 0,
    };
    done(&args)?;
    let session = Session::load()?;
    let client = crate::session::client()?;
    loop {
        let url = format!(
            "{}/api/v1/threads/{}/events?after={after}",
            session.server.trim_end_matches('/'),
            seg(&id)
        );
        let mut response = client
            .get(&url)
            .bearer_auth(&session.token)
            .send()
            .await
            .map_err(|e| format!("watch: {e}"))?;
        if !response.status().is_success() {
            return Err(format!("watch: {}", response.status()));
        }
        let mut buffer = Vec::new();
        let mut event_type = String::new();
        let mut data = String::new();
        loop {
            let chunk = match response.chunk().await {
                Ok(Some(chunk)) => chunk,
                Ok(None) => break,
                Err(error) if error.is_timeout() => break,
                Err(error) => return Err(format!("watch stream: {error}")),
            };
            buffer.extend_from_slice(&chunk);
            while let Some(end) = buffer.iter().position(|b| *b == b'\n') {
                let mut line: Vec<u8> = buffer.drain(..=end).collect();
                line.pop();
                if line.last() == Some(&b'\r') {
                    line.pop();
                }
                let line = std::str::from_utf8(&line)
                    .map_err(|e| format!("watch stream: invalid UTF-8: {e}"))?;
                if line.is_empty() {
                    if event_type == "event" {
                        let event: Value =
                            serde_json::from_str(&data).map_err(|e| format!("watch event: {e}"))?;
                        let seq = event["seq"]
                            .as_u64()
                            .filter(|seq| *seq > after)
                            .ok_or("watch: invalid event sequence")?;
                        let kind = event["kind"].as_str().ok_or("watch: missing event kind")?;
                        let payload = serde_json::to_string_pretty(&event["payload"])
                            .map_err(|e| e.to_string())?;
                        let rendered = format!("[{seq}] {kind}\n{payload}\n");
                        let safe = crate::threads::escape_controls(&rendered);
                        let mut stdout = io::stdout().lock();
                        stdout
                            .write_all(safe.as_bytes())
                            .and_then(|()| stdout.flush())
                            .map_err(|e| format!("watch output: {e}"))?;
                        after = seq;
                    }
                    event_type.clear();
                    data.clear();
                } else if let Some(value) = line.strip_prefix("event:") {
                    event_type = value.trim_start_matches(' ').to_owned();
                } else if let Some(value) = line.strip_prefix("data:") {
                    if !data.is_empty() {
                        data.push('\n');
                    }
                    data.push_str(value.strip_prefix(' ').unwrap_or(value));
                }
            }
        }
        tokio::time::sleep(Duration::from_secs(1)).await;
    }
}
