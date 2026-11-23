//! Research runs from an operator-configured MCP server (`[research]` in
//! `control.toml`): the market desk's run tools, called from a thread.
//!
//! Two tools, offered only when the operator configures the server:
//! - `compare_venue_prices`: one bounded batch of public reads, pinned
//!   evidence snapshots, an exact decimal calculation and a commit receipt,
//!   all done and stored by the research server;
//! - `verify_research_run`: reopen a run from its pinned snapshots and say
//!   whether its calculation and receipt reproduce.
//!
//! The model never chooses the server: the URL and token are the operator's.
//! The thread's id goes with each comparison (`caller_thread`) so the run on
//! the research side points back at the thread, and the result the journal
//! keeps carries the receipt, so the thread's hash-chained journal pins the
//! run it saw.
//!
//! What the control plane checks itself, rather than trusting the reply:
//! a result that says `saved` must carry a receipt for the same run, with a
//! SHA-256 id; one that does not is an error, never shown as saved.
//!
//! Neither tool changes the thread's machine. A comparison is an outside
//! call ([`Class::Outside`]): its `question` and `polymarket_query` are
//! text the model writes, sent off the control plane to a server that
//! queries public providers with them, so a person approves each one, in
//! every mode, as for any other tool that carries thread text outward. For
//! the same reason a comparison cut short by a restart is never run again
//! ([`Replay::Never`]). A verification sends only a run id the server
//! issued, reads no market data, and runs unasked; it may replay.

use std::path::Path;
use std::time::Duration;

use hearth_mcp_http::{Bearer, Endpoint, McpHttpClient, McpToolCallResult};
use serde_json::{Map, Value, json};
use uuid::Uuid;

use crate::config::ResearchConfig;
use crate::tools::{Class, Outcome, RESULT_CHARS, Replay, Spec};
use crate::{Error, Result};

pub const COMPARE: &str = "compare_venue_prices";
pub const VERIFY: &str = "verify_research_run";
/// Every research tool, by name.
pub const NAMES: [&str; 2] = [COMPARE, VERIFY];

/// The two tool specifications, offered together.
pub fn specs() -> Vec<Spec> {
    vec![
        Spec {
            name: COMPARE,
            description: "Compare BTC perpetual prices on Backpack and Hyperliquid and read matching Polymarket markets, in one bounded batch of public reads. The research server saves pinned evidence and returns exact decimal figures with citations and a commit receipt. Read-only: it places no orders. Quote figures exactly as given in `figures_decimal`, cite the sources it lists, and call the run saved only when the result says `\"saved\": true`.",
            parameters: json!({
                "type": "object",
                "properties": {
                    "question": {"type": "string", "minLength": 1, "maxLength": 500},
                    "polymarket_query": {"type": "string", "minLength": 1, "maxLength": 120}
                },
                "required": ["question"],
                "additionalProperties": false
            }),
            class: Class::Outside,
            changes: false,
            machine: false,
            replay: Replay::Never,
        },
        Spec {
            name: VERIFY,
            description: "Reopen a saved research run by its `run_id`, recompute it from its pinned evidence snapshots, and report whether the calculation and its receipt reproduce. Makes no network reads of market data.",
            parameters: json!({
                "type": "object",
                "properties": {
                    "run_id": {
                        "type": "string",
                        "pattern": "^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$"
                    }
                },
                "required": ["run_id"],
                "additionalProperties": false
            }),
            class: Class::Inside,
            changes: false,
            machine: false,
            replay: Replay::Safe,
        },
    ]
}

/// The configured research server.
#[derive(Clone, Debug)]
pub struct Research {
    client: McpHttpClient,
}

impl Research {
    /// From `[research]`: reads the token file (refusing one others may
    /// read) and checks the endpoint. Fails startup on any problem.
    pub fn from_config(config: &ResearchConfig) -> Result<Self> {
        let token = read_token(&config.token_file)?;
        let bearer = Bearer::new(token).map_err(|e| {
            Error::Invalid(format!(
                "[research] token_file {}: {e}",
                config.token_file.display()
            ))
        })?;
        let endpoint = Endpoint::new(&config.url, config.allow_plain_http)
            .map_err(|e| Error::Invalid(format!("[research] url: {e}")))?
            .with_bearer(bearer)
            .with_timeout(Duration::from_secs(config.timeout_secs));
        // Same provider hearth-mcp-http would install; installing it here
        // first keeps the control plane's one choice in one place.
        crate::tls::install_provider();
        Self::new(endpoint)
    }

