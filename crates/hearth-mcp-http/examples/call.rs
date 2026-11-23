//! Call one tool on a live MCP server and print the result as JSON.
//!
//! ```sh
//! cargo run -p hearth-mcp-http --example call -- \
//!   http://127.0.0.1:8131/mcp ~/.market-desk/hearth-mcp.token \
//!   compare_venue_prices '{"question":"How does BTC compare?"}'
//! ```
//!
//! With `list` in place of a tool name it prints the tool names instead.
//! A plain `http` URL to a non-loopback host needs `ALLOW_PLAIN_HTTP=1`.

use std::time::{Duration, Instant};

use hearth_mcp_http::{Bearer, Endpoint, McpHttpClient};
use serde_json::{Value, json};

#[tokio::main(flavor = "current_thread")]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let [url, token_file, tool, rest @ ..] = args.as_slice() else {
        return Err("usage: call <url> <token-file> <tool|list> [json-arguments]".into());
    };
    let token = std::fs::read_to_string(token_file)?.trim().to_owned();
    let endpoint = Endpoint::new(url, std::env::var_os("ALLOW_PLAIN_HTTP").is_some())?
        .with_bearer(Bearer::new(token)?)
        .with_timeout(Duration::from_secs(60));
    let client = McpHttpClient::new(endpoint, "hearth-mcp-http-example", "1")?;
    let started = Instant::now();
    let printed = if tool == "list" {
        let names: Vec<String> = client
            .list_tools()
            .await?
            .into_iter()
            .map(|t| t.name)
            .collect();
        json!({"tools": names})
    } else {
        let arguments: Value = match rest.first() {
            Some(text) => serde_json::from_str(text)?,
            None => json!({}),
        };
        let arguments = arguments
            .as_object()
            .ok_or("arguments must be a JSON object")?
            .clone();
        let result = client.call_tool(tool, arguments).await?;
        json!({"is_error": result.is_error, "structured": result.structured_content, "text": result.text})
    };
    println!(
        "{}",
        json!({"elapsed_ms": started.elapsed().as_millis(), "result": printed})
    );
    Ok(())
}
