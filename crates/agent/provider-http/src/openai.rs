use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;
use std::task::{Context, Poll};
use std::time::Duration;

use hearth_agent_transport::tower::Service;
use hearth_agent_transport::{
    ChatMessage, ChatResponse, ChatRole, OutputStop, ProviderAttempt, ProviderToolCall,
    ProviderUsage, ReasoningItem, TokenUsage, TransportError,
};
use serde_json::json;

use crate::AkvCachePolicy;

use crate::generic::{
    reported_cost_usd, GenericHttpConfig, GenericHttpModel, HttpCodec, HttpResponseMode,
    ProviderDispatchJournal, ProviderStreamEvent, DEFAULT_MAX_ERROR_PREVIEW_BYTES,
    DEFAULT_MAX_REQUEST_BODY_BYTES, DEFAULT_MAX_RESPONSE_BODY_BYTES,
};

#[derive(Clone)]
pub struct OpenAiCompatibleConfig {
    pub base_url: String,
    pub api_key: Option<String>,
    pub model: String,
    /// Optional provider-enforced output ceiling; omitted from legacy requests.
    pub max_output_tokens: Option<u32>,
    pub request_timeout: Duration,
    pub max_request_body_bytes: usize,
    pub max_response_body_bytes: usize,
    pub max_error_preview_bytes: usize,
    /// Anthropic-style prompt caching (Hearth): a breakpoint after the system
    /// prompt, and the top-level marker that follows the conversation's
    /// tail, as OpenRouter accepts for Claude models. Off by default: other
    /// OpenAI-compatible servers cache on their own.
    pub prompt_cache: bool,
    /// Experimental direct KV operations. Enable only for a qualified AKV server.
    pub akv_cache_policy: Option<AkvCachePolicy>,
}

impl OpenAiCompatibleConfig {
    #[must_use]
    pub fn new(
        base_url: impl Into<String>,
        model: impl Into<String>,
        request_timeout: Duration,
    ) -> Self {
        Self {
            base_url: base_url.into(),
            api_key: None,
            model: model.into(),
            max_output_tokens: None,
            request_timeout,
            max_request_body_bytes: DEFAULT_MAX_REQUEST_BODY_BYTES,
            max_response_body_bytes: DEFAULT_MAX_RESPONSE_BODY_BYTES,
            max_error_preview_bytes: DEFAULT_MAX_ERROR_PREVIEW_BYTES,
            prompt_cache: false,
            akv_cache_policy: None,
        }
    }

    #[must_use]
    pub fn with_prompt_cache(mut self, enabled: bool) -> Self {
        self.prompt_cache = enabled;
        self
    }

    #[must_use]
    pub fn with_api_key(mut self, api_key: Option<String>) -> Self {
        self.api_key = api_key;
        self
    }

    /// Request an explicit output ceiling on each Chat Completions call.
    #[must_use]
    pub fn with_max_output_tokens(mut self, tokens: u32) -> Self {
        self.max_output_tokens = Some(tokens);
        self
    }

    /// Explicitly opt into AKV cache operations on a compatible server.
    #[must_use]
    pub fn with_akv_cache_policy(mut self, policy: AkvCachePolicy) -> Self {
        self.akv_cache_policy = Some(policy);
        self
    }

    fn transport(&self) -> Result<GenericHttpConfig, TransportError> {
        if self.max_output_tokens == Some(0) {
            return Err(TransportError::not_dispatched(
                "max_output_tokens must be positive when configured",
            ));
        }
        if self.prompt_cache && self.akv_cache_policy.is_some() {
            return Err(TransportError::not_dispatched(
                "AKV operations cannot be combined with Anthropic-style prompt caching",
            ));
        }
        let mut config = GenericHttpConfig::new(
            format!("{}/chat/completions", self.base_url.trim_end_matches('/')),
            self.request_timeout,
        );
        config.max_request_body_bytes = self.max_request_body_bytes;
        config.max_response_body_bytes = self.max_response_body_bytes;
        config.max_error_preview_bytes = self.max_error_preview_bytes;
        if let Some(api_key) = &self.api_key {
            config = config.with_bearer_token(api_key)?;
        }
        Ok(config)
    }
}

impl std::fmt::Debug for OpenAiCompatibleConfig {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("OpenAiCompatibleConfig")
            .field("base_url", &self.base_url)
            .field("api_key", &self.api_key.as_ref().map(|_| "[redacted]"))
            .field("model", &self.model)
            .field("max_output_tokens", &self.max_output_tokens)
            .field("request_timeout", &self.request_timeout)
            .field("prompt_cache", &self.prompt_cache)
            .field("akv_cache_policy", &self.akv_cache_policy)
            .finish_non_exhaustive()
    }
}

