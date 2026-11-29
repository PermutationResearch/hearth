//! Governed code-mode protocol core — nanocodex adoption Phase 5, bead
//! `hsm-nanocodex-governed-code-mode-b5l`.
//!
//! ## Provenance (Apache-2.0 §4)
//!
//! Derived from nanocodex `crates/nanocodex-tools/src/code_mode/`
//! (`protocol.rs`, `mod.rs` wire/pragma/cell subset), pinned at commit
//! `81386c9885c96c91fba235d634e391b198e660f1`
//! (<https://github.com/gakonst/nanocodex>, `MIT OR Apache-2.0`,
//! Copyright (c) 2026 Nanocodex Contributors). The vendored reference source
//! lives in Company OS at `third_party/nanocodex/`, not in Hearth.
//!
//! This is a sans-I/O core: it does not run code or execute tools. A future
//! executor must provide an isolated runtime, durable per-call journaling,
//! gateway admission, approval handling, resource limits and reconciliation.
//! The host must stop continuation on `requires_reconciliation` and journal
//! policy and projection evidence before forwarding a result to the runtime.
//! The text truncation helper is not a bound on total program output.
//! The v3 result schema adds evidence to the upstream wire and is not byte
//! compatible. v2 is the Company OS executor protocol; Hearth has no prior
//! implementation. The vendored upstream is in Company OS, not here.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::{
    CleanupStatus, ToolExecution, ToolOutcome, ToolPolicy, ToolPolicyDecision,
    ToolPolicyDisposition, ToolProjectionFact,
};

/// Maximum bytes of one protocol line's content (upstream
/// `MAX_PROTOCOL_LINE_BYTES`). Upstream reads `cap + 1` bytes through
/// `read_until`, counting the newline, so line *content* of `cap` bytes or
/// more is rejected and content up to `cap - 1` bytes passes. The decoder
/// below preserves that exact boundary.
pub const MAX_PROTOCOL_LINE_BYTES: usize = 8 * 1024 * 1024;
pub const CODE_MODE_TOOL_RESULT_SCHEMA: &str = "hsm.code_mode_tool_result.v3";

/// Upstream `MAX_JS_SAFE_INTEGER`: pragma numbers must survive a JS runtime.
const MAX_JS_SAFE_INTEGER: u64 = (1_u64 << 53) - 1;

/// Upstream `EXEC_PRAGMA_PREFIX`.
const EXEC_PRAGMA_PREFIX: &str = "// @exec:";

// ---------------------------------------------------------------------------
// Framing
// ---------------------------------------------------------------------------

/// Errors from the line protocol.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum ProtocolError {
    #[error("local code-mode protocol line exceeded 8 MiB")]
    LineTooLong,
    #[error("local code-mode host ended before a result")]
    EndedMidLine,
    #[error("failed to encode a protocol message: {0}")]
    Encode(String),
}

/// Encodes one protocol message as a newline-terminated JSON line
/// (upstream `write_json_line`, minus the pipe).
///
/// # Errors
///
/// [`ProtocolError::Encode`] if the value cannot be serialized.
pub fn encode_protocol_line(value: &impl Serialize) -> Result<Vec<u8>, ProtocolError> {
    let mut encoded =
        serde_json::to_vec(value).map_err(|error| ProtocolError::Encode(error.to_string()))?;
    encoded.push(b'\n');
    Ok(encoded)
}

/// Byte-push decoder for the newline-delimited protocol (upstream
/// `read_protocol_line` as a sans-I/O state machine).
///
/// Push transport bytes with [`ProtocolLineDecoder::extend`]; pop complete
/// lines with [`ProtocolLineDecoder::next_line`]. A line whose content
/// reaches the 8 MiB cap without a newline poisons the decoder (the sticky
/// error mirrors upstream's fatal `InvalidData`). At transport EOF call
/// [`ProtocolLineDecoder::finish`]: leftover bytes without a terminating
/// newline are an error, exactly as upstream treats a read that does not end
/// with `\n`.
#[derive(Debug, Default)]
pub struct ProtocolLineDecoder {
    buffer: Vec<u8>,
    poisoned: bool,
}

impl ProtocolLineDecoder {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Feeds bytes, limiting both individual lines and total queued data.
    /// Drain complete lines between feeds. Oversized input poisons the decoder
    /// before it is copied into the buffer.
    pub fn extend(&mut self, bytes: &[u8]) {
        if self.poisoned {
            return;
        }
        if bytes.len() > MAX_PROTOCOL_LINE_BYTES.saturating_sub(self.buffer.len()) {
            self.poisoned = true;
            return;
        }
        let mut remainder = self
            .buffer
            .iter()
            .rposition(|&b| b == b'\n')
            .map_or(self.buffer.len(), |pos| self.buffer.len() - pos - 1);
        for &byte in bytes {
            if byte == b'\n' {
                remainder = 0;
            } else {
                remainder += 1;
                if remainder >= MAX_PROTOCOL_LINE_BYTES {
                    self.poisoned = true;
                    return;
                }
            }
        }
        self.buffer.extend_from_slice(bytes);
    }

