use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;
use std::task::{Context, Poll};
use std::time::Duration;

use hearth_agent_transport::tower::Service;
use hearth_agent_transport::{
    ChatMessage, ChatResponse, ChatRole, ProviderAttempt, ProviderToolCall, ProviderUsage,
    ReasoningItem, TokenUsage, TransportError,
};
use serde_json::{json, Value};

use crate::generic::{
    reported_cost_usd, GenericHttpConfig, GenericHttpModel, HttpCodec, HttpResponseMode,
    ProviderDispatchJournal, ProviderStreamEvent, DEFAULT_MAX_ERROR_PREVIEW_BYTES,
    DEFAULT_MAX_REQUEST_BODY_BYTES, DEFAULT_MAX_RESPONSE_BODY_BYTES,
};

/// Configuration for the OpenAI Responses API.
///
/// This is intentionally separate from [`crate::OpenAiCompatibleConfig`]. The
/// latter remains a Chat Completions adapter for OpenAI-compatible gateways;
/// Responses-only models such as GPT-6 Astra must opt into this wire format.
#[derive(Clone)]
pub struct OpenAiResponsesConfig {
    pub base_url: String,
    pub api_key: Option<String>,
    pub model: String,
    /// Optional provider-enforced output ceiling; omitted from legacy requests.
    pub max_output_tokens: Option<u32>,
    pub reasoning_effort: String,
    pub request_timeout: Duration,
    pub max_request_body_bytes: usize,
    pub max_response_body_bytes: usize,
    pub max_error_preview_bytes: usize,
    /// Wire contract for either an API key or an explicitly granted ChatGPT plan.
    pub mode: ResponsesMode,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ResponsesMode {
    Api,
    ChatgptPlan,
}

impl OpenAiResponsesConfig {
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
            reasoning_effort: "low".into(),
            request_timeout,
            max_request_body_bytes: DEFAULT_MAX_REQUEST_BODY_BYTES,
            max_response_body_bytes: DEFAULT_MAX_RESPONSE_BODY_BYTES,
            max_error_preview_bytes: DEFAULT_MAX_ERROR_PREVIEW_BYTES,
            mode: ResponsesMode::Api,
        }
    }

    #[must_use]
    pub fn with_api_key(mut self, api_key: Option<String>) -> Self {
        self.api_key = api_key;
        self
    }

    /// Request an explicit output ceiling on each Responses call.
    #[must_use]
    pub fn with_max_output_tokens(mut self, tokens: u32) -> Self {
        self.max_output_tokens = Some(tokens);
        self
    }

    #[must_use]
    pub fn with_reasoning_effort(mut self, reasoning_effort: impl Into<String>) -> Self {
        self.reasoning_effort = reasoning_effort.into();
        self
    }

    /// Use the public Responses endpoint with a user's granted plan token.
    #[must_use]
    pub fn with_chatgpt_plan(mut self) -> Self {
        self.mode = ResponsesMode::ChatgptPlan;
        self
    }

    fn transport(&self) -> Result<GenericHttpConfig, TransportError> {
        if self.mode == ResponsesMode::ChatgptPlan
            && (self.base_url.trim_end_matches('/') != "https://api.openai.com/v1"
                || self.api_key.as_deref().is_none_or(str::is_empty)
                || self.max_output_tokens.is_some())
        {
            return Err(TransportError::not_dispatched(
                "ChatGPT plan requests require the OpenAI Responses endpoint, a token and no output limit",
            ));
        }
        if self.max_output_tokens == Some(0) {
            return Err(TransportError::not_dispatched(
                "max_output_tokens must be positive when configured",
            ));
        }
        let mut config = GenericHttpConfig::new(
            format!("{}/responses", self.base_url.trim_end_matches('/')),
            self.request_timeout,
        );
        config.max_request_body_bytes = self.max_request_body_bytes;
        config.max_response_body_bytes = self.max_response_body_bytes;
        config.max_error_preview_bytes = if self.mode == ResponsesMode::ChatgptPlan {
            0
        } else {
            self.max_error_preview_bytes
        };
        if let Some(api_key) = &self.api_key {
            config = config.with_bearer_token(api_key)?;
        }
        Ok(config)
    }
}