#[derive(Clone)]
struct OpenAiCodec {
    model: String,
    max_output_tokens: Option<u32>,
    prompt_cache: bool,
    akv_cache_policy: Option<AkvCachePolicy>,
}

/// The codec as the fuzz targets drive it.
#[cfg(fuzzing)]
pub(crate) fn fuzz_codec() -> impl HttpCodec {
    OpenAiCodec {
        model: "fuzz".into(),
        max_output_tokens: None,
        prompt_cache: false,
        akv_cache_policy: None,
    }
}

impl HttpCodec for OpenAiCodec {
    fn encode(&self, attempt: &ProviderAttempt) -> Result<Vec<u8>, String> {
        let mut messages = attempt
            .messages
            .iter()
            .map(openai_message)
            .collect::<Vec<_>>();
        if self.prompt_cache {
            // A message cut into cache blocks (Hearth's thread memory view)
            // keeps the blocks the next turn shares.
            if let Some((index, blocks)) = crate::generic::cached_message(&attempt.messages) {
                if attempt.messages[index].role == ChatRole::User {
                    messages[index]["content"] = blocks;
                }
            }
            // Tools render before the system prompt, so this breakpoint caches
            // both; the top-level marker below moves with the tail each call.
            if let Some(system) = messages.first_mut().filter(|m| {
                m["role"] == "system" && m["content"].as_str().is_some_and(|c| !c.is_empty())
            }) {
                let text = system["content"].take();
                system["content"] = json!([{
                    "type": "text",
                    "text": text,
                    "cache_control": {"type": "ephemeral"},
                }]);
            }
        }
        let mut body = json!({
            "model": self.model,
            "messages": messages,
            "tools": attempt.tools.iter().map(|tool| json!({
                "type": "function",
                "function": {
                    "name": tool.name,
                    "description": tool.description,
                    "parameters": tool.parameters,
                }
            })).collect::<Vec<_>>(),
            "stream": true,
            "stream_options": { "include_usage": true },
        });
        if let Some(tokens) = self.max_output_tokens {
            body["max_tokens"] = json!(tokens);
        }
        if self.prompt_cache {
            body["cache_control"] = json!({"type": "ephemeral"});
        }
        if let Some(policy) = self.akv_cache_policy {
            policy.apply(&mut body).map_err(|error| error.to_string())?;
        }
        serde_json::to_vec(&body).map_err(|error| error.to_string())
    }

    fn decode(&self, response: &[u8]) -> Result<ChatResponse, String> {
        let parsed: serde_json::Value =
            serde_json::from_slice(response).map_err(|error| error.to_string())?;
        Ok(ChatResponse {
            message: parsed["choices"][0]["message"]["content"]
                .as_str()
                .unwrap_or_default()
                .to_owned(),
            tool_calls: parse_tool_calls(&parsed)?,
            total_tokens: parsed["usage"]["total_tokens"].as_u64(),
            provider_usage: Some(ProviderUsage {
                input_tokens: parsed["usage"]["prompt_tokens"].as_u64(),
                output_tokens: parsed["usage"]["completion_tokens"].as_u64(),
                cached_input_tokens: parsed["usage"]["prompt_tokens_details"]["cached_tokens"]
                    .as_u64()
                    .or_else(|| parsed["usage"]["prompt_cache_hit_tokens"].as_u64()),
                cache_miss_input_tokens: parsed["usage"]["prompt_cache_miss_tokens"].as_u64(),
                cache_creation_input_tokens: cache_writes(&parsed["usage"]),
                reported_cost_usd: reported_cost_usd(&parsed["usage"]),
            }),
            time_to_first_token_ms: None,
            output_truncated: parsed["choices"][0]["finish_reason"].as_str() == Some("length"),
            output_stop: finish_stop(parsed["choices"][0]["finish_reason"].as_str()),
            usage: TokenUsage::from_openai_chat(&parsed["usage"]),
            reasoning: parsed["choices"][0]["message"]["reasoning_content"]
                .as_str()
                .filter(|content| !content.is_empty())
                .map(|content| {
                    vec![ReasoningItem {
                        provider: "openai-compatible".into(),
                        kind: "reasoning_content".into(),
                        content: content.to_owned(),
                        signature: None,
                    }]
                })
                .unwrap_or_default(),
        })
    }

    fn response_mode(&self) -> HttpResponseMode {
        HttpResponseMode::ServerSentEvents
    }

