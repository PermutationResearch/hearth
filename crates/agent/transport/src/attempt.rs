//! Provider attempt request/response types for the Tower stack.
//!
//! ## Provenance (Apache-2.0 §4)
//!
//! Derived from nanocodex `crates/nanocodex-service/src/attempt.rs` and
//! `service_error.rs`, pinned at commit
//! `81386c9885c96c91fba235d634e391b198e660f1`
//! (<https://github.com/gakonst/nanocodex>, `MIT OR Apache-2.0`,
//! Copyright (c) 2026 Nanocodex Contributors). Vendored reference source lives
//! at `third_party/nanocodex/`; see its `PROVENANCE.md`.
//!
//! **Modifications from upstream:**
//! - Requests are provider-agnostic chat messages, not OpenAI Responses wire
//!   items; the base service maps them to its provider's format.
//! - The attempt carries a stable idempotency key in Company OS
//!   `CycleKey::as_idempotency_key` format (`{session_id}:{turn}`), reused
//!   verbatim across retries — the resume contract in
//!   `src/company_os/tool_cycle_resume.rs` depends on that reuse.
//! - Error classification replaces upstream's connection-phase enum with
//!   [`BoundaryOutcome`]: what matters for fail-closed recovery is not where a
//!   failure happened but whether the request may have crossed the provider
//!   boundary with an unknown outcome.
//!
//! Ported unchanged: the observer-in-request pattern (the attempt carries its
//! event sink so retry middleware can emit without extra plumbing), and
//! attempt/max-attempt bookkeeping with `prepare_retry`.

use std::time::Duration;

pub use hearth_agent_context::ReasoningItem;
use hearth_agent_core::EventSink;
use hearth_agent_tools::ToolDefinition;
use serde::{Deserialize, Serialize};

use crate::retry::RecoveryCapability;

/// One chat message in provider-agnostic form.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChatMessage {
    pub role: ChatRole,
    pub content: String,
    /// Function calls requested by an assistant message. Empty for ordinary
    /// text and tool-result messages.
    pub tool_calls: Vec<ProviderToolCall>,
    /// Correlation id on a `tool` role result.
    pub tool_call_id: Option<String>,
    /// Private provider continuation state. Adapters replay only items whose
    /// provider tag they understand; this is never assistant-visible text.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub reasoning: Vec<ReasoningItem>,
    /// Byte offsets in `content` where a provider that caches by content
    /// block may start a new block; the block that ends at the last offset
    /// is the one to cache. Empty: the content is one block, as before.
    /// Offsets that are not ascending char boundaries inside the content are
    /// ignored. See [`ChatMessage::content_blocks`].
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub cache_blocks: Vec<usize>,
}

impl ChatMessage {
    /// The same message with cache block offsets.
    #[must_use]
    pub fn with_cache_blocks(mut self, offsets: Vec<usize>) -> Self {
        self.cache_blocks = offsets;
        self
    }

    /// `content` cut at its valid cache block offsets, in order, each with
    /// whether it is the block to cache (the one ending at the last valid
    /// offset). One uncached block when there are no valid offsets.
    #[must_use]
    pub fn content_blocks(&self) -> Vec<(&str, bool)> {
        let mut ends = Vec::new();
        for &end in &self.cache_blocks {
            if end > ends.last().copied().unwrap_or(0)
                && end <= self.content.len()
                && self.content.is_char_boundary(end)
            {
                ends.push(end);
            }
        }
        let mut blocks = Vec::with_capacity(ends.len() + 1);
        let mut start = 0;
        for (i, &end) in ends.iter().enumerate() {
            blocks.push((&self.content[start..end], i + 1 == ends.len()));
            start = end;
        }
        if start < self.content.len() || blocks.is_empty() {
            blocks.push((&self.content[start..], false));
        }
        blocks
    }

    #[must_use]
    pub fn text(role: ChatRole, content: impl Into<String>) -> Self {
        Self {
            role,
            content: content.into(),
            tool_calls: Vec::new(),
            tool_call_id: None,
            reasoning: Vec::new(),
            cache_blocks: Vec::new(),
        }
    }

    #[must_use]
    pub fn assistant_tool_calls(
        content: impl Into<String>,
        tool_calls: Vec<ProviderToolCall>,
    ) -> Self {
        Self {
            role: ChatRole::Assistant,
            content: content.into(),
            tool_calls,
            tool_call_id: None,
            reasoning: Vec::new(),
            cache_blocks: Vec::new(),
        }
    }