impl std::fmt::Debug for OpenAiResponsesConfig {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("OpenAiResponsesConfig")
            .field("base_url", &self.base_url)
            .field("api_key", &self.api_key.as_ref().map(|_| "[redacted]"))
            .field("model", &self.model)
            .field("max_output_tokens", &self.max_output_tokens)
            .field("reasoning_effort", &self.reasoning_effort)
            .field("mode", &self.mode)
            .field("request_timeout", &self.request_timeout)
            .finish_non_exhaustive()
    }
}

#[derive(Clone)]
struct ResponsesCodec {
    model: String,
    max_output_tokens: Option<u32>,
    reasoning_effort: String,
    mode: ResponsesMode,
}

/// The codec as the fuzz targets drive it.
#[cfg(fuzzing)]
pub(crate) fn fuzz_codec() -> impl HttpCodec {
    ResponsesCodec {
        model: "fuzz".into(),
        max_output_tokens: None,
        reasoning_effort: "low".into(),
        mode: ResponsesMode::Api,
    }
}

#[cfg(fuzzing)]
pub(crate) fn fuzz_plan_codec() -> impl HttpCodec {
    ResponsesCodec {
        model: "fuzz".into(),
        max_output_tokens: None,
        reasoning_effort: "low".into(),
        mode: ResponsesMode::ChatgptPlan,
    }
}

impl HttpCodec for ResponsesCodec {
    fn encode(&self, attempt: &ProviderAttempt) -> Result<Vec<u8>, String> {
        if self.mode == ResponsesMode::ChatgptPlan {
            if !attempt.tools.is_empty() || self.max_output_tokens.is_some() {
                return Err(
                    "ChatGPT plan comparison calls do not support tools or output limits".into(),
                );
            }
            return serde_json::to_vec(&json!({
                "model": self.model,
                "input": attempt.messages.iter().flat_map(responses_message).collect::<Vec<_>>(),
                "stream": true,
                "store": false,
            }))
            .map_err(|error| error.to_string());
        }
        let mut body = json!({
            "model": self.model,
            "input": attempt.messages.iter().flat_map(responses_message).collect::<Vec<_>>(),
            "tools": attempt.tools.iter().map(|tool| json!({
                "type": "function",
                "name": tool.name,
                "description": tool.description,
                "parameters": tool.parameters,
                // Preserve optional host fields instead of Responses making them required.
                "strict": false,
            })).collect::<Vec<_>>(),
            "reasoning": { "effort": self.reasoning_effort },
            "include": ["reasoning.encrypted_content"],
            "prompt_cache_options": { "ttl": "30m" },
            "stream": true,
            "store": false,
        });
        if let Some(tokens) = self.max_output_tokens {
            body["max_output_tokens"] = json!(tokens);
        }
        serde_json::to_vec(&body).map_err(|error| error.to_string())
    }

    fn decode(&self, response: &[u8]) -> Result<ChatResponse, String> {
        let parsed: Value = serde_json::from_slice(response).map_err(|error| error.to_string())?;
        if self.mode == ResponsesMode::ChatgptPlan && parsed["status"] != "completed" {
            return Err("ChatGPT plan response did not complete".into());
        }
        if self.mode == ResponsesMode::ChatgptPlan && parsed.get("error").is_some() {
            return Err("ChatGPT plan response reported an error".into());
        }
        if let Some(error) = parsed.get("error") {
            return Err(format!("provider response error: {error}"));
        }
        let output = parsed
            .get("output")
            .and_then(Value::as_array)
            .ok_or_else(|| "Responses payload has no output array".to_owned())?;
        let mut message = String::new();
        let mut tool_calls = Vec::new();
        let mut reasoning = Vec::new();
        for item in output {
            match item.get("type").and_then(Value::as_str) {
                Some("message") => message.push_str(&output_text(item)),
                Some("function_call") => tool_calls.push(parse_function_call(item)?),
                Some("reasoning") => reasoning.push(reasoning_item(item)?),
                _ => {}
            }
        }
        Ok(ChatResponse {
            message,
            tool_calls,
            total_tokens: parsed["usage"]["total_tokens"].as_u64(),
            provider_usage: Some(ProviderUsage {
                input_tokens: parsed["usage"]["input_tokens"].as_u64(),
                output_tokens: parsed["usage"]["output_tokens"].as_u64(),
                cached_input_tokens: parsed["usage"]["input_tokens_details"]["cached_tokens"]
                    .as_u64(),
                cache_miss_input_tokens: parsed["usage"]["prompt_cache_miss_tokens"].as_u64(),
                cache_creation_input_tokens: parsed["usage"]["cache_creation_input_tokens"]
                    .as_u64(),
                reported_cost_usd: reported_cost_usd(&parsed["usage"]),
            }),
            time_to_first_token_ms: None,
            reasoning,
            usage: responses_usage(&parsed["usage"]),
            output_truncated: responses_truncated(&parsed),
            output_stop: None,
        })
    }

