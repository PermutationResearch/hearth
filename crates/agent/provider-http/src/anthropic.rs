use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;
use std::task::{Context, Poll};
use std::time::Duration;

use hearth_agent_transport::tower::Service;
use hearth_agent_transport::{
    ChatResponse, ChatRole, ProviderAttempt, ProviderToolCall, ProviderUsage, ReasoningItem,
    TokenUsage, TransportError,
};
use serde_json::{json, Value};

use crate::generic::{
    reported_cost_usd, GenericHttpConfig, GenericHttpModel, HttpCodec, HttpResponseMode,
    ProviderDispatchJournal, ProviderStreamEvent,
};

#[derive(Clone)]
pub struct AnthropicConfig {
    pub base_url: String,
    pub api_key: String,
    pub model: String,
    pub request_timeout: Duration,
    pub max_output_tokens: u32,
    pub api_version: String,
    /// Requests prompt caching: a breakpoint on the system prompt (which
    /// also covers the tool definitions rendered before it) and automatic
    /// caching of the growing conversation. Disable for gateways that reject
    /// `cache_control`, such as the legacy Bedrock integration.
    pub prompt_cache: bool,
}

impl AnthropicConfig {
    #[must_use]
    pub fn new(
        base_url: impl Into<String>,
        api_key: impl Into<String>,
        model: impl Into<String>,
        request_timeout: Duration,
    ) -> Self {
        Self {
            base_url: base_url.into(),
            api_key: api_key.into(),
            model: model.into(),
            request_timeout,
            max_output_tokens: 4096,
            api_version: "2023-06-01".into(),
            prompt_cache: true,
        }
    }

    #[must_use]
    pub fn with_prompt_cache(mut self, enabled: bool) -> Self {
        self.prompt_cache = enabled;
        self
    }

    fn transport(&self) -> Result<GenericHttpConfig, TransportError> {
        GenericHttpConfig::new(
            format!("{}/messages", self.base_url.trim_end_matches('/')),
            self.request_timeout,
        )
        .with_header("x-api-key", &self.api_key)?
        .with_header("anthropic-version", &self.api_version)
    }
}

impl std::fmt::Debug for AnthropicConfig {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("AnthropicConfig")
            .field("base_url", &self.base_url)
            .field("api_key", &"[redacted]")
            .field("model", &self.model)
            .field("request_timeout", &self.request_timeout)
            .field("max_output_tokens", &self.max_output_tokens)
            .field("api_version", &self.api_version)
            .field("prompt_cache", &self.prompt_cache)
            .finish()
    }
}

#[derive(Clone)]
struct AnthropicCodec {
    model: String,
    max_output_tokens: u32,
    prompt_cache: bool,
}

/// The codec as the fuzz targets drive it.
#[cfg(fuzzing)]
pub(crate) fn fuzz_codec() -> impl HttpCodec {
    AnthropicCodec {
        model: "fuzz".into(),
        max_output_tokens: 1024,
        prompt_cache: false,
    }
}