    #[must_use]
    pub fn assistant_response(
        content: impl Into<String>,
        tool_calls: Vec<ProviderToolCall>,
        reasoning: Vec<ReasoningItem>,
    ) -> Self {
        Self {
            role: ChatRole::Assistant,
            content: content.into(),
            tool_calls,
            tool_call_id: None,
            reasoning,
            cache_blocks: Vec::new(),
        }
    }

    #[must_use]
    pub fn tool_result(call_id: impl Into<String>, content: impl Into<String>) -> Self {
        Self {
            role: ChatRole::Tool,
            content: content.into(),
            tool_calls: Vec::new(),
            tool_call_id: Some(call_id.into()),
            reasoning: Vec::new(),
            cache_blocks: Vec::new(),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ChatRole {
    System,
    User,
    Assistant,
    Tool,
}

/// One provider-requested function call in provider-agnostic form.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProviderToolCall {
    pub id: String,
    pub name: String,
    /// Raw JSON arguments. Keeping the original string preserves the exact
    /// provider payload across retries and lets invalid JSON become a failed
    /// tool result rather than a transport panic.
    pub arguments: String,
}

/// Provider-reported token usage for one model call, split by billing class.
///
/// Providers price uncached input, cache reads, cache writes, and output
/// differently, so a single total cannot express cost. `input_tokens` is the
/// uncached input only; the prompt size is the sum of the three input fields.
/// Each adapter normalizes its wire format into these classes and leaves a
/// field `None` when the provider did not report it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct TokenUsage {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub input_tokens: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cache_read_input_tokens: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cache_creation_input_tokens: Option<u64>,
    /// All generated tokens, including reasoning tokens.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub output_tokens: Option<u64>,
    /// The reasoning share of `output_tokens`, when the provider reports it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reasoning_output_tokens: Option<u64>,
}

impl TokenUsage {
    #[must_use]
    pub fn is_empty(&self) -> bool {
        *self == Self::default()
    }

    /// Overwrites each field `other` reports. Streaming providers report
    /// usage across several events; later reports are cumulative.
    pub fn merge(&mut self, other: Self) {
        let Self {
            input_tokens,
            cache_read_input_tokens,
            cache_creation_input_tokens,
            output_tokens,
            reasoning_output_tokens,
        } = other;
        self.input_tokens = input_tokens.or(self.input_tokens);
        self.cache_read_input_tokens = cache_read_input_tokens.or(self.cache_read_input_tokens);
        self.cache_creation_input_tokens =
            cache_creation_input_tokens.or(self.cache_creation_input_tokens);
        self.output_tokens = output_tokens.or(self.output_tokens);
        self.reasoning_output_tokens = reasoning_output_tokens.or(self.reasoning_output_tokens);
    }

    /// Full prompt size: uncached input plus cache reads and writes. `None`
    /// when the provider reported no input class at all.
    #[must_use]
    pub fn prompt_tokens(&self) -> Option<u64> {
        let classes = [
            self.input_tokens,
            self.cache_read_input_tokens,
            self.cache_creation_input_tokens,
        ];
        if classes.iter().all(Option::is_none) {
            return None;
        }
        classes
            .into_iter()
            .flatten()
            .try_fold(0u64, u64::checked_add)
    }

    /// Prompt plus output, when both are known.
    #[must_use]
    pub fn total_tokens(&self) -> Option<u64> {
        self.prompt_tokens()?.checked_add(self.output_tokens?)
    }