    /// Pops the next complete line's content (newline stripped), if any.
    ///
    /// # Errors
    ///
    /// [`ProtocolError::LineTooLong`] once accumulated content reaches the
    /// cap with no newline; the error is sticky.
    pub fn next_line(&mut self) -> Result<Option<Vec<u8>>, ProtocolError> {
        if self.poisoned {
            return Err(ProtocolError::LineTooLong);
        }
        if let Some(position) = self.buffer.iter().position(|&byte| byte == b'\n') {
            if position >= MAX_PROTOCOL_LINE_BYTES {
                self.poisoned = true;
                return Err(ProtocolError::LineTooLong);
            }
            let mut line: Vec<u8> = self.buffer.drain(..=position).collect();
            line.pop();
            return Ok(Some(line));
        }
        if self.buffer.len() >= MAX_PROTOCOL_LINE_BYTES {
            self.poisoned = true;
            return Err(ProtocolError::LineTooLong);
        }
        Ok(None)
    }

    /// Closes the stream: leftover unterminated bytes are an error.
    ///
    /// # Errors
    ///
    /// [`ProtocolError::EndedMidLine`] if bytes remain without a newline.
    pub fn finish(self) -> Result<(), ProtocolError> {
        if self.poisoned {
            return Err(ProtocolError::LineTooLong);
        }
        if self.buffer.is_empty() {
            Ok(())
        } else {
            Err(ProtocolError::EndedMidLine)
        }
    }
}

// ---------------------------------------------------------------------------
// Wire types (versioned evidence extends the upstream protocol)
// ---------------------------------------------------------------------------

/// Host-bound `execute` message starting a cell (upstream `ExecuteMessage`).
#[derive(Debug, Serialize)]
pub struct ExecuteMessage<'a> {
    #[serde(rename = "type")]
    kind: &'static str,
    pub cell_id: u64,
    pub source: &'a str,
    pub tools: Vec<Value>,
    pub stored: BTreeMap<String, Value>,
}

impl<'a> ExecuteMessage<'a> {
    #[must_use]
    pub fn new(
        cell_id: u64,
        source: &'a str,
        tools: Vec<Value>,
        stored: BTreeMap<String, Value>,
    ) -> Self {
        Self {
            kind: "execute",
            cell_id,
            source,
            tools,
            stored,
        }
    }
}

/// Host-bound `tool_result` message answering a nested call (upstream
/// `ToolResultMessage`).
#[derive(Debug, Serialize)]
pub struct ToolResultMessage {
    #[serde(rename = "type")]
    kind: &'static str,
    pub cell_id: u64,
    pub id: u64,
    pub value: Value,
    pub evidence_schema: &'static str,
    pub success: bool,
    pub outcome: ToolOutcome,
    pub cleanup: CleanupStatus,
    pub requires_reconciliation: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tool_policy: Option<ToolPolicyDecision>,
    pub projection_facts: Vec<ToolProjectionFact>,
}

impl ToolResultMessage {
    /// Only for calls that own no cleanup work; failures can have partial effects.
    #[must_use]
    pub fn new(cell_id: u64, id: u64, value: Value, success: bool) -> Self {
        let outcome = if success {
            ToolOutcome::Succeeded
        } else {
            ToolOutcome::Failed
        };
        Self::with_evidence(cell_id, id, value, outcome, CleanupStatus::NotRequired)
    }

    #[must_use]
    pub fn with_evidence(
        cell_id: u64,
        id: u64,
        value: Value,
        outcome: ToolOutcome,
        cleanup: CleanupStatus,
    ) -> Self {
        let success = outcome.success();
        Self {
            kind: "tool_result",
            cell_id,
            id,
            value,
            evidence_schema: CODE_MODE_TOOL_RESULT_SCHEMA,
            success,
            outcome: outcome.clone(),
            cleanup,
            requires_reconciliation: outcome.requires_reconciliation() || !cleanup.is_final(),
            tool_policy: None,
            projection_facts: Vec::new(),
        }
    }

    #[must_use]
    pub fn not_started(cell_id: u64, id: u64, value: Value) -> Self {
        Self::with_evidence(
            cell_id,
            id,
            value,
            ToolOutcome::NotStarted,
            CleanupStatus::NotRequired,
        )
    }

    #[must_use]
    pub fn unknown(cell_id: u64, id: u64, value: Value) -> Self {
        Self::with_evidence(
            cell_id,
            id,
            value,
            ToolOutcome::Unknown,
            CleanupStatus::Unspecified,
        )
    }

    #[must_use]
    pub fn from_execution(cell_id: u64, id: u64, value: Value, execution: &ToolExecution) -> Self {
        let mut result = Self::with_evidence(
            cell_id,
            id,
            value,
            execution.outcome.clone(),
            execution.cleanup,
        );
        result.tool_policy = execution.tool_policy.clone();
        result.projection_facts = execution.projection_facts.clone();
        result.requires_reconciliation = execution.requires_reconciliation();
        result
    }
}