    fn response_mode(&self) -> HttpResponseMode {
        HttpResponseMode::ServerSentEvents
    }

    fn require_sse(&self) -> bool {
        self.mode == ResponsesMode::ChatgptPlan
    }

    fn decode_sse(
        &self,
        event: Option<&str>,
        data: &str,
    ) -> Result<Vec<ProviderStreamEvent>, String> {
        let parsed: Value = serde_json::from_str(data).map_err(|error| error.to_string())?;
        if self.mode == ResponsesMode::ChatgptPlan && parsed.get("error").is_some() {
            return Err("ChatGPT plan stream reported an error".into());
        }
        if let Some(error) = parsed.get("error") {
            return Err(format!("provider stream error: {error}"));
        }
        let event = event
            .or_else(|| parsed.get("type").and_then(Value::as_str))
            .unwrap_or_default();
        if self.mode == ResponsesMode::ChatgptPlan
            && matches!(
                event,
                "response.failed" | "response.incomplete" | "response.done"
            )
        {
            return Err("ChatGPT plan response did not complete".into());
        }
        if self.mode == ResponsesMode::ChatgptPlan
            && event == "response.completed"
            && parsed["response"]["status"] != "completed"
        {
            return Err("ChatGPT plan response did not complete".into());
        }
        match event {
            "response.output_text.delta" => Ok(parsed["delta"]
                .as_str()
                .filter(|delta| !delta.is_empty())
                .map(|delta| vec![ProviderStreamEvent::TextDelta(delta.to_owned())])
                .unwrap_or_default()),
            "response.output_item.added" => {
                let item = &parsed["item"];
                if item["type"].as_str() != Some("function_call") {
                    return Ok(Vec::new());
                }
                Ok(vec![ProviderStreamEvent::ToolCallDelta {
                    index: parsed["output_index"].as_u64().unwrap_or(0) as usize,
                    id: item["call_id"].as_str().map(str::to_owned),
                    name: item["name"].as_str().map(str::to_owned),
                    arguments: String::new(),
                }])
            }
            "response.function_call_arguments.delta" => {
                Ok(vec![ProviderStreamEvent::ToolCallDelta {
                    index: parsed["output_index"].as_u64().unwrap_or(0) as usize,
                    id: None,
                    name: None,
                    arguments: parsed["delta"].as_str().unwrap_or_default().to_owned(),
                }])
            }
            // The finished call, arguments whole. The ChatGPT-plan route
            // streams no argument deltas for parallel calls, so this is the
            // only event that carries them.
            "response.output_item.done" => {
                let item = &parsed["item"];
                if item["type"].as_str() != Some("function_call") {
                    return Ok(Vec::new());
                }
                Ok(vec![ProviderStreamEvent::ToolCallDone {
                    index: parsed["output_index"].as_u64().unwrap_or(0) as usize,
                    call: parse_function_call(item)?,
                }])
            }
            "response.completed" | "response.done" | "response.incomplete" => {
                let usage = &parsed["response"]["usage"];
                let mut events = Vec::new();
                if responses_truncated(&parsed["response"]) {
                    events.push(ProviderStreamEvent::OutputTruncated);
                }
                // The completed response carries every output item in full,
                // so reasoning items are captured once here rather than
                // reassembled from deltas.
                let items = parsed["response"]["output"]
                    .as_array()
                    .into_iter()
                    .flatten();
                for (index, item) in items.enumerate() {
                    if item["type"].as_str() == Some("reasoning") {
                        let item = reasoning_item(item)?;
                        events.push(ProviderStreamEvent::ReasoningDelta {
                            index,
                            provider: item.provider,
                            kind: item.kind,
                            content: item.content,
                            signature: None,
                        });
                    }
                }
                if usage.is_object() {
                    events.push(ProviderStreamEvent::Usage {
                        usage: responses_usage(usage),
                        input_tokens: usage["input_tokens"].as_u64(),
                        output_tokens: usage["output_tokens"].as_u64(),
                        total_tokens: usage["total_tokens"].as_u64(),
                        cached_input_tokens: usage["input_tokens_details"]["cached_tokens"]
                            .as_u64(),
                        cache_miss_input_tokens: usage["prompt_cache_miss_tokens"].as_u64(),
                        cache_creation_input_tokens: usage["cache_creation_input_tokens"].as_u64(),
                        reported_cost_usd: reported_cost_usd(usage),
                    });
                }
                events.push(ProviderStreamEvent::Done);
                Ok(events)
            }
            _ => Ok(Vec::new()),
        }
    }
}