    fn decode_sse(
        &self,
        _event: Option<&str>,
        data: &str,
    ) -> Result<Vec<ProviderStreamEvent>, String> {
        if data.trim() == "[DONE]" {
            return Ok(vec![ProviderStreamEvent::Done]);
        }
        let parsed: serde_json::Value =
            serde_json::from_str(data).map_err(|error| error.to_string())?;
        if let Some(error) = parsed.get("error") {
            return Err(format!("provider stream error: {error}"));
        }
        let mut events = Vec::new();
        if parsed["choices"][0]["finish_reason"].as_str() == Some("length") {
            events.push(ProviderStreamEvent::OutputTruncated);
        }
        if let Some(stop) = finish_stop(parsed["choices"][0]["finish_reason"].as_str()) {
            events.push(ProviderStreamEvent::OutputStopped(stop));
        }
        if let Some(content) = parsed["choices"][0]["delta"]["content"].as_str() {
            if !content.is_empty() {
                events.push(ProviderStreamEvent::TextDelta(content.to_owned()));
            }
        }
        if let Some(content) = parsed["choices"][0]["delta"]["reasoning_content"].as_str() {
            if !content.is_empty() {
                events.push(ProviderStreamEvent::ReasoningDelta {
                    index: 0,
                    provider: "openai-compatible".into(),
                    kind: "reasoning_content".into(),
                    content: content.to_owned(),
                    signature: None,
                });
            }
        }
        if let Some(calls) = parsed["choices"][0]["delta"]["tool_calls"].as_array() {
            for call in calls {
                let index = call["index"]
                    .as_u64()
                    .ok_or_else(|| "streamed tool call lacks index".to_owned())?
                    as usize;
                events.push(ProviderStreamEvent::ToolCallDelta {
                    index,
                    id: call["id"].as_str().map(str::to_owned),
                    name: call["function"]["name"].as_str().map(str::to_owned),
                    arguments: call["function"]["arguments"]
                        .as_str()
                        .unwrap_or_default()
                        .to_owned(),
                });
            }
        }
        if let Some(total_tokens) = parsed["usage"]["total_tokens"].as_u64() {
            events.push(ProviderStreamEvent::Usage {
                usage: TokenUsage::from_openai_chat(&parsed["usage"]),
                input_tokens: parsed["usage"]["prompt_tokens"].as_u64(),
                output_tokens: parsed["usage"]["completion_tokens"].as_u64(),
                total_tokens: Some(total_tokens),
                cached_input_tokens: parsed["usage"]["prompt_tokens_details"]["cached_tokens"]
                    .as_u64()
                    .or_else(|| parsed["usage"]["prompt_cache_hit_tokens"].as_u64()),
                cache_miss_input_tokens: parsed["usage"]["prompt_cache_miss_tokens"].as_u64(),
                cache_creation_input_tokens: cache_writes(&parsed["usage"]),
                reported_cost_usd: reported_cost_usd(&parsed["usage"]),
            });
        }
        Ok(events)
    }
}

/// Tokens written to the prompt cache: OpenRouter reports them in
/// What a `finish_reason` other than `stop`, `tool_calls` or `length` (the
/// output-token limit, reported as truncation) says about the reply.
/// DeepSeek documents `insufficient_system_resource` and `aborted`, both an
/// interrupted generation, and `content_filter`, which OpenAI uses too.
/// Unknown reasons are left as a normal finish.
fn finish_stop(reason: Option<&str>) -> Option<OutputStop> {
    match reason? {
        reason @ ("insufficient_system_resource" | "aborted") => {
            Some(OutputStop::Interrupted(reason.to_owned()))
        }
        "content_filter" => Some(OutputStop::Filtered),
        _ => None,
    }
}

/// `prompt_tokens_details.cache_write_tokens` (Hearth), others at the top.
fn cache_writes(usage: &serde_json::Value) -> Option<u64> {
    usage["cache_creation_input_tokens"]
        .as_u64()
        .or_else(|| usage["prompt_tokens_details"]["cache_write_tokens"].as_u64())
}

fn openai_message(message: &ChatMessage) -> serde_json::Value {
    if message.role == ChatRole::Tool {
        return json!({
            "role": "tool",
            "tool_call_id": message.tool_call_id,
            "content": message.content,
        });
    }
    if !message.tool_calls.is_empty() {
        let mut encoded = json!({
            "role": "assistant",
            "content": if message.content.is_empty() {
                serde_json::Value::Null
            } else {
                serde_json::Value::String(message.content.clone())
            },
            "tool_calls": message.tool_calls.iter().map(|call| json!({
                "id": call.id,
                "type": "function",
                "function": { "name": call.name, "arguments": call.arguments }
            })).collect::<Vec<_>>(),
        });
        attach_openai_reasoning(&mut encoded, message);
        return encoded;
    }
    let mut encoded = json!({
        "role": match message.role {
            ChatRole::System => "system",
            ChatRole::User => "user",
            ChatRole::Assistant => "assistant",
            ChatRole::Tool => unreachable!("tool handled above"),
        },
        "content": message.content,
    });
    attach_openai_reasoning(&mut encoded, message);
    encoded
}