/// Cell-bound runtime events (upstream `RuntimeEvent`; content items opaque).
#[derive(Clone, Debug, Deserialize, PartialEq)]
#[non_exhaustive]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum RuntimeEvent {
    ToolCall {
        cell_id: u64,
        id: u64,
        name: String,
        input: Value,
    },
    Notify {
        cell_id: u64,
        text: String,
    },
    Yielded {
        cell_id: u64,
        #[serde(default)]
        content: Vec<Value>,
    },
    Done {
        cell_id: u64,
        #[serde(default)]
        content: Vec<Value>,
        #[serde(default)]
        stored: BTreeMap<String, Value>,
    },
    Error {
        cell_id: u64,
        message: String,
        #[serde(default)]
        content: Vec<Value>,
        #[serde(default)]
        stored: BTreeMap<String, Value>,
    },
}

impl RuntimeEvent {
    #[must_use]
    pub fn cell_id(&self) -> u64 {
        match self {
            Self::ToolCall { cell_id, .. }
            | Self::Notify { cell_id, .. }
            | Self::Yielded { cell_id, .. }
            | Self::Done { cell_id, .. }
            | Self::Error { cell_id, .. } => *cell_id,
        }
    }
}

// ---------------------------------------------------------------------------
// exec pragma + wait arguments (faithful ports)
// ---------------------------------------------------------------------------

/// Parsed `exec` source: the JavaScript to run plus optional pragma overrides.
#[derive(Debug, PartialEq, Eq)]
pub struct ParsedExecSource {
    pub code: String,
    pub yield_time_ms: Option<u64>,
    pub max_output_tokens: Option<usize>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct ExecPragma {
    #[serde(default)]
    yield_time_ms: Option<u64>,
    #[serde(default)]
    max_output_tokens: Option<usize>,
}

/// Parses `exec` input: raw JS, optionally led by a
/// `// @exec: {"yield_time_ms": …, "max_output_tokens": …}` pragma line
/// (upstream `parse_exec_source`, unchanged rules and messages).
///
/// # Errors
///
/// A human-readable refusal exactly matching upstream's cases: empty source,
/// pragma without following code, non-JSON/non-object pragma, unsupported
/// keys, and out-of-JS-safe-integer values.
pub fn parse_exec_source(input: &str) -> Result<ParsedExecSource, String> {
    if input.trim().is_empty() {
        return Err(
            "exec expects raw JavaScript source text (non-empty). Provide JS only, optionally with first-line `// @exec: {\"yield_time_ms\": 10000, \"max_output_tokens\": 1000}`."
                .to_owned(),
        );
    }
    let mut source = ParsedExecSource {
        code: input.to_owned(),
        yield_time_ms: None,
        max_output_tokens: None,
    };
    let mut lines = input.splitn(2, '\n');
    let first_line = lines.next().unwrap_or_default();
    let rest = lines.next().unwrap_or_default();
    let Some(pragma) = first_line.trim_start().strip_prefix(EXEC_PRAGMA_PREFIX) else {
        return Ok(source);
    };
    if rest.trim().is_empty() {
        return Err(
            "exec pragma must be followed by JavaScript source on subsequent lines".to_owned(),
        );
    }
    let directive = pragma.trim();
    if directive.is_empty() {
        return Err(
            "exec pragma must be a JSON object with supported fields `yield_time_ms` and `max_output_tokens`"
                .to_owned(),
        );
    }
    let value: Value = serde_json::from_str(directive).map_err(|error| {
        format!(
            "exec pragma must be valid JSON with supported fields `yield_time_ms` and `max_output_tokens`: {error}"
        )
    })?;
    let object = value.as_object().ok_or_else(|| {
        "exec pragma must be a JSON object with supported fields `yield_time_ms` and `max_output_tokens`"
            .to_owned()
    })?;
    if let Some(key) = object
        .keys()
        .find(|key| !matches!(key.as_str(), "yield_time_ms" | "max_output_tokens"))
    {
        return Err(format!(
            "exec pragma only supports `yield_time_ms` and `max_output_tokens`; got `{key}`"
        ));
    }
    let pragma: ExecPragma = serde_json::from_value(value).map_err(|error| {
        format!(
            "exec pragma fields `yield_time_ms` and `max_output_tokens` must be non-negative safe integers: {error}"
        )
    })?;
    if pragma
        .yield_time_ms
        .is_some_and(|yield_time_ms| yield_time_ms > MAX_JS_SAFE_INTEGER)
    {
        return Err(
            "exec pragma field `yield_time_ms` must be a non-negative safe integer".to_owned(),
        );
    }
    if pragma.max_output_tokens.is_some_and(|max_output_tokens| {
        u64::try_from(max_output_tokens).map_or(true, |max_output_tokens| {
            max_output_tokens > MAX_JS_SAFE_INTEGER
        })
    }) {
        return Err(
            "exec pragma field `max_output_tokens` must be a non-negative safe integer".to_owned(),
        );
    }
    rest.clone_into(&mut source.code);
    source.yield_time_ms = pragma.yield_time_ms;
    source.max_output_tokens = pragma.max_output_tokens;
    Ok(source)
}

/// `wait` tool arguments (upstream `WaitArguments`, unchanged rules).
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WaitArguments {
    pub cell_id: String,
    #[serde(default)]
    pub yield_time_ms: Option<u64>,
    #[serde(default)]
    pub max_tokens: Option<usize>,
    #[serde(default)]
    pub terminate: bool,
}

impl WaitArguments {
    /// Parses the `wait` call's JSON arguments.
    ///
    /// # Errors
    ///
    /// Upstream-shaped message on malformed arguments.
    pub fn parse(input: &str) -> Result<Self, String> {
        serde_json::from_str(input)
            .map_err(|error| format!("failed to parse wait arguments: {error}"))
    }