/// An `incomplete` Responses payload stopped at `max_output_tokens`.
fn responses_truncated(response: &Value) -> bool {
    response["status"].as_str() == Some("incomplete")
        && response["incomplete_details"]["reason"].as_str() == Some("max_output_tokens")
}

/// Responses `input_tokens` includes cached input; the cached share is
/// reported in `input_tokens_details.cached_tokens`.
fn responses_usage(usage: &Value) -> TokenUsage {
    let cache_read = usage["input_tokens_details"]["cached_tokens"].as_u64();
    TokenUsage {
        input_tokens: usage["input_tokens"]
            .as_u64()
            .map(|input| input.saturating_sub(cache_read.unwrap_or(0))),
        cache_read_input_tokens: cache_read,
        cache_creation_input_tokens: None,
        output_tokens: usage["output_tokens"].as_u64(),
        reasoning_output_tokens: usage["output_tokens_details"]["reasoning_tokens"].as_u64(),
    }
}

const RESPONSES_REASONING_PROVIDER: &str = "openai-responses";

/// Keeps a stateless (`store: false`) reasoning item verbatim — id, summary
/// and `encrypted_content` — so the next request can replay it unchanged.
fn reasoning_item(item: &Value) -> Result<ReasoningItem, String> {
    Ok(ReasoningItem {
        provider: RESPONSES_REASONING_PROVIDER.into(),
        kind: "reasoning".into(),
        content: serde_json::to_string(item).map_err(|error| error.to_string())?,
        signature: None,
    })
}

/// Reasoning items this codec produced, in their original order. Without
/// them a reasoning model rebuilds its plan from scratch on every call.
fn replayed_reasoning(message: &ChatMessage) -> impl Iterator<Item = Value> + '_ {
    message
        .reasoning
        .iter()
        .filter(|item| item.provider == RESPONSES_REASONING_PROVIDER && item.kind == "reasoning")
        .filter_map(|item| serde_json::from_str(&item.content).ok())
}

fn responses_message(message: &ChatMessage) -> Vec<Value> {
    match message.role {
        ChatRole::Tool => vec![json!({
            "type": "function_call_output",
            "call_id": message.tool_call_id,
            "output": message.content,
        })],
        ChatRole::Assistant if !message.tool_calls.is_empty() => {
            let mut items = replayed_reasoning(message).collect::<Vec<_>>();
            if !message.content.is_empty() {
                items.push(json!({
                    "role": "assistant",
                    "content": message.content,
                }));
            }
            items.extend(message.tool_calls.iter().map(|call| {
                json!({
                    "type": "function_call",
                    "call_id": call.id,
                    "name": call.name,
                    "arguments": call.arguments,
                })
            }));
            items
        }
        ChatRole::System => vec![json!({
            "role": "developer",
            "content": message.content,
        })],
        ChatRole::Assistant => {
            let mut items = replayed_reasoning(message).collect::<Vec<_>>();
            // Committed history stores a tool turn's reasoning as its own
            // content-less assistant item; it needs no message of its own.
            if !message.content.is_empty() || items.is_empty() {
                items.push(json!({
                    "role": "assistant",
                    "content": message.content,
                }));
            }
            items
        }
        ChatRole::User => vec![json!({
            "role": "user",
            "content": message.content,
        })],
    }
}

fn output_text(item: &Value) -> String {
    item["content"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|part| {
            if part["type"].as_str() == Some("output_text") {
                part["text"].as_str()
            } else {
                None
            }
        })
        .collect()
}