impl HttpCodec for AnthropicCodec {
    #[allow(clippy::excessive_nesting, reason = "provider wire-format encoder")]
    fn encode(&self, attempt: &ProviderAttempt) -> Result<Vec<u8>, String> {
        let system = attempt
            .messages
            .iter()
            .filter(|message| message.role == ChatRole::System)
            .map(|message| message.content.as_str())
            .collect::<Vec<_>>()
            .join("\n\n");
        let cached = self
            .prompt_cache
            .then(|| crate::generic::cached_message(&attempt.messages))
            .flatten();
        let messages = attempt
            .messages
            .iter()
            .enumerate()
            .filter(|(_, message)| message.role != ChatRole::System)
            .map(|(index, message)| match message.role {
                // A message cut into cache blocks (Hearth's thread memory
                // view) keeps the blocks the next turn shares.
                ChatRole::User => match &cached {
                    Some((at, blocks)) if *at == index => {
                        json!({"role": "user", "content": blocks})
                    }
                    _ => json!({"role": "user", "content": message.content}),
                },
                ChatRole::Assistant
                    if message.tool_calls.is_empty() && message.reasoning.is_empty() =>
                {
                    json!({"role": "assistant", "content": message.content})
                }
                ChatRole::Assistant => {
                    let mut content = Vec::new();
                    for item in message
                        .reasoning
                        .iter()
                        .filter(|item| item.provider == "anthropic" && item.kind == "thinking")
                    {
                        let mut block = json!({
                            "type": "thinking",
                            "thinking": item.content,
                        });
                        if let Some(signature) = &item.signature {
                            block["signature"] = Value::String(signature.clone());
                        }
                        content.push(block);
                    }
                    if !message.content.is_empty() {
                        content.push(json!({"type": "text", "text": message.content}));
                    }
                    for call in &message.tool_calls {
                        let input: Value = serde_json::from_str(&call.arguments)
                            .unwrap_or_else(|_| Value::String(call.arguments.clone()));
                        content.push(json!({
                            "type": "tool_use",
                            "id": call.id,
                            "name": call.name,
                            "input": input,
                        }));
                    }
                    json!({"role": "assistant", "content": content})
                }
                ChatRole::Tool => json!({
                    "role": "user",
                    "content": [{
                        "type": "tool_result",
                        "tool_use_id": message.tool_call_id,
                        "content": message.content,
                    }]
                }),
                ChatRole::System => unreachable!("system filtered above"),
            })
            .collect::<Vec<_>>();
        let mut body = json!({
            "model": self.model,
            "max_tokens": self.max_output_tokens,
            "system": system,
            "messages": messages,
            "tools": attempt.tools.iter().map(|tool| json!({
                "name": tool.name,
                "description": tool.description,
                "input_schema": tool.parameters,
            })).collect::<Vec<_>>(),
            "stream": true,
        });
        if self.prompt_cache {
            // Tools render before system, so this breakpoint caches both; the
            // top-level marker moves with the conversation tail each turn.
            if !system.is_empty() {
                body["system"] = json!([{
                    "type": "text",
                    "text": system,
                    "cache_control": {"type": "ephemeral"},
                }]);
            }
            body["cache_control"] = json!({"type": "ephemeral"});
        }
        serde_json::to_vec(&body).map_err(|error| error.to_string())
    }

    #[allow(clippy::excessive_nesting, reason = "provider wire-format decoder")]
    fn decode(&self, response: &[u8]) -> Result<ChatResponse, String> {
        let parsed: Value = serde_json::from_slice(response).map_err(|error| error.to_string())?;
        let content = parsed["content"]
            .as_array()
            .ok_or_else(|| "Anthropic response lacks content array".to_owned())?;
        let mut texts = Vec::new();
        let mut tool_calls = Vec::new();
        let mut reasoning = Vec::new();
        for block in content {
            match block["type"].as_str() {
                Some("text") => {
                    if let Some(text) = block["text"].as_str() {
                        texts.push(text);
                    }
                }
                Some("tool_use") => {
                    let id = block["id"]
                        .as_str()
                        .filter(|value| !value.is_empty())
                        .ok_or_else(|| "Anthropic tool_use lacks id".to_owned())?;
                    let name = block["name"]
                        .as_str()
                        .filter(|value| !value.is_empty())
                        .ok_or_else(|| "Anthropic tool_use lacks name".to_owned())?;
                    tool_calls.push(ProviderToolCall {
                        id: id.into(),
                        name: name.into(),
                        arguments: serde_json::to_string(&block["input"])
                            .map_err(|error| error.to_string())?,
                    });
                }
                Some("thinking") => {
                    let thinking = block["thinking"].as_str().unwrap_or_default();
                    if !thinking.is_empty() || block["signature"].as_str().is_some() {
                        reasoning.push(ReasoningItem {
                            provider: "anthropic".into(),
                            kind: "thinking".into(),
                            content: thinking.to_owned(),
                            signature: block["signature"].as_str().map(str::to_owned),
                        });
                    }
                }
                _ => {}
            }
        }
        let usage = anthropic_usage(&parsed["usage"]);
        Ok(ChatResponse {
            message: texts.join(""),
            tool_calls,
            total_tokens: usage.total_tokens(),
            provider_usage: Some(ProviderUsage {
                input_tokens: parsed["usage"]["input_tokens"].as_u64(),
                output_tokens: parsed["usage"]["output_tokens"].as_u64(),
                cached_input_tokens: parsed["usage"]["cache_read_input_tokens"].as_u64(),
                cache_miss_input_tokens: None,
                cache_creation_input_tokens: parsed["usage"]["cache_creation_input_tokens"]
                    .as_u64(),
                reported_cost_usd: reported_cost_usd(&parsed["usage"]),
            }),
            time_to_first_token_ms: None,
            reasoning,
            usage,
            output_truncated: parsed["stop_reason"].as_str() == Some("max_tokens"),
            output_stop: None,
        })
    }