    /// Parses the textual cell id (upstream parses to `u64` separately).
    ///
    /// # Errors
    ///
    /// Upstream-shaped message on a non-numeric id.
    pub fn numeric_cell_id(&self) -> Result<u64, String> {
        self.cell_id
            .parse::<u64>()
            .map_err(|error| format!("invalid exec cell ID `{}`: {error}", self.cell_id))
    }
}

// ---------------------------------------------------------------------------
// Cell registry + session state machine
// ---------------------------------------------------------------------------

/// Allocates monotonically increasing cell ids (upstream `CellRegistry`).
#[derive(Debug)]
pub struct CellRegistry {
    next_cell_id: u64,
}

impl Default for CellRegistry {
    fn default() -> Self {
        Self { next_cell_id: 1 }
    }
}

impl CellRegistry {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    pub fn allocate_cell_id(&mut self) -> Result<u64, CellProtocolError> {
        let cell_id = self.next_cell_id;
        self.next_cell_id = self
            .next_cell_id
            .checked_add(1)
            .ok_or(CellProtocolError::CellIdExhausted)?;
        Ok(cell_id)
    }
}

/// An admitted call can only be constructed by a session after an allow decision.
#[derive(Clone, Debug, PartialEq)]
pub struct AdmittedCall {
    id: u64,
    name: String,
    input: Value,
    decision: ToolPolicyDecision,
}
impl AdmittedCall {
    pub fn id(&self) -> u64 {
        self.id
    }
    pub fn name(&self) -> &str {
        &self.name
    }
    pub fn input(&self) -> &Value {
        &self.input
    }
    pub fn decision(&self) -> &ToolPolicyDecision {
        &self.decision
    }
}

/// What the embedder must do in response to one accepted runtime event.
#[derive(Clone, Debug, PartialEq)]
#[non_exhaustive]
pub enum CellAction {
    /// The decision and call must still be durably admitted by the host.
    DispatchNestedCall(AdmittedCall),
    /// No call was started; the host handles approval or refusal and journals it.
    NotStarted {
        id: u64,
        name: String,
        input: Value,
        decision: ToolPolicyDecision,
    },
    /// Surface a notification to the operator/model.
    Notify { text: String },
    /// The cell yielded partial output and is still running.
    Yielded { content: Vec<Value> },
    /// Terminal: script completed. `stored` must be merged into the shared
    /// stored-values map (upstream extends on success).
    Completed {
        content: Vec<Value>,
        stored: BTreeMap<String, Value>,
    },
    /// Terminal: script failed. `stored` must STILL be merged (upstream
    /// extends stored on script error too — values survive a failed cell).
    ScriptFailed {
        message: String,
        content: Vec<Value>,
        stored: BTreeMap<String, Value>,
    },
}

/// Protocol violations that end the session (upstream `HostFailure` cases).
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum CellProtocolError {
    #[error("local code-mode cell IDs exhausted")]
    CellIdExhausted,
    #[error("local code-mode host returned cell {got} while executing cell {expected}")]
    CellIdMismatch { expected: u64, got: u64 },
    #[error("local code-mode host produced an event after the cell terminal")]
    EventAfterTerminal,
    #[error("local code-mode cell ended before a result")]
    EndedBeforeResult,
}

/// Pure per-cell protocol session: feed it decoded [`RuntimeEvent`]s, act on
/// the returned [`CellAction`]s. Enforces cell-identity and single-terminal
/// exactly as upstream's `drive_cell` loop does, without owning any I/O.
#[derive(Debug)]
pub struct CellSession {
    cell_id: u64,
    terminal_seen: bool,
}

impl CellSession {
    #[must_use]
    pub fn new(cell_id: u64) -> Self {
        Self {
            cell_id,
            terminal_seen: false,
        }
    }

    #[must_use]
    pub fn cell_id(&self) -> u64 {
        self.cell_id
    }

    #[must_use]
    pub fn is_terminal(&self) -> bool {
        self.terminal_seen
    }