fn parse_function_call(item: &Value) -> Result<ProviderToolCall, String> {
    match (
        item["call_id"].as_str(),
        item["name"].as_str(),
        item["arguments"].as_str(),
    ) {
        (Some(id), Some(name), Some(arguments)) if !id.is_empty() && !name.is_empty() => {
            Ok(ProviderToolCall {
                id: id.to_owned(),
                name: name.to_owned(),
                arguments: arguments.to_owned(),
            })
        }
        _ => Err("provider returned a malformed Responses function call".into()),
    }
}

#[derive(Clone)]
pub struct OpenAiResponsesModel(GenericHttpModel<ResponsesCodec>);

impl OpenAiResponsesModel {
    pub fn new(config: OpenAiResponsesConfig) -> Result<Self, TransportError> {
        let transport = config.transport()?;
        Ok(Self(GenericHttpModel::new(
            transport,
            ResponsesCodec {
                model: config.model,
                max_output_tokens: config.max_output_tokens,
                reasoning_effort: config.reasoning_effort,
                mode: config.mode,
            },
        )?))
    }

    pub fn with_journal(
        config: OpenAiResponsesConfig,
        journal: Arc<dyn ProviderDispatchJournal>,
    ) -> Result<Self, TransportError> {
        let transport = config.transport()?;
        Ok(Self(GenericHttpModel::with_journal(
            transport,
            ResponsesCodec {
                model: config.model,
                max_output_tokens: config.max_output_tokens,
                reasoning_effort: config.reasoning_effort,
                mode: config.mode,
            },
            journal,
        )?))
    }
}

impl Service<ProviderAttempt> for OpenAiResponsesModel {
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

    fn codec() -> ResponsesCodec {
        ResponsesCodec {
            model: "gpt-6-astra".into(),
            max_output_tokens: None,
            reasoning_effort: "high".into(),
            mode: ResponsesMode::Api,
        }
    }