    /// From an endpoint already built (tests).
    pub fn new(endpoint: Endpoint) -> Result<Self> {
        let client = McpHttpClient::new(endpoint, "hearth-control", crate::BUILD)
            .map_err(|e| Error::Invalid(format!("[research]: {e}")))?;
        Ok(Self { client })
    }

    /// Run one research tool for `thread`. Every failure is an error
    /// outcome the model reads; none stops the turn.
    pub async fn run(&self, thread: Uuid, tool: &str, arguments: &Value) -> Outcome {
        if !NAMES.contains(&tool) {
            return Outcome::error("an unknown research tool");
        }
        let Some(arguments) = arguments.as_object() else {
            return Outcome::error(format!("{tool} needs an object of arguments"));
        };
        let mut arguments: Map<String, Value> = arguments.clone();
        if tool == COMPARE {
            // The thread is named by the control plane, never by the model.
            arguments.insert("caller_thread".into(), Value::String(thread.to_string()));
        }
        match self.client.call_tool(tool, arguments).await {
            Ok(result) => outcome_of(tool, &result),
            Err(err) => Outcome::error(format!("the research server could not be used: {err}")),
        }
    }
}

/// The outcome for one accepted tool result: its structured content as
/// JSON, after the checks the module comment names.
pub fn outcome_of(tool: &str, result: &McpToolCallResult) -> Outcome {
    if result.is_error {
        return Outcome::error(crate::tools::cut(&result.text, 2_000));
    }
    let Some(value) = result.structured_content.as_ref() else {
        return Outcome::error("the research server returned no structured result");
    };
    let checked = match tool {
        COMPARE => check_comparison(value),
        VERIFY => check_verification(value),
        _ => Err("an unknown research tool"),
    };
    if let Err(why) = checked {
        return Outcome::error(format!("the research server's reply was refused: {why}"));
    }
    let text = value.to_string();
    if text.chars().count() > RESULT_CHARS {
        return Outcome::error(format!(
            "the research server's reply is longer than {RESULT_CHARS} characters"
        ));
    }
    Outcome::ok(text)
}

fn is_sha256(value: &Value) -> bool {
    value
        .as_str()
        .is_some_and(|s| s.len() == 64 && s.bytes().all(|b| b.is_ascii_hexdigit()))
}

/// A receipt names `run_id` and has a SHA-256 id.
fn check_receipt(receipt: &Value, run_id: &str) -> std::result::Result<(), &'static str> {
    if !is_sha256(&receipt["id"]) {
        return Err("the receipt has no SHA-256 id");
    }
    if receipt["run_id"].as_str() != Some(run_id) {
        return Err("the receipt is for another run");
    }
    if !is_sha256(&receipt["output_sha256"]) {
        return Err("the receipt has no output hash");
    }
    Ok(())
}

fn check_comparison(value: &Value) -> std::result::Result<(), &'static str> {
    let saved = value["saved"]
        .as_bool()
        .ok_or("it does not say whether the run was saved")?;
    let run_id = value["envelope"]["run_id"]
        .as_str()
        .ok_or("it names no run")?;
    if saved {
        check_receipt(&value["receipt"], run_id)?;
        if value["envelope"]["receipt_id"] != value["receipt"]["id"] {
            return Err("the figures and the receipt disagree on the receipt id");
        }
    } else if !value["receipt"].is_null() {
        return Err("an unsaved run carries a receipt");
    }
    Ok(())
}

fn check_verification(value: &Value) -> std::result::Result<(), &'static str> {
    let run_id = value["run_id"].as_str().ok_or("it names no run")?;
    value["reproduced"]
        .as_bool()
        .ok_or("it does not say whether the run reproduced")?;
    let saved = value["saved"]
        .as_bool()
        .ok_or("it does not say whether the run was saved")?;
    if saved {
        check_receipt(&value["receipt"], run_id)?;
    } else if value["reproduced"] == Value::Bool(true) {
        return Err("an unsaved run cannot have reproduced");
    }
    Ok(())
}