    fn response_mode(&self) -> HttpResponseMode {
        HttpResponseMode::ServerSentEvents
    }

    #[allow(clippy::excessive_nesting, reason = "provider streaming decoder")]
    fn decode_sse(
        &self,
        event: Option<&str>,
        data: &str,
    ) -> Result<Vec<ProviderStreamEvent>, String> {
        let parsed: Value = serde_json::from_str(data).map_err(|error| error.to_string())?;
        let kind = event
            .or_else(|| parsed["type"].as_str())
            .unwrap_or_default();
        match kind {
            "message_start" => Ok(vec![ProviderStreamEvent::Usage {
                usage: anthropic_usage(&parsed["message"]["usage"]),
                input_tokens: parsed["message"]["usage"]["input_tokens"].as_u64(),
                output_tokens: parsed["message"]["usage"]["output_tokens"].as_u64(),
                total_tokens: None,
                cached_input_tokens: parsed["message"]["usage"]["cache_read_input_tokens"].as_u64(),
                cache_miss_input_tokens: None,
                cache_creation_input_tokens: parsed["message"]["usage"]
                    ["cache_creation_input_tokens"]
                    .as_u64(),
                reported_cost_usd: reported_cost_usd(&parsed["message"]["usage"]),
            }]),
            "content_block_start" => {
                let index = parsed["index"]
                    .as_u64()
                    .ok_or_else(|| "content block start lacks index".to_owned())?
                    as usize;
                match parsed["content_block"]["type"].as_str() {
                    Some("text") => Ok(parsed["content_block"]["text"]
                        .as_str()
                        .filter(|text| !text.is_empty())
                        .map(|text| vec![ProviderStreamEvent::TextDelta(text.to_owned())])
                        .unwrap_or_default()),
                    Some("tool_use") => Ok(vec![ProviderStreamEvent::ToolCallDelta {
                        index,
                        id: parsed["content_block"]["id"].as_str().map(str::to_owned),
                        name: parsed["content_block"]["name"].as_str().map(str::to_owned),
                        arguments: {
                            let input = &parsed["content_block"]["input"];
                            if input.is_null()
                                || input.as_object().is_some_and(serde_json::Map::is_empty)
                            {
                                String::new()
                            } else {
                                serde_json::to_string(input).map_err(|error| error.to_string())?
                            }
                        },
                    }]),
                    Some("thinking") => Ok(vec![ProviderStreamEvent::ReasoningDelta {
                        index,
                        provider: "anthropic".into(),
                        kind: "thinking".into(),
                        content: parsed["content_block"]["thinking"]
                            .as_str()
                            .unwrap_or_default()
                            .to_owned(),
                        signature: parsed["content_block"]["signature"]
                            .as_str()
                            .map(str::to_owned),
                    }]),
                    _ => Ok(Vec::new()),
                }
            }
            "content_block_delta" => {
                let index = parsed["index"]
                    .as_u64()
                    .ok_or_else(|| "content block delta lacks index".to_owned())?
                    as usize;
                match parsed["delta"]["type"].as_str() {
                    Some("text_delta") => Ok(vec![ProviderStreamEvent::TextDelta(
                        parsed["delta"]["text"]
                            .as_str()
                            .unwrap_or_default()
                            .to_owned(),
                    )]),
                    Some("input_json_delta") => Ok(vec![ProviderStreamEvent::ToolCallDelta {
                        index,
                        id: None,
                        name: None,
                        arguments: parsed["delta"]["partial_json"]
                            .as_str()
                            .unwrap_or_default()
                            .to_owned(),
                    }]),
                    Some("thinking_delta") => Ok(vec![ProviderStreamEvent::ReasoningDelta {
                        index,
                        provider: "anthropic".into(),
                        kind: "thinking".into(),
                        content: parsed["delta"]["thinking"]
                            .as_str()
                            .unwrap_or_default()
                            .to_owned(),
                        signature: None,
                    }]),
                    Some("signature_delta") => Ok(vec![ProviderStreamEvent::ReasoningDelta {
                        index,
                        provider: "anthropic".into(),
                        kind: "thinking".into(),
                        content: String::new(),
                        signature: parsed["delta"]["signature"].as_str().map(str::to_owned),
                    }]),
                    _ => Ok(Vec::new()),
                }
            }
            "message_delta" => {
                let mut events = vec![ProviderStreamEvent::Usage {
                    usage: anthropic_usage(&parsed["usage"]),
                    input_tokens: parsed["usage"]["input_tokens"].as_u64(),
                    output_tokens: parsed["usage"]["output_tokens"].as_u64(),
                    total_tokens: None,
                    cached_input_tokens: parsed["usage"]["cache_read_input_tokens"].as_u64(),
                    cache_miss_input_tokens: None,
                    cache_creation_input_tokens: parsed["usage"]["cache_creation_input_tokens"]
                        .as_u64(),
                    reported_cost_usd: reported_cost_usd(&parsed["usage"]),
                }];
                if parsed["delta"]["stop_reason"].as_str() == Some("max_tokens") {
                    events.push(ProviderStreamEvent::OutputTruncated);
                }
                Ok(events)
            }
            "message_stop" => Ok(vec![ProviderStreamEvent::Done]),
            "error" => Err(format!("provider stream error: {}", parsed["error"])),
            _ => Ok(Vec::new()),
        }
    }
}