    /// Normalizes an OpenAI-compatible chat-completions `usage` object.
    /// `prompt_tokens` includes cached input there, so cache reads
    /// (`prompt_tokens_details.cached_tokens`) and OpenRouter's cache writes
    /// (`cache_write_tokens`) are split out of it.
    #[must_use]
    pub fn from_openai_chat(usage: &serde_json::Value) -> Self {
        let details = &usage["prompt_tokens_details"];
        let cache_read = details["cached_tokens"].as_u64();
        let cache_write = details["cache_write_tokens"]
            .as_u64()
            .or_else(|| usage["cache_write_tokens"].as_u64());
        let input = usage["prompt_tokens"].as_u64().map(|prompt| {
            prompt
                .saturating_sub(cache_read.unwrap_or(0))
                .saturating_sub(cache_write.unwrap_or(0))
        });
        Self {
            input_tokens: input,
            cache_read_input_tokens: cache_read,
            cache_creation_input_tokens: cache_write,
            output_tokens: usage["completion_tokens"].as_u64(),
            reasoning_output_tokens: usage["completion_tokens_details"]["reasoning_tokens"]
                .as_u64(),
        }
    }
}

/// Final provider response for one model call.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChatResponse {
    pub message: String,
    /// Empty for a terminal assistant response. Non-empty requests one or more
    /// registered tool calls and requires another model call with results.
    pub tool_calls: Vec<ProviderToolCall>,
    /// Provider-reported total token usage for this call, when available,
    /// including cached input. Feeds the context manager's accounting; `None`
    /// falls back to local estimates.
    pub total_tokens: Option<u64>,
    /// Provider-reported usage. Missing fields remain unknown rather than zero.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provider_usage: Option<ProviderUsage>,
    /// Elapsed time from dispatch start to the first streamed output item.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub time_to_first_token_ms: Option<u64>,
    /// Private reasoning continuation items returned by the provider.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub reasoning: Vec<ReasoningItem>,
    /// Per-billing-class usage behind `total_tokens`.
    #[serde(default, skip_serializing_if = "TokenUsage::is_empty")]
    pub usage: TokenUsage,
    /// The provider reported that generation stopped at its output-token
    /// limit, so `message` and any tool arguments may be incomplete.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub output_truncated: bool,
    /// The provider ended generation early for another reason, so the reply
    /// is not a complete one. `None`: it finished normally (or at the limit,
    /// which `output_truncated` reports).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub output_stop: Option<OutputStop>,
}

/// Why a provider ended a reply early, other than its output-token limit.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", tag = "kind", content = "reason")]
pub enum OutputStop {
    /// The provider interrupted generation, for example for lack of
    /// inference capacity (`insufficient_system_resource`) or because it
    /// aborted the request (`aborted`). Nothing in the reply is complete:
    /// neither its text nor its tool calls may be used. The reason as the
    /// provider reported it.
    Interrupted(String),
    /// The provider's content filter withheld some or all of the output. The
    /// text that came is the provider's; tool arguments may be incomplete.
    Filtered,
}

/// Cache and token counters as reported by the provider, with no inferred hits.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProviderUsage {
    pub input_tokens: Option<u64>,
    pub output_tokens: Option<u64>,
    pub cached_input_tokens: Option<u64>,
    pub cache_miss_input_tokens: Option<u64>,
    pub cache_creation_input_tokens: Option<u64>,
    /// Decimal text preserves the provider's reported value without float rounding.
    pub reported_cost_usd: Option<String>,
}

/// Host-owned identity carried by construction through every provider call
/// and tool admission, so a model call or tool effect can be joined back to
/// the run that caused it without the host re-stitching it from session ids.
///
/// Every field is optional: an embedded or test harness has no run. The
/// transport never interprets these values; it forwards them to the journal,
/// the event stream, and (for the journal) lets the host cross-check them
/// against the scope it already holds.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct TraceContext {
    pub company_id: Option<String>,
    pub run_id: Option<String>,
    pub task_id: Option<String>,
    pub correlation_id: Option<String>,
}

impl TraceContext {
    /// No identity: the embedded/test default.
    #[must_use]
    pub const fn none() -> Self {
        Self {
            company_id: None,
            run_id: None,
            task_id: None,
            correlation_id: None,
        }
    }

    #[must_use]
    pub fn for_run(company_id: impl Into<String>, run_id: impl Into<String>) -> Self {
        Self {
            company_id: Some(company_id.into()),
            run_id: Some(run_id.into()),
            task_id: None,
            correlation_id: None,
        }
    }

    #[must_use]
    pub fn task(mut self, task_id: impl Into<String>) -> Self {
        self.task_id = Some(task_id.into());
        self
    }

    #[must_use]
    pub fn correlation(mut self, correlation_id: impl Into<String>) -> Self {
        self.correlation_id = Some(correlation_id.into());
        self
    }

    /// Whether any identity is present.
    #[must_use]
    pub fn is_bound(&self) -> bool {
        self.run_id.is_some() || self.task_id.is_some() || self.correlation_id.is_some()
    }

    /// Event/receipt projection; omitted fields are absent, not null.
    #[must_use]
    pub fn to_json(&self) -> serde_json::Value {
        let mut object = serde_json::Map::new();
        for (key, value) in [
            ("company_id", &self.company_id),
            ("run_id", &self.run_id),
            ("task_id", &self.task_id),
            ("correlation_id", &self.correlation_id),
        ] {
            if let Some(value) = value {
                object.insert(key.to_owned(), serde_json::Value::String(value.clone()));
            }
        }
        serde_json::Value::Object(object)
    }
}