/// The token, from a file only its owner may read.
fn read_token(path: &Path) -> Result<String> {
    let invalid =
        |why: String| Error::Invalid(format!("[research] token_file {}: {why}", path.display()));
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::metadata(path)
            .map_err(|e| invalid(e.to_string()))?
            .permissions()
            .mode();
        if mode & 0o077 != 0 {
            return Err(invalid(format!(
                "mode {:o} lets others read it; chmod 600 it",
                mode & 0o777
            )));
        }
    }
    Ok(std::fs::read_to_string(path)
        .map_err(|e| invalid(e.to_string()))?
        .trim()
        .to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn result(structured: Value) -> McpToolCallResult {
        McpToolCallResult {
            content: vec![],
            structured_content: Some(structured),
            is_error: false,
            text: String::new(),
        }
    }

    const RUN: &str = "0b9e7a8c-4f3e-4d2a-9c1b-2e5f6a7b8c9d";

    fn saved() -> Value {
        let id = "a".repeat(64);
        json!({
            "saved": true, "reproduced": true, "mismatches": [],
            "receipt": {"id": id, "run_id": RUN, "output_sha256": "b".repeat(64)},
            "envelope": {"run_id": RUN, "receipt_id": id,
                         "figures_decimal": {"difference_bps": "-9.8451"}}
        })
    }

    #[test]
    fn a_saved_comparison_with_its_receipt_is_kept_whole() {
        let outcome = outcome_of(COMPARE, &result(saved()));
        assert!(!outcome.is_error, "{}", outcome.text);
        let kept: Value = serde_json::from_str(&outcome.text).unwrap();
        assert_eq!(
            kept["envelope"]["figures_decimal"]["difference_bps"],
            "-9.8451"
        );
        assert_eq!(kept["receipt"]["run_id"], RUN);
    }

    #[test]
    fn saved_without_a_matching_receipt_is_refused() {
        for (change, why) in [
            (json!({"receipt": null}), "receipt has no SHA-256 id"),
            (
                json!({"receipt": {"id": "x", "run_id": RUN, "output_sha256": "b".repeat(64)}}),
                "SHA-256 id",
            ),
            (
                json!({"receipt": {"id": "a".repeat(64), "run_id": "other", "output_sha256": "b".repeat(64)}}),
                "another run",
            ),
            (
                json!({"envelope": {"run_id": RUN, "receipt_id": "c".repeat(64)}}),
                "disagree",
            ),
        ] {
            let mut reply = saved();
            for (key, value) in change.as_object().unwrap() {
                reply[key] = value.clone();
            }
            let outcome = outcome_of(COMPARE, &result(reply));
            assert!(outcome.is_error, "accepted a reply with {change}");
            assert!(outcome.text.contains(why), "{}", outcome.text);
        }
    }

    #[test]
    fn an_unsaved_comparison_is_kept_as_unsaved_and_may_not_carry_a_receipt() {
        let unsaved = json!({"saved": false, "receipt": null, "envelope": {"run_id": RUN, "receipt_id": null}});
        assert!(!outcome_of(COMPARE, &result(unsaved)).is_error);
        let mut lying = saved();
        lying["saved"] = json!(false);
        assert!(outcome_of(COMPARE, &result(lying)).is_error);
    }

    #[test]
    fn a_tool_error_and_a_missing_structure_are_errors() {
        let mut busy = result(json!({}));
        busy.is_error = true;
        busy.text = "another comparison is running".into();
        let outcome = outcome_of(COMPARE, &busy);
        assert!(outcome.is_error);
        assert_eq!(outcome.text, "another comparison is running");
        let mut empty = result(json!({}));
        empty.structured_content = None;
        assert!(outcome_of(VERIFY, &empty).is_error);
    }

    #[test]
    fn a_verification_must_say_saved_and_reproduced_consistently() {
        let id = "a".repeat(64);
        let good = json!({"run_id": RUN, "saved": true, "reproduced": false, "mismatches": ["snapshot:hyperliquid"],
                          "receipt": {"id": id, "run_id": RUN, "output_sha256": "b".repeat(64)}});
        assert!(!outcome_of(VERIFY, &result(good)).is_error);
        let impossible =
            json!({"run_id": RUN, "saved": false, "reproduced": true, "receipt": null});
        assert!(outcome_of(VERIFY, &result(impossible)).is_error);
        assert!(outcome_of(VERIFY, &result(json!({"run_id": RUN, "saved": true}))).is_error);
    }

    #[test]
    fn a_comparison_waits_for_a_person_and_a_verification_reads_unasked() {
        let specs = specs();
        let spec = |name| specs.iter().find(|s| s.name == name).unwrap();
        assert_eq!(specs.len(), NAMES.len());
        for s in &specs {
            assert!(!s.changes && !s.machine, "{}", s.name);
        }
        assert_eq!(
            spec(COMPARE).class,
            Class::Outside,
            "its text leaves the control plane"
        );
        assert_eq!(spec(COMPARE).replay_on_restart(), Replay::Never);
        assert_eq!(spec(VERIFY).class, Class::Inside);
        assert_eq!(spec(VERIFY).replay_on_restart(), Replay::Safe);
    }
}