/// Anthropic reports `input_tokens` as the uncached remainder, with cache
/// reads and writes in their own fields, so the classes map one to one.
fn anthropic_usage(usage: &Value) -> TokenUsage {
    TokenUsage {
        input_tokens: usage["input_tokens"].as_u64(),
        cache_read_input_tokens: usage["cache_read_input_tokens"].as_u64(),
        cache_creation_input_tokens: usage["cache_creation_input_tokens"].as_u64(),
        output_tokens: usage["output_tokens"].as_u64(),
        reasoning_output_tokens: None,
    }
}

#[derive(Clone)]
pub struct AnthropicModel(GenericHttpModel<AnthropicCodec>);

impl AnthropicModel {
    pub fn new(config: AnthropicConfig) -> Result<Self, TransportError> {
        let transport = config.transport()?;
        Ok(Self(GenericHttpModel::new(
            transport,
            AnthropicCodec {
                model: config.model,
                max_output_tokens: config.max_output_tokens,
                prompt_cache: config.prompt_cache,
            },
        )?))
    }

    pub fn with_journal(
        config: AnthropicConfig,
        journal: Arc<dyn ProviderDispatchJournal>,
    ) -> Result<Self, TransportError> {
        let transport = config.transport()?;
        Ok(Self(GenericHttpModel::with_journal(
            transport,
            AnthropicCodec {
                model: config.model,
                max_output_tokens: config.max_output_tokens,
                prompt_cache: config.prompt_cache,
            },
            journal,
        )?))
    }
}

impl Service<ProviderAttempt> for AnthropicModel {
    type Response = ChatResponse;
    type Error = TransportError;
    type Future = Pin<Box<dyn Future<Output = Result<ChatResponse, TransportError>> + Send>>;