/// Which tool, if any, the model is asked to call. Adapters map this onto
/// their wire format; a provider without the control falls back to `Auto`.
/// The executor requests `Auto` unless a host policy says otherwise.
#[derive(Default, Clone, Debug, PartialEq, Eq)]
pub enum ToolChoice {
    /// The model decides whether to call a tool.
    #[default]
    Auto,
    /// The model must call some tool.
    Required,
    /// The model must not call a tool.
    None,
    /// The model must call this named tool.
    Named(String),
}

/// One dispatch attempt travelling through the Tower stack.
///
/// Cloneable because `tower::retry` retains a clone for the next attempt; the
/// idempotency key is part of the clone, which is what guarantees its reuse.
#[derive(Clone)]
pub struct ProviderAttempt {
    /// Full conversation for this call; the transport is stateless across
    /// calls, the executor owns history.
    pub messages: Vec<ChatMessage>,
    /// Host-supplied detached results first delivered by this request. The
    /// adapter must claim these inputs atomically with durable dispatch intent;
    /// they are never inferred from model-authored message text.
    pub detached_call_ids: Vec<String>,
    /// Model-visible function definitions for this call.
    pub tools: Vec<ToolDefinition>,
    /// Requested tool-choice mode. Only meaningful when `tools` is non-empty.
    pub tool_choice: ToolChoice,
    /// Trusted recovery capability selected by the executor. The journal
    /// persists this exact value so retry authority and recovery evidence
    /// cannot be configured independently.
    pub recovery_capability: RecoveryCapability,
    /// Stable per-(session, turn) key in `CycleKey` format. REUSED on retry.
    pub idempotency_key: String,
    /// 1-based attempt counter.
    pub attempt: u32,
    pub max_attempts: u32,
    /// Sink for retry/attempt telemetry emitted mid-stack.
    pub events: EventSink,
    /// Host identity for this call. Forwarded, never interpreted.
    pub trace: TraceContext,
}

impl ProviderAttempt {
    /// Advances bookkeeping for the next attempt. Returns `false` when the
    /// attempt budget is exhausted.
    pub fn prepare_retry(&mut self) -> bool {
        if self.attempt >= self.max_attempts {
            return false;
        }
        self.attempt += 1;
        true
    }
}

/// Whether a failed attempt may have crossed the provider boundary.
///
/// This is the load-bearing distinction for fail-closed recovery: retrying a
/// request whose outcome the provider may already have accepted is a duplicate
/// side effect unless the transport can prove deduplication.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BoundaryOutcome {
    /// The request provably never reached the provider (connect/encode
    /// failure). Safe for any transport to retry.
    NotDispatched,
    /// The provider itself reported a terminal failure for this request
    /// (e.g. HTTP 429/5xx response received). The outcome is known — not
    /// accepted — so retry is safe; `permanent` marks failures (4xx-class)
    /// that will not succeed on retry and must surface immediately.
    ProviderRejected { permanent: bool },
    /// The request crossed (or may have crossed) the boundary and no terminal
    /// outcome was observed: send failure mid-flight, stream EOF without a
    /// finish marker, idle timeout. Only an idempotency-and-retrieval-capable
    /// transport may retry this, reusing the exact key; everyone else stops
    /// for reconciliation.
    Ambiguous,
}

/// Typed failure produced by a base provider service.
#[derive(Clone, Debug, thiserror::Error)]
#[error("{message}")]
pub struct TransportError {
    pub message: String,
    pub boundary: BoundaryOutcome,
    /// Server-requested backoff (e.g. `Retry-After`), honoured over local
    /// exponential delay when present.
    pub server_delay: Option<Duration>,
}

impl TransportError {
    #[must_use]
    pub fn not_dispatched(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
            boundary: BoundaryOutcome::NotDispatched,
            server_delay: None,
        }
    }

    #[must_use]
    pub fn provider_rejected(message: impl Into<String>, permanent: bool) -> Self {
        Self {
            message: message.into(),
            boundary: BoundaryOutcome::ProviderRejected { permanent },
            server_delay: None,
        }
    }

    #[must_use]
    pub fn ambiguous(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
            boundary: BoundaryOutcome::Ambiguous,
            server_delay: None,
        }
    }

    #[must_use]
    pub fn with_server_delay(mut self, delay: Duration) -> Self {
        self.server_delay = Some(delay);
        self
    }
}