    /// Accepts one runtime event.
    ///
    /// # Errors
    ///
    /// [`CellProtocolError`] on a foreign cell id or an event after the
    /// terminal; both are fatal, matching upstream host-failure semantics.
    pub fn on_event(
        &mut self,
        event: RuntimeEvent,
        policy: &impl ToolPolicy,
    ) -> Result<CellAction, CellProtocolError> {
        let got = event.cell_id();
        if got != self.cell_id {
            return Err(CellProtocolError::CellIdMismatch {
                expected: self.cell_id,
                got,
            });
        }
        if self.terminal_seen {
            return Err(CellProtocolError::EventAfterTerminal);
        }
        Ok(match event {
            RuntimeEvent::ToolCall {
                id, name, input, ..
            } => {
                let decision = policy.decide(&name, &input);
                match decision.disposition {
                    ToolPolicyDisposition::Allow => CellAction::DispatchNestedCall(AdmittedCall {
                        id,
                        name,
                        input,
                        decision,
                    }),
                    ToolPolicyDisposition::Prompt | ToolPolicyDisposition::Deny => {
                        CellAction::NotStarted {
                            id,
                            name,
                            input,
                            decision,
                        }
                    }
                }
            }
            RuntimeEvent::Notify { text, .. } => CellAction::Notify { text },
            RuntimeEvent::Yielded { content, .. } => CellAction::Yielded { content },
            RuntimeEvent::Done {
                content, stored, ..
            } => {
                self.terminal_seen = true;
                CellAction::Completed { content, stored }
            }
            RuntimeEvent::Error {
                message,
                content,
                stored,
                ..
            } => {
                self.terminal_seen = true;
                CellAction::ScriptFailed {
                    message,
                    content,
                    stored,
                }
            }
        })
    }