fn attach_openai_reasoning(encoded: &mut serde_json::Value, message: &ChatMessage) {
    if message.role != ChatRole::Assistant {
        return;
    }
    let content = message
        .reasoning
        .iter()
        .filter(|item| item.provider == "openai-compatible" && item.kind == "reasoning_content")
        .map(|item| item.content.as_str())
        .collect::<String>();
    if !content.is_empty() {
        encoded["reasoning_content"] = serde_json::Value::String(content);
    }
}

fn parse_tool_calls(parsed: &serde_json::Value) -> Result<Vec<ProviderToolCall>, String> {
    let Some(calls) = parsed["choices"][0]["message"]["tool_calls"].as_array() else {
        return Ok(Vec::new());
    };
    calls
        .iter()
        .map(|call| {
            match (
                call["id"].as_str(),
                call["function"]["name"].as_str(),
                call["function"]["arguments"].as_str(),
            ) {
                (Some(id), Some(name), Some(arguments)) if !id.is_empty() && !name.is_empty() => {
                    Ok(ProviderToolCall {
                        id: id.to_owned(),
                        name: name.to_owned(),
                        arguments: arguments.to_owned(),
                    })
                }
                _ => Err("provider returned a malformed tool call".into()),
            }
        })
        .collect()
}

#[derive(Clone)]
pub struct OpenAiCompatibleModel(GenericHttpModel<OpenAiCodec>);

impl OpenAiCompatibleModel {
    pub fn new(config: OpenAiCompatibleConfig) -> Result<Self, TransportError> {
        let transport = config.transport()?;
        Ok(Self(GenericHttpModel::new(
            transport,
            OpenAiCodec {
                model: config.model,
                max_output_tokens: config.max_output_tokens,
                prompt_cache: config.prompt_cache,
                akv_cache_policy: config.akv_cache_policy,
            },
        )?))
    }

    /// Construct the adapter with a host-supplied HTTP transport.
    ///
    /// # Errors
    /// Returns an error for invalid configuration before any dispatch.
    pub fn with_transport(
        config: OpenAiCompatibleConfig,
        transport: Arc<dyn crate::StreamingHttpTransport>,
    ) -> Result<Self, TransportError> {
        let http = config.transport()?;
        Ok(Self(GenericHttpModel::with_transport(
            http,
            OpenAiCodec {
                model: config.model,
                max_output_tokens: config.max_output_tokens,
                prompt_cache: config.prompt_cache,
                akv_cache_policy: config.akv_cache_policy,
            },
            transport,
        )?))
    }

    pub fn with_journal(
        config: OpenAiCompatibleConfig,
        journal: Arc<dyn ProviderDispatchJournal>,
    ) -> Result<Self, TransportError> {
        let transport = config.transport()?;
        Ok(Self(GenericHttpModel::with_journal(
            transport,
            OpenAiCodec {
                model: config.model,
                max_output_tokens: config.max_output_tokens,
                prompt_cache: config.prompt_cache,
                akv_cache_policy: config.akv_cache_policy,
            },
            journal,
        )?))
    }
}

impl Service<ProviderAttempt> for OpenAiCompatibleModel {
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
    use super::*;