    #[test]
    fn chatgpt_plan_requests_use_only_the_supported_streaming_contract() {
        let (events, _) = hearth_agent_core::EventSink::noop("plan".into());
        let attempt = ProviderAttempt {
            messages: vec![
                ChatMessage::text(ChatRole::System, "instruction"),
                ChatMessage::text(ChatRole::User, "question"),
            ],
            tools: Vec::new(),
            detached_call_ids: Vec::new(),
            tool_choice: hearth_agent_transport::ToolChoice::Auto,
            recovery_capability: hearth_agent_transport::RecoveryCapability::ReconcileOnly,
            idempotency_key: "plan:1".into(),
            attempt: 1,
            max_attempts: 1,
            events,
            trace: Default::default(),
        };
        let plan = ResponsesCodec {
            mode: ResponsesMode::ChatgptPlan,
            ..codec()
        };
        assert!(plan.require_sse());
        assert!(!codec().require_sse());
        let body: Value = serde_json::from_slice(&plan.encode(&attempt).unwrap()).unwrap();
        assert_eq!(
            body,
            json!({"model":"gpt-6-astra", "input":[{"role":"developer","content":"instruction"},{"role":"user","content":"question"}],"store":false,"stream":true})
        );
        assert!(plan
            .decode_sse(
                Some("response.failed"),
                r#"{"response":{"status":"failed"}}"#
            )
            .is_err());
        assert!(plan
            .decode_sse(
                Some("response.incomplete"),
                r#"{"response":{"status":"incomplete"}}"#
            )
            .is_err());
        assert!(plan
            .decode(br#"{"status":"incomplete","output":[]}"#)
            .is_err());
    }

    #[test]
    fn chatgpt_plan_never_sends_tokens_to_another_endpoint() {
        let make = |url: &str| {
            OpenAiResponsesConfig::new(url, "model", Duration::from_secs(1))
                .with_api_key(Some("test-only".into()))
                .with_chatgpt_plan()
        };
        assert!(OpenAiResponsesModel::new(make("https://example.test/v1")).is_err());
        assert!(OpenAiResponsesModel::new(
            make("https://api.openai.com/v1").with_max_output_tokens(42)
        )
        .is_err());
        assert!(OpenAiResponsesModel::new(make("https://api.openai.com/v1")).is_ok());
    }

    #[test]
    fn explicit_output_limit_is_emitted_and_legacy_requests_omit_it() {
        let (events, _) = hearth_agent_core::EventSink::noop("output-limit".into());
        let attempt = ProviderAttempt {
            messages: vec![ChatMessage::text(ChatRole::User, "hello")],
            tools: Vec::new(),
            detached_call_ids: Vec::new(),
            tool_choice: hearth_agent_transport::ToolChoice::Auto,
            recovery_capability: hearth_agent_transport::RecoveryCapability::ReconcileOnly,
            idempotency_key: "output-limit:1".into(),
            attempt: 1,
            max_attempts: 1,
            events,
            trace: hearth_agent_transport::TraceContext::none(),
        };
        let legacy: Value = serde_json::from_slice(&codec().encode(&attempt).unwrap()).unwrap();
        assert!(legacy.get("max_output_tokens").is_none());
        let limited = ResponsesCodec {
            max_output_tokens: Some(17),
            ..codec()
        };
        let request: Value = serde_json::from_slice(&limited.encode(&attempt).unwrap()).unwrap();
        assert_eq!(request["max_output_tokens"], 17);
        assert!(request.get("max_tokens").is_none());
    }

    #[test]
    fn zero_output_limit_is_refused_before_dispatch() {
        let config = OpenAiResponsesConfig::new(
            "http://127.0.0.1:1/v1",
            "gpt-6-astra",
            Duration::from_secs(1),
        )
        .with_max_output_tokens(0);
        assert!(OpenAiResponsesModel::new(config).is_err());
    }

    #[test]
    fn maps_system_messages_to_developer_input_and_omits_sampling_controls() {
        let (events, _) = hearth_agent_core::EventSink::noop("test".into());
        let request = serde_json::from_slice::<Value>(
            &codec()
                .encode(&ProviderAttempt {
                    messages: vec![ChatMessage::text(ChatRole::System, "Follow the plan")],
                    tools: Vec::new(),
                    detached_call_ids: Vec::new(),
                    tool_choice: hearth_agent_transport::ToolChoice::Auto,
                    recovery_capability: hearth_agent_transport::RecoveryCapability::ReconcileOnly,
                    idempotency_key: "session:1".into(),
                    attempt: 1,
                    max_attempts: 1,
                    events,
                    trace: Default::default(),
                })
                .unwrap(),
        )
        .unwrap();

        assert_eq!(request["model"], "gpt-6-astra");
        assert_eq!(request["input"][0]["role"], "developer");
        assert_eq!(request["reasoning"]["effort"], "high");
        assert_eq!(request["prompt_cache_options"]["ttl"], "30m");
        assert!(request.get("temperature").is_none());
        assert!(request.get("top_p").is_none());
    }

    #[test]
    fn decodes_responses_output_and_function_calls() {
        let response = codec()
            .decode(br#"{
                "output": [
                    {"type":"message","content":[{"type":"output_text","text":"ready"}]},
                    {"type":"function_call","call_id":"call-1","name":"lookup","arguments":"{\"q\":\"x\"}"}
                ],
                "usage":{"total_tokens":12}
            }"#)
            .unwrap();

        assert_eq!(response.message, "ready");
        assert_eq!(response.total_tokens, Some(12));
        assert_eq!(response.tool_calls[0].id, "call-1");
        assert_eq!(response.tool_calls[0].arguments, r#"{"q":"x"}"#);
    }

    fn encode(messages: Vec<ChatMessage>) -> Value {
        let (events, _) = hearth_agent_core::EventSink::noop("test".into());
        serde_json::from_slice(
            &codec()
                .encode(&ProviderAttempt {
                    messages,
                    tools: Vec::new(),
                    detached_call_ids: Vec::new(),
                    tool_choice: hearth_agent_transport::ToolChoice::Auto,
                    recovery_capability: hearth_agent_transport::RecoveryCapability::ReconcileOnly,
                    idempotency_key: "session:1".into(),
                    attempt: 1,
                    max_attempts: 1,
                    events,
                    trace: Default::default(),
                })
                .unwrap(),
        )
        .unwrap()
    }

    #[test]
    fn stateless_reasoning_items_are_replayed_verbatim_before_their_calls() {
        let response = codec()
            .decode(br#"{
                "output": [
                    {"type":"reasoning","id":"rs_1","summary":[],"encrypted_content":"opaque-state"},
                    {"type":"function_call","call_id":"call-1","name":"lookup","arguments":"{}"}
                ]
            }"#)
            .unwrap();
        let prior = ChatMessage::assistant_response("", response.tool_calls, response.reasoning);

        let request = encode(vec![
            ChatMessage::text(ChatRole::User, "go"),
            prior,
            ChatMessage::tool_result("call-1", "found"),
        ]);

        assert_eq!(request["include"], json!(["reasoning.encrypted_content"]));
        assert_eq!(
            request["input"][1],
            json!({"type":"reasoning","id":"rs_1","summary":[],"encrypted_content":"opaque-state"}),
            "the reasoning item must precede the call it produced, byte for byte"
        );
        assert_eq!(request["input"][2]["type"], "function_call");
    }

    #[test]
    fn completed_stream_event_captures_reasoning_items() {
        let events = codec()
            .decode_sse(
                Some("response.completed"),
                r#"{"response":{"output":[{"type":"reasoning","id":"rs_2","summary":[],"encrypted_content":"e"}],"usage":{"input_tokens":10,"input_tokens_details":{"cached_tokens":8},"output_tokens":3,"total_tokens":13}}}"#,
            )
            .unwrap();

        let ProviderStreamEvent::ReasoningDelta {
            provider, content, ..
        } = &events[0]
        else {
            panic!("expected a reasoning item first, got {events:?}");
        };
        assert_eq!(provider, RESPONSES_REASONING_PROVIDER);
        assert_eq!(
            serde_json::from_str::<Value>(content).unwrap()["id"],
            "rs_2"
        );
        assert!(matches!(
            events[1],
            ProviderStreamEvent::Usage {
                usage: TokenUsage {
                    input_tokens: Some(2),
                    cache_read_input_tokens: Some(8),
                    ..
                },
                ..
            }
        ));
        assert_eq!(events[2], ProviderStreamEvent::Done);
    }

    #[test]
    fn incomplete_at_max_output_tokens_is_truncated_in_body_and_stream() {
        let truncated = codec()
            .decode(
                br#"{
                "status":"incomplete",
                "incomplete_details":{"reason":"max_output_tokens"},
                "output":[{"type":"message","content":[{"type":"output_text","text":"part"}]}],
                "usage":{"total_tokens":5}
            }"#,
            )
            .unwrap();
        assert!(truncated.output_truncated);
        let complete = codec()
            .decode(br#"{"status":"completed","output":[],"usage":{"total_tokens":1}}"#)
            .unwrap();
        assert!(!complete.output_truncated);

        let events = codec()
            .decode_sse(
                Some("response.incomplete"),
                r#"{"response":{"status":"incomplete","incomplete_details":{"reason":"max_output_tokens"},"output":[]}}"#,
            )
            .unwrap();
        assert!(
            events.contains(&ProviderStreamEvent::OutputTruncated),
            "{events:?}"
        );
        assert_eq!(
            events.last(),
            Some(&ProviderStreamEvent::Done),
            "an incomplete response still finishes the stream"
        );
    }

    #[test]
    fn decodes_text_and_function_argument_stream_events() {
        assert_eq!(
            codec()
                .decode_sse(Some("response.output_text.delta"), r#"{"delta":"hel"}"#,)
                .unwrap(),
            vec![ProviderStreamEvent::TextDelta("hel".into())]
        );
        assert_eq!(
            codec()
                .decode_sse(
                    Some("response.function_call_arguments.delta"),
                    r#"{"output_index":2,"delta":"{\"q\":"}"#,
                )
                .unwrap(),
            vec![ProviderStreamEvent::ToolCallDelta {
                index: 2,
                id: None,
                name: None,
                arguments: r#"{"q":"#.into(),
            }]
        );
        assert_eq!(
            codec()
                .decode_sse(
                    Some("response.output_item.done"),
                    r#"{"output_index":3,"item":{"type":"function_call","call_id":"call-3","name":"lookup","arguments":"{\"q\":1}"}}"#,
                )
                .unwrap(),
            vec![ProviderStreamEvent::ToolCallDone {
                index: 3,
                call: ProviderToolCall {
                    id: "call-3".into(),
                    name: "lookup".into(),
                    arguments: r#"{"q":1}"#.into(),
                },
            }]
        );
    }
}