    /// Closes the event stream: EOF before a terminal is a failure, never an
    /// implicit success (upstream `read_event` on `Ok(None)`).
    ///
    /// # Errors
    ///
    /// [`CellProtocolError::EndedBeforeResult`] when no terminal was seen.
    pub fn on_eof(&self) -> Result<(), CellProtocolError> {
        if self.terminal_seen {
            Ok(())
        } else {
            Err(CellProtocolError::EndedBeforeResult)
        }
    }
}

/// Merges a terminal's stored values into the shared map (upstream
/// `shared_stored.lock().await.extend(stored)` — applied on BOTH terminals).
pub fn merge_stored(shared: &mut BTreeMap<String, Value>, stored: BTreeMap<String, Value>) {
    shared.extend(stored);
}

// ---------------------------------------------------------------------------
// Output token budget
// ---------------------------------------------------------------------------

/// Upstream `DEFAULT_MAX_OUTPUT_TOKENS` / `APPROX_BYTES_PER_TOKEN`.
pub const DEFAULT_MAX_OUTPUT_TOKENS: usize = 10_000;
const APPROX_BYTES_PER_TOKEN: usize = 4;

const fn approx_tokens(bytes: usize) -> usize {
    bytes.saturating_add(APPROX_BYTES_PER_TOKEN - 1) / APPROX_BYTES_PER_TOKEN
}

fn floor_char_boundary(text: &str, target: usize) -> usize {
    let mut boundary = target.min(text.len());
    while !text.is_char_boundary(boundary) {
        boundary = boundary.saturating_sub(1);
    }
    boundary
}

fn ceil_char_boundary(text: &str, target: usize) -> usize {
    let mut boundary = target.min(text.len());
    while !text.is_char_boundary(boundary) {
        boundary = boundary.saturating_add(1);
    }
    boundary
}

/// Keeps the head and tail of `text`, replacing the middle with a count of what
/// was dropped (upstream `truncate_middle`). Cuts land on char boundaries, so a
/// multi-byte character is never split.
fn truncate_middle(text: &str, byte_budget: usize) -> String {
    let left_budget = byte_budget / 2;
    let right_budget = byte_budget.saturating_sub(left_budget);
    let prefix_end = floor_char_boundary(text, left_budget);
    let suffix_start =
        ceil_char_boundary(text, text.len().saturating_sub(right_budget)).max(prefix_end);
    let removed_tokens = approx_tokens(suffix_start.saturating_sub(prefix_end));
    format!(
        "{}…{removed_tokens} tokens truncated…{}",
        &text[..prefix_end],
        &text[suffix_start..]
    )
}

/// Applies the cell's output token budget to rendered text (upstream
/// `truncate_content`, text only).
///
/// Under budget the text is returned unchanged. Over budget it is truncated in
/// the MIDDLE — the head and tail both survive, which is what keeps a script's
/// opening context and its final result/error visible when the noise is in
/// between. The banner states the original token count and total line count so
/// the model knows how much it is not seeing.
#[must_use]
pub fn truncate_output_text(text: &str, max_output_tokens: Option<usize>) -> String {
    let max_output_tokens = max_output_tokens.unwrap_or(DEFAULT_MAX_OUTPUT_TOKENS);
    let byte_budget = max_output_tokens.saturating_mul(APPROX_BYTES_PER_TOKEN);
    if text.len() <= byte_budget {
        return text.to_owned();
    }
    let original_token_count = approx_tokens(text.len());
    let total_lines = text.lines().count();
    let truncated = truncate_middle(text, byte_budget);
    format!(
        "Warning: truncated output (original token count: {original_token_count})\nTotal output lines: {total_lines}\n\n{truncated}"
    )
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn allow(_: &str, _: &Value) -> ToolPolicyDecision {
        ToolPolicyDecision::allow("test", "allowed", "allowed")
    }

    // -- framing --------------------------------------------------------------

    #[test]
    fn encode_and_decode_round_trip_across_split_chunks() {
        let message = ExecuteMessage::new(
            7,
            "console.log(1)",
            vec![json!({"name": "read"})],
            BTreeMap::from([("k".to_owned(), json!(1))]),
        );
        let encoded = encode_protocol_line(&message).unwrap();
        assert_eq!(*encoded.last().unwrap(), b'\n');

        let mut decoder = ProtocolLineDecoder::new();
        let (head, tail) = encoded.split_at(5);
        decoder.extend(head);
        assert_eq!(decoder.next_line().unwrap(), None);
        decoder.extend(tail);
        let line = decoder.next_line().unwrap().expect("complete line");
        let value: Value = serde_json::from_slice(&line).unwrap();
        assert_eq!(value["type"], "execute");
        assert_eq!(value["cell_id"], 7);
        assert_eq!(value["stored"]["k"], 1);
        decoder.finish().unwrap();
    }

    #[test]
    fn decoder_pops_multiple_lines_from_one_chunk() {
        let mut decoder = ProtocolLineDecoder::new();
        decoder.extend(b"{\"a\":1}\n{\"b\":2}\n");
        assert_eq!(decoder.next_line().unwrap().unwrap(), b"{\"a\":1}");
        assert_eq!(decoder.next_line().unwrap().unwrap(), b"{\"b\":2}");
        assert_eq!(decoder.next_line().unwrap(), None);
    }

    #[test]
    fn oversized_line_is_rejected_and_the_error_is_sticky() {
        let mut decoder = ProtocolLineDecoder::new();
        decoder.extend(&vec![b'x'; MAX_PROTOCOL_LINE_BYTES]);
        assert_eq!(decoder.next_line(), Err(ProtocolError::LineTooLong));
        decoder.extend(b"\n{\"ok\":true}\n");
        assert_eq!(decoder.next_line(), Err(ProtocolError::LineTooLong));
    }

    #[test]
    fn content_one_byte_under_the_cap_passes() {
        // Upstream allows content of cap-1 bytes plus the newline (cap bytes
        // read through take(cap+1)); preserve the exact boundary.
        let mut decoder = ProtocolLineDecoder::new();
        decoder.extend(&vec![b'y'; MAX_PROTOCOL_LINE_BYTES - 1]);
        assert_eq!(decoder.next_line().unwrap(), None);
        decoder.extend(b"\n");
        let line = decoder.next_line().unwrap().expect("line at the boundary");
        assert_eq!(line.len(), MAX_PROTOCOL_LINE_BYTES - 1);
    }

    #[test]
    fn eof_mid_line_is_an_error() {
        let mut decoder = ProtocolLineDecoder::new();
        decoder.extend(b"{\"truncated\":");
        assert_eq!(decoder.next_line().unwrap(), None);
        assert_eq!(decoder.finish(), Err(ProtocolError::EndedMidLine));
    }

    // -- wire types -----------------------------------------------------------

    #[test]
    fn wire_messages_serialize_with_upstream_tags() {
        let result = ToolResultMessage::new(3, 9, json!({"ok": true}), true);
        let value = serde_json::to_value(&result).unwrap();
        assert_eq!(
            value,
            json!({"type": "tool_result", "cell_id": 3, "id": 9, "value": {"ok": true},
                "evidence_schema": "hsm.code_mode_tool_result.v3", "success": true,
                "outcome": {"status": "succeeded"}, "cleanup": "not_required", "requires_reconciliation": false, "projection_facts": []})
        );
    }

    #[test]
    fn runtime_events_deserialize_upstream_payloads() {
        let event: RuntimeEvent = serde_json::from_str(
            r#"{"type":"tool_call","cell_id":1,"id":4,"name":"read","input":{"path":"x"}}"#,
        )
        .unwrap();
        assert_eq!(
            event,
            RuntimeEvent::ToolCall {
                cell_id: 1,
                id: 4,
                name: "read".to_owned(),
                input: json!({"path": "x"}),
            }
        );
        // `content`/`stored` default when omitted, as upstream declares.
        let done: RuntimeEvent = serde_json::from_str(r#"{"type":"done","cell_id":1}"#).unwrap();
        assert_eq!(
            done,
            RuntimeEvent::Done {
                cell_id: 1,
                content: Vec::new(),
                stored: BTreeMap::new(),
            }
        );
    }

    // -- pragma ---------------------------------------------------------------

    #[test]
    fn plain_source_passes_through_unchanged() {
        let parsed = parse_exec_source("console.log(1)").unwrap();
        assert_eq!(parsed.code, "console.log(1)");
        assert_eq!(parsed.yield_time_ms, None);
        assert_eq!(parsed.max_output_tokens, None);
    }

    #[test]
    fn valid_pragma_sets_overrides_and_strips_itself() {
        let parsed = parse_exec_source(
            "// @exec: {\"yield_time_ms\": 5000, \"max_output_tokens\": 100}\nconsole.log(2)",
        )
        .unwrap();
        assert_eq!(parsed.code, "console.log(2)");
        assert_eq!(parsed.yield_time_ms, Some(5000));
        assert_eq!(parsed.max_output_tokens, Some(100));
    }

    #[test]
    fn pragma_refusals_match_upstream_cases() {
        assert!(parse_exec_source("   ").is_err());
        assert!(parse_exec_source("// @exec: {\"yield_time_ms\": 1}").is_err());
        assert!(parse_exec_source("// @exec: not-json\ncode()").is_err());
        assert!(parse_exec_source("// @exec: [1]\ncode()").is_err());
        assert!(parse_exec_source("// @exec: {\"nope\": 1}\ncode()").is_err());
        // Above the JS safe-integer bound.
        assert!(
            parse_exec_source("// @exec: {\"yield_time_ms\": 9007199254740992}\ncode()").is_err()
        );
    }

    // -- wait arguments -------------------------------------------------------

    #[test]
    fn wait_arguments_parse_with_defaults_and_reject_unknown_fields() {
        let arguments = WaitArguments::parse(r#"{"cell_id":"12"}"#).unwrap();
        assert_eq!(arguments.numeric_cell_id().unwrap(), 12);
        assert_eq!(arguments.yield_time_ms, None);
        assert!(!arguments.terminate);
        assert!(WaitArguments::parse(r#"{"cell_id":"1","bogus":true}"#).is_err());
        assert!(WaitArguments::parse(r#"{"cell_id":"abc"}"#)
            .unwrap()
            .numeric_cell_id()
            .is_err());
    }

    // -- cell registry + session ----------------------------------------------

    #[test]
    fn cell_ids_start_at_one_and_increase() {
        let mut registry = CellRegistry::new();
        assert_eq!(registry.allocate_cell_id().unwrap(), 1);
        assert_eq!(registry.allocate_cell_id().unwrap(), 2);
    }

    #[test]
    fn a_full_cell_round_trip_produces_ordered_actions() {
        let mut session = CellSession::new(1);
        let call = session
            .on_event(
                RuntimeEvent::ToolCall {
                    cell_id: 1,
                    id: 1,
                    name: "read".to_owned(),
                    input: json!({"path": "f"}),
                },
                &allow,
            )
            .unwrap();
        assert!(matches!(call, CellAction::DispatchNestedCall(ref call) if call.id() == 1));
        let note = session
            .on_event(
                RuntimeEvent::Notify {
                    cell_id: 1,
                    text: "working".to_owned(),
                },
                &allow,
            )
            .unwrap();
        assert_eq!(
            note,
            CellAction::Notify {
                text: "working".to_owned()
            }
        );
        let done = session
            .on_event(
                RuntimeEvent::Done {
                    cell_id: 1,
                    content: vec![json!({"type": "input_text", "text": "42"})],
                    stored: BTreeMap::from([("answer".to_owned(), json!(42))]),
                },
                &allow,
            )
            .unwrap();
        let CellAction::Completed { stored, .. } = done else {
            panic!("expected Completed");
        };
        let mut shared = BTreeMap::from([("existing".to_owned(), json!(0))]);
        merge_stored(&mut shared, stored);
        assert_eq!(shared["answer"], 42);
        assert_eq!(shared["existing"], 0);
        assert!(session.is_terminal());
        session.on_eof().unwrap();
    }

    #[test]
    fn a_foreign_cell_id_is_a_protocol_failure() {
        let mut session = CellSession::new(2);
        let error = session
            .on_event(
                RuntimeEvent::Notify {
                    cell_id: 9,
                    text: "hijack".to_owned(),
                },
                &allow,
            )
            .unwrap_err();
        assert_eq!(
            error,
            CellProtocolError::CellIdMismatch {
                expected: 2,
                got: 9
            }
        );
    }

    #[test]
    fn events_after_the_terminal_are_rejected() {
        let mut session = CellSession::new(1);
        session
            .on_event(
                RuntimeEvent::Done {
                    cell_id: 1,
                    content: Vec::new(),
                    stored: BTreeMap::new(),
                },
                &allow,
            )
            .unwrap();
        let error = session
            .on_event(
                RuntimeEvent::Notify {
                    cell_id: 1,
                    text: "late".to_owned(),
                },
                &allow,
            )
            .unwrap_err();
        assert_eq!(error, CellProtocolError::EventAfterTerminal);
    }

    #[test]
    fn eof_before_a_terminal_is_a_failure_never_a_success() {
        let session = CellSession::new(1);
        assert_eq!(session.on_eof(), Err(CellProtocolError::EndedBeforeResult));
    }

    #[test]
    fn a_script_error_terminal_still_merges_stored_values() {
        // Upstream extends shared stored values on Error too — values written
        // before the failure survive the failed cell.
        let mut session = CellSession::new(1);
        let action = session
            .on_event(
                RuntimeEvent::Error {
                    cell_id: 1,
                    message: "boom".to_owned(),
                    content: Vec::new(),
                    stored: BTreeMap::from([("partial".to_owned(), json!("kept"))]),
                },
                &allow,
            )
            .unwrap();
        let CellAction::ScriptFailed {
            message, stored, ..
        } = action
        else {
            panic!("expected ScriptFailed");
        };
        assert_eq!(message, "boom");
        let mut shared = BTreeMap::new();
        merge_stored(&mut shared, stored);
        assert_eq!(shared["partial"], "kept");
        session.on_eof().unwrap();
    }

    // -- output token budget ---------------------------------------------------

    #[test]
    fn output_under_budget_is_returned_unchanged() {
        let text = "short output";
        assert_eq!(truncate_output_text(text, Some(1000)), text);
    }

    #[test]
    fn output_over_budget_is_truncated_in_the_middle_keeping_head_and_tail() {
        // 2 tokens => 8 byte budget, so head and tail are 4 bytes each.
        let text = "HEADabcdefghijklmnopqrstuvwxyzTAIL";
        let truncated = truncate_output_text(text, Some(2));
        assert!(truncated.starts_with("Warning: truncated output (original token count: 9)"));
        assert!(truncated.contains("Total output lines: 1"));
        assert!(truncated.contains("tokens truncated"));
        // The opening context AND the final result both survive — that is the
        // point of truncating the middle rather than the tail.
        assert!(truncated.contains("HEAD"), "head lost: {truncated}");
        assert!(truncated.ends_with("TAIL"), "tail lost: {truncated}");
    }

    #[test]
    fn truncation_never_splits_a_multibyte_character() {
        // Every char is 4 bytes; a naive byte cut would slice one in half and
        // produce invalid UTF-8 (or panic on slicing).
        let text = "😀😀😀😀😀😀😀😀😀😀";
        let truncated = truncate_output_text(text, Some(3));
        assert!(truncated.contains("tokens truncated"));
        // Round-trips as valid UTF-8 by construction (String), and the
        // surviving edges are whole emoji.
        assert!(truncated.contains('😀'));
    }

    #[test]
    fn the_default_budget_matches_upstream() {
        assert_eq!(DEFAULT_MAX_OUTPUT_TOKENS, 10_000);
        // 10k tokens * 4 bytes: a 40k-byte output is exactly at the edge.
        let at_edge = "x".repeat(40_000);
        assert_eq!(truncate_output_text(&at_edge, None), at_edge);
        let over = "x".repeat(40_001);
        assert!(truncate_output_text(&over, None).contains("truncated output"));
    }

    #[test]
    fn policy_is_applied_before_any_dispatch() {
        let policy = |name: &str, _: &Value| match name {
            "read" => ToolPolicyDecision::allow("test", "allow", "read"),
            "write" => ToolPolicyDecision::prompt("test", "ask", "write", "approval-1"),
            _ => ToolPolicyDecision::deny("test", "deny", "outside"),
        };
        let mut session = CellSession::new(1);
        for (id, name, expected) in [
            (1, "read", ToolPolicyDisposition::Allow),
            (2, "write", ToolPolicyDisposition::Prompt),
            (3, "send", ToolPolicyDisposition::Deny),
        ] {
            let action = session
                .on_event(
                    RuntimeEvent::ToolCall {
                        cell_id: 1,
                        id,
                        name: name.into(),
                        input: json!({"id": id}),
                    },
                    &policy,
                )
                .unwrap();
            match action {
                CellAction::DispatchNestedCall(call) => {
                    assert_eq!(expected, ToolPolicyDisposition::Allow);
                    assert_eq!(call.id(), id);
                    assert_eq!(call.decision().disposition, expected);
                }
                CellAction::NotStarted { decision, .. } => {
                    assert_ne!(expected, ToolPolicyDisposition::Allow);
                    assert_eq!(decision.disposition, expected);
                }
                _ => panic!("unexpected action"),
            }
        }
    }

    #[test]
    fn execution_evidence_survives_the_wire() {
        let mut execution = ToolExecution::unknown("unknown");
        execution.tool_policy = Some(ToolPolicyDecision::allow("test", "allow", "allowed"));
        execution
            .projection_facts
            .push(ToolProjectionFact::VersionedRead {
                resource_key: "x".into(),
                generation: 7,
            });
        let value = serde_json::to_value(ToolResultMessage::from_execution(
            1,
            2,
            json!(null),
            &execution,
        ))
        .unwrap();
        assert_eq!(value["requires_reconciliation"], true);
        assert_eq!(value["tool_policy"]["disposition"], "allow");
        assert_eq!(value["projection_facts"][0]["generation"], 7);
    }

    #[test]
    fn excessive_feed_is_rejected_before_buffering() {
        let mut decoder = ProtocolLineDecoder::new();
        let input = vec![b'x'; MAX_PROTOCOL_LINE_BYTES * 2];
        decoder.extend(&input);
        assert!(decoder.buffer.is_empty());
        assert_eq!(decoder.next_line(), Err(ProtocolError::LineTooLong));
    }
}