    fn codec() -> OpenAiCodec {
        OpenAiCodec {
            model: "local-test".into(),
            max_output_tokens: None,
            prompt_cache: false,
            akv_cache_policy: None,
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

    #[test]
    fn explicit_output_limit_is_emitted_and_legacy_requests_omit_it() {
        let attempt = attempt_with(vec![ChatMessage::text(ChatRole::User, "hello")]);
        let legacy: serde_json::Value =
            serde_json::from_slice(&codec().encode(&attempt).unwrap()).unwrap();
        assert!(legacy.get("max_tokens").is_none());
        let limited = OpenAiCodec {
            max_output_tokens: Some(17),
            ..codec()
        };
        let request: serde_json::Value =
            serde_json::from_slice(&limited.encode(&attempt).unwrap()).unwrap();
        assert_eq!(request["max_tokens"], 17);
        assert!(request.get("max_output_tokens").is_none());
    }

    #[test]
    fn zero_output_limit_is_refused_before_dispatch() {
        let config = OpenAiCompatibleConfig::new(
            "http://127.0.0.1:1/v1",
            "local-test",
            Duration::from_secs(1),
        )
        .with_max_output_tokens(0);
        assert!(OpenAiCompatibleModel::new(config).is_err());
    }

    /// A view of two whole blocks and a tail, as Hearth's thread memory sends it.
    fn view_message() -> ChatMessage {
        ChatMessage::text(ChatRole::User, "<chat>\na\nb\n</chat>\n\nquestion")
            .with_cache_blocks(vec![9, 11])
    }

    #[test]
    fn cache_blocks_become_text_parts_with_one_breakpoint_only_when_caching() {
        let attempt = attempt_with(vec![
            ChatMessage::text(ChatRole::System, "system"),
            view_message(),
        ]);
        let cached = OpenAiCodec {
            prompt_cache: true,
            ..codec()
        };
        let body: serde_json::Value =
            serde_json::from_slice(&cached.encode(&attempt).unwrap()).unwrap();
        assert_eq!(
            body["messages"][1]["content"],
            json!([
                {"type": "text", "text": "<chat>\na\n"},
                {"type": "text", "text": "b\n", "cache_control": {"type": "ephemeral"}},
                {"type": "text", "text": "</chat>\n\nquestion"},
            ])
        );
        let plain: serde_json::Value =
            serde_json::from_slice(&codec().encode(&attempt).unwrap()).unwrap();
        assert_eq!(
            plain["messages"][1]["content"], "<chat>\na\nb\n</chat>\n\nquestion",
            "without caching the content stays one string"
        );
    }

    #[test]
    fn length_finish_reason_marks_the_response_truncated() {
        let truncated = codec()
            .decode(br#"{"choices":[{"message":{"content":"partial"},"finish_reason":"length"}]}"#)
            .unwrap();
        assert!(truncated.output_truncated);
        let complete = codec()
            .decode(br#"{"choices":[{"message":{"content":"done"},"finish_reason":"stop"}]}"#)
            .unwrap();
        assert!(!complete.output_truncated);
    }

    fn buffered(reason: &str) -> ChatResponse {
        codec()
            .decode(
                format!(r#"{{"choices":[{{"message":{{"content":"part"}},"finish_reason":"{reason}"}}]}}"#)
                    .as_bytes(),
            )
            .unwrap()
    }

    fn streamed(reason: &str) -> Vec<ProviderStreamEvent> {
        codec()
            .decode_sse(
                None,
                &format!(r#"{{"choices":[{{"delta":{{}},"finish_reason":"{reason}"}}]}}"#),
            )
            .unwrap()
    }

    #[test]
    fn interrupting_finish_reasons_mark_the_reply_interrupted_buffered_and_streamed() {
        for reason in ["insufficient_system_resource", "aborted"] {
            let stop = OutputStop::Interrupted(reason.into());
            let reply = buffered(reason);
            assert_eq!(reply.output_stop, Some(stop.clone()), "{reason}");
            assert!(!reply.output_truncated, "{reason} is not the token limit");
            assert_eq!(
                streamed(reason),
                [ProviderStreamEvent::OutputStopped(stop)],
                "{reason}"
            );
        }
    }

    #[test]
    fn content_filter_marks_the_reply_filtered_buffered_and_streamed() {
        assert_eq!(
            buffered("content_filter").output_stop,
            Some(OutputStop::Filtered)
        );
        assert_eq!(
            streamed("content_filter"),
            [ProviderStreamEvent::OutputStopped(OutputStop::Filtered)]
        );
    }

    #[test]
    fn ordinary_finish_reasons_stop_nothing() {
        for reason in ["stop", "tool_calls", "length", "something_new"] {
            assert_eq!(buffered(reason).output_stop, None, "{reason}");
            assert!(
                !streamed(reason)
                    .iter()
                    .any(|e| matches!(e, ProviderStreamEvent::OutputStopped(_))),
                "{reason}"
            );
        }
    }

    #[test]
    fn streamed_length_finish_reason_emits_truncation() {
        let events = codec()
            .decode_sse(
                None,
                r#"{"choices":[{"delta":{},"finish_reason":"length"}]}"#,
            )
            .unwrap();
        assert!(
            events.contains(&ProviderStreamEvent::OutputTruncated),
            "{events:?}"
        );
        let events = codec()
            .decode_sse(None, r#"{"choices":[{"delta":{},"finish_reason":"stop"}]}"#)
            .unwrap();
        assert!(!events.contains(&ProviderStreamEvent::OutputTruncated));
    }
}