    fn poll_ready(&mut self, context: &mut Context<'_>) -> Poll<Result<(), Self::Error>> {
        self.0.poll_ready(context)
    }

    fn call(&mut self, attempt: ProviderAttempt) -> Self::Future {
        self.0.call(attempt)
    }
}

#[cfg(test)]
mod tests {
    use hearth_agent_transport::ChatMessage;

    use super::*;

    fn codec() -> AnthropicCodec {
        AnthropicCodec {
            model: "claude-test".into(),
            max_output_tokens: 16,
            prompt_cache: false,
        }
    }

    fn attempt_with(messages: Vec<ChatMessage>) -> ProviderAttempt {
        let (events, _stream) = hearth_agent_core::EventSink::channel("cache-blocks-test".into());
        ProviderAttempt {
            messages,
            tools: Vec::new(),
            detached_call_ids: Vec::new(),
            tool_choice: hearth_agent_transport::ToolChoice::Auto,
            recovery_capability: hearth_agent_transport::RecoveryCapability::ReconcileOnly,
            idempotency_key: "session-a:7".into(),
            attempt: 1,
            max_attempts: 1,
            events,
            trace: hearth_agent_transport::TraceContext::none(),
        }
    }

    /// A view of two whole blocks and a tail, as Hearth's thread memory sends it.
    fn view_message() -> ChatMessage {
        ChatMessage::text(ChatRole::User, "<chat>\na\nb\n</chat>\n\nquestion")
            .with_cache_blocks(vec![9, 11])
    }

    #[test]
    fn cache_blocks_become_text_blocks_with_one_breakpoint_only_when_caching() {
        let attempt = attempt_with(vec![
            ChatMessage::text(ChatRole::System, "system"),
            view_message(),
            ChatMessage::text(ChatRole::Assistant, "answer"),
        ]);
        let cached = AnthropicCodec {
            prompt_cache: true,
            ..codec()
        };
        let body: Value = serde_json::from_slice(&cached.encode(&attempt).unwrap()).unwrap();
        assert_eq!(
            body["messages"][0]["content"],
            json!([
                {"type": "text", "text": "<chat>\na\n"},
                {"type": "text", "text": "b\n", "cache_control": {"type": "ephemeral"}},
                {"type": "text", "text": "</chat>\n\nquestion"},
            ])
        );
        assert_eq!(body["messages"][1]["content"], "answer");
        let marks = body.to_string().matches("cache_control").count();
        assert_eq!(marks, 3, "system, the view block and the tail: {body}");
        let plain: Value = serde_json::from_slice(&codec().encode(&attempt).unwrap()).unwrap();
        assert_eq!(
            plain["messages"][0]["content"],
            "<chat>\na\nb\n</chat>\n\nquestion"
        );
    }

    #[test]
    fn max_tokens_stop_reason_marks_the_response_truncated() {
        let truncated = codec()
            .decode(br#"{"content":[{"type":"text","text":"partial"}],"stop_reason":"max_tokens","usage":{}}"#)
            .unwrap();
        assert!(truncated.output_truncated);
        let complete = codec()
            .decode(br#"{"content":[{"type":"text","text":"done"}],"stop_reason":"end_turn","usage":{}}"#)
            .unwrap();
        assert!(!complete.output_truncated);
    }

    #[test]
    fn streamed_max_tokens_stop_reason_emits_truncation() {
        let events = codec()
            .decode_sse(
                Some("message_delta"),
                r#"{"delta":{"stop_reason":"max_tokens"},"usage":{"output_tokens":16}}"#,
            )
            .unwrap();
        assert!(
            events.contains(&ProviderStreamEvent::OutputTruncated),
            "{events:?}"
        );
        let events = codec()
            .decode_sse(
                Some("message_delta"),
                r#"{"delta":{"stop_reason":"end_turn"},"usage":{"output_tokens":3}}"#,
            )
            .unwrap();
        assert!(!events.contains(&ProviderStreamEvent::OutputTruncated));
    }
}
