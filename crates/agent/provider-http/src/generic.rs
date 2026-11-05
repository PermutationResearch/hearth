use std::collections::BTreeMap;
use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;
use std::task::{Context, Poll};
use std::time::{Duration, Instant};

use hearth_agent_core::AgentEventKind;
use hearth_agent_transport::tower::Service;
use hearth_agent_transport::{
    CacheRequestIdentity, ChatResponse, OutputStop, ProviderAttempt, ProviderToolCall,
    ProviderUsage, ReasoningItem, TokenUsage, TransportError,
};
use serde_json::Value;
use sha2::{Digest, Sha256};

use crate::{HttpDispatchBoundary, HttpRequest, HttpResponse, StreamingHttpTransport};

pub const DEFAULT_MAX_REQUEST_BODY_BYTES: usize = 4 * 1024 * 1024;
pub const DEFAULT_MAX_RESPONSE_BODY_BYTES: usize = 4 * 1024 * 1024;
pub const DEFAULT_MAX_ERROR_PREVIEW_BYTES: usize = 2 * 1024;

/// With prompt caching on: the last message that carries cache block
/// offsets, as text blocks with a breakpoint on its marked block (one
/// breakpoint, so a request stays within a provider's few). `None` when no
/// message carries offsets.
pub(crate) fn cached_message(
    messages: &[hearth_agent_transport::ChatMessage],
) -> Option<(usize, Value)> {
    let (index, message) = messages
        .iter()
        .enumerate()
        .rev()
        .find(|(_, message)| !message.cache_blocks.is_empty())?;
    let blocks = message
        .content_blocks()
        .into_iter()
        .map(|(text, cache)| {
            let mut block = serde_json::json!({"type": "text", "text": text});
            if cache {
                block["cache_control"] = serde_json::json!({"type": "ephemeral"});
            }
            block
        })
        .collect();
    Some((index, Value::Array(blocks)))
}

pub(crate) fn reported_cost_usd(usage: &Value) -> Option<String> {
    let value = usage.get("cost_usd").or_else(|| usage.get("cost"))?;
    let text = match value {
        Value::Number(number) => number.to_string(),
        Value::String(text) => text.clone(),
        _ => return None,
    };
    let parsed = text.parse::<f64>().ok()?;
    (parsed.is_finite() && parsed >= 0.0).then_some(text)
}

/// Response framing selected by a provider wire codec.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum HttpResponseMode {
    #[default]
    Buffered,
    ServerSentEvents,
}

/// Provider-neutral item decoded from one server-sent event.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum ProviderStreamEvent {
    TextDelta(String),
    ToolCallDelta {
        index: usize,
        id: Option<String>,
        name: Option<String>,
        arguments: String,
    },
    /// A tool call in full, as the provider reports it once it is finished.
    /// Its arguments replace any streamed in deltas: a provider may send none
    /// (OpenAI's ChatGPT-plan Responses route, for parallel calls).
    ToolCallDone {
        index: usize,
        call: ProviderToolCall,
    },
    /// Private provider reasoning state. It is accumulated but deliberately
    /// does not emit an assistant delta to surface observers.
    ReasoningDelta {
        index: usize,
        provider: String,
        kind: String,
        content: String,
        signature: Option<String>,
    },
    /// Usage normalized into billing classes by the codec. Fields the event
    /// does not report stay `None` and do not overwrite earlier reports.
    Usage {
        usage: TokenUsage,
        input_tokens: Option<u64>,
        output_tokens: Option<u64>,
        total_tokens: Option<u64>,
        cached_input_tokens: Option<u64>,
        cache_miss_input_tokens: Option<u64>,
        cache_creation_input_tokens: Option<u64>,
        reported_cost_usd: Option<String>,
    },
    /// The provider stopped at its output-token limit.
    OutputTruncated,
    /// The provider ended the reply early for another reason.
    OutputStopped(OutputStop),
    Done,
}

/// Provider wire-format codec used by the generic host HTTP adapter.
///
/// Encoding happens before dispatch, so an encoding error is `NotDispatched`.
/// Decoding happens after a successful response, so the host module always
/// classifies a decoding error as `Ambiguous`.
pub trait HttpCodec: Send + Sync + 'static {
    fn encode(&self, attempt: &ProviderAttempt) -> Result<Vec<u8>, String>;
    fn decode(&self, response: &[u8]) -> Result<ChatResponse, String>;

    /// Built-in streaming codecs opt in; custom codecs remain buffered.
    fn response_mode(&self) -> HttpResponseMode {
        HttpResponseMode::Buffered
    }

    /// Decodes one complete SSE record. Empty vectors represent keepalives or
    /// provider records that do not change the neutral response.
    fn decode_sse(
        &self,
        _event: Option<&str>,
        _data: &str,
    ) -> Result<Vec<ProviderStreamEvent>, String> {
        Err("codec does not support server-sent events".into())
    }
}

/// HTTP transport configuration for a caller-selected codec.
#[derive(Clone)]
pub struct GenericHttpConfig {
    pub endpoint: String,
    pub request_timeout: Duration,
    pub max_request_body_bytes: usize,
    pub max_response_body_bytes: usize,
    pub max_error_preview_bytes: usize,
    headers: Vec<(String, String)>,
}

impl GenericHttpConfig {
    #[must_use]
    pub fn new(endpoint: impl Into<String>, request_timeout: Duration) -> Self {
        Self {
            endpoint: endpoint.into(),
            request_timeout,
            max_request_body_bytes: DEFAULT_MAX_REQUEST_BODY_BYTES,
            max_response_body_bytes: DEFAULT_MAX_RESPONSE_BODY_BYTES,
            max_error_preview_bytes: DEFAULT_MAX_ERROR_PREVIEW_BYTES,
            headers: Vec::new(),
        }
    }

    /// Adds a provider header. Idempotency and content type are host-owned.
    pub fn with_header(
        mut self,
        name: impl AsRef<str>,
        value: impl AsRef<str>,
    ) -> Result<Self, TransportError> {
        let name = validate_header_name(name.as_ref())?;
        if name == "content-type" || name == "idempotency-key" {
            return Err(TransportError::not_dispatched(format!(
                "provider header {} is reserved",
                name
            )));
        }
        let value = validate_header_value(value.as_ref())?;
        self.headers.push((name, value));
        Ok(self)
    }

    pub fn with_bearer_token(self, token: impl AsRef<str>) -> Result<Self, TransportError> {
        self.with_header("authorization", format!("Bearer {}", token.as_ref()))
    }
}

impl std::fmt::Debug for GenericHttpConfig {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("GenericHttpConfig")
            .field("endpoint", &self.endpoint)
            .field("request_timeout", &self.request_timeout)
            .field("max_request_body_bytes", &self.max_request_body_bytes)
            .field("max_response_body_bytes", &self.max_response_body_bytes)
            .field("max_error_preview_bytes", &self.max_error_preview_bytes)
            .field(
                "headers",
                &self
                    .headers
                    .iter()
                    .map(|(name, _)| (name.as_str(), "[redacted]"))
                    .collect::<Vec<_>>(),
            )
            .finish()
    }
}

pub struct ProviderIntentEvidence<'a> {
    pub session_id: &'a str,
    pub turn: u64,
    pub idempotency_key: &'a str,
    pub attempt: u32,
    pub request_sha256: &'a str,
}

pub struct ProviderAcceptedEvidence<'a> {
    pub session_id: &'a str,
    pub turn: u64,
    pub idempotency_key: &'a str,
    pub attempt: u32,
    pub response_sha256: &'a str,
}

pub struct ProviderFinishEvidence<'a> {
    pub session_id: &'a str,
    pub turn: u64,
    pub idempotency_key: &'a str,
    pub attempt: u32,
}

/// Optional durable evidence adapter.
///
/// Intent failure is provably pre-dispatch. Accepted/finish failure is
/// ambiguous because the provider has already accepted the request.
pub trait ProviderDispatchJournal: Send + Sync {
    fn record_intent(&self, evidence: ProviderIntentEvidence<'_>) -> Result<(), String>;
    fn record_accepted(&self, evidence: ProviderAcceptedEvidence<'_>) -> Result<(), String>;
    fn record_finish(&self, evidence: ProviderFinishEvidence<'_>) -> Result<(), String>;
}

struct Inner<C> {
    transport: Arc<dyn StreamingHttpTransport>,
    config: GenericHttpConfig,
    codec: C,
    journal: Option<Arc<dyn ProviderDispatchJournal>>,
}

/// Generic HTTP model adapter parameterized only by a wire codec.
#[derive(Clone)]
pub struct GenericHttpModel<C> {
    inner: Arc<Inner<C>>,
}

impl<C: HttpCodec> GenericHttpModel<C> {
    pub fn new(config: GenericHttpConfig, codec: C) -> Result<Self, TransportError> {
        Self::build(config, codec, None, default_transport()?)
    }

    pub fn with_journal(
        config: GenericHttpConfig,
        codec: C,
        journal: Arc<dyn ProviderDispatchJournal>,
    ) -> Result<Self, TransportError> {
        Self::build(config, codec, Some(journal), default_transport()?)
    }

    pub fn with_transport(
        config: GenericHttpConfig,
        codec: C,
        transport: Arc<dyn StreamingHttpTransport>,
    ) -> Result<Self, TransportError> {
        Self::build(config, codec, None, transport)
    }

    pub fn with_transport_and_journal(
        config: GenericHttpConfig,
        codec: C,
        transport: Arc<dyn StreamingHttpTransport>,
        journal: Arc<dyn ProviderDispatchJournal>,
    ) -> Result<Self, TransportError> {
        Self::build(config, codec, Some(journal), transport)
    }

    fn build(
        config: GenericHttpConfig,
        codec: C,
        journal: Option<Arc<dyn ProviderDispatchJournal>>,
        transport: Arc<dyn StreamingHttpTransport>,
    ) -> Result<Self, TransportError> {
        Ok(Self {
            inner: Arc::new(Inner {
                transport,
                config,
                codec,
                journal,
            }),
        })
    }
}

impl<C: HttpCodec> Service<ProviderAttempt> for GenericHttpModel<C> {
    type Response = ChatResponse;
    type Error = TransportError;
    type Future =
        Pin<Box<dyn Future<Output = Result<ChatResponse, TransportError>> + Send + 'static>>;

    fn poll_ready(&mut self, _: &mut Context<'_>) -> Poll<Result<(), Self::Error>> {
        Poll::Ready(Ok(()))
    }

    fn call(&mut self, attempt: ProviderAttempt) -> Self::Future {
        Box::pin(dispatch(Arc::clone(&self.inner), attempt))
    }
}

async fn dispatch<C: HttpCodec>(
    inner: Arc<Inner<C>>,
    attempt: ProviderAttempt,
) -> Result<ChatResponse, TransportError> {
    let payload = inner.codec.encode(&attempt).map_err(|error| {
        TransportError::not_dispatched(format!("provider request could not be encoded: {error}"))
    })?;
    if payload.len() > inner.config.max_request_body_bytes {
        return Err(TransportError::not_dispatched(format!(
            "provider request body exceeds {} bytes",
            inner.config.max_request_body_bytes
        )));
    }
    let cache_identity = CacheRequestIdentity::from_wire_request(
        &payload,
        &inner.config.endpoint,
        attempt.trace.company_id.as_deref(),
    )
    .map_err(|error| {
        TransportError::not_dispatched(format!("cache request identity failed: {error}"))
    })?;
    attempt
        .events
        .emit_lazy(AgentEventKind::ModelRequestEncoded, || {
            serde_json::json!({
                "cache_identity": cache_identity,
                "trace": attempt.trace.to_json(),
                "attempt": attempt.attempt,
            })
        })
        .map_err(|error| {
            TransportError::not_dispatched(format!(
                "cache request identity could not be recorded: {error}"
            ))
        })?;
    let (session_id, turn) = split_cycle_key(&attempt.idempotency_key)?;
    let session_id = session_id.to_owned();
    let request_sha256 = digest_bytes(&payload);
    if let Some(journal) = &inner.journal {
        journal
            .record_intent(ProviderIntentEvidence {
                session_id: &session_id,
                turn,
                idempotency_key: &attempt.idempotency_key,
                attempt: attempt.attempt,
                request_sha256: &request_sha256,
            })
            .map_err(|error| {
                TransportError::not_dispatched(format!(
                    "provider intent could not be durably journaled: {error}"
                ))
            })?;
    }
    let mut headers = vec![
        ("idempotency-key".into(), attempt.idempotency_key.clone()),
        ("content-type".into(), "application/json".into()),
    ];
    if inner.codec.response_mode() == HttpResponseMode::ServerSentEvents {
        headers.push(("accept".into(), "text/event-stream".into()));
    }
    for (name, value) in &inner.config.headers {
        headers.push((name.clone(), value.clone()));
    }
    let dispatch_started = Instant::now();
    let response = inner
        .transport
        .dispatch(HttpRequest {
            endpoint: inner.config.endpoint.clone(),
            timeout: inner.config.request_timeout,
            headers,
            body: payload,
        })
        .await
        .map_err(|error| match error.boundary {
            HttpDispatchBoundary::NotDispatched => TransportError::not_dispatched(error.message),
            HttpDispatchBoundary::Ambiguous => TransportError::ambiguous(error.message),
        })?;
    let status = response.status;
    if (200..300).contains(&status) {
        let is_sse = response
            .header("content-type")
            .is_some_and(|value| value.to_ascii_lowercase().contains("text/event-stream"));
        if inner.codec.response_mode() == HttpResponseMode::ServerSentEvents && is_sse {
            return read_streaming_response(
                inner,
                attempt,
                response,
                session_id,
                turn,
                dispatch_started,
            )
            .await;
        }
        let bytes = read_response_limited(response, inner.config.max_response_body_bytes)
            .await
            .map_err(|error| {
                TransportError::ambiguous(format!(
                    "provider accepted the request but the response was unreadable: {error}"
                ))
            })?;
        let response = inner.codec.decode(&bytes).map_err(|error| {
            TransportError::ambiguous(format!(
                "provider accepted the request but the response was unreadable: {error}"
            ))
        })?;
        if let Some(journal) = &inner.journal {
            let response_sha256 = digest_bytes(&bytes);
            journal
                .record_accepted(ProviderAcceptedEvidence {
                    session_id: &session_id,
                    turn,
                    idempotency_key: &attempt.idempotency_key,
                    attempt: attempt.attempt,
                    response_sha256: &response_sha256,
                })
                .and_then(|_| {
                    journal.record_finish(ProviderFinishEvidence {
                        session_id: &session_id,
                        turn,
                        idempotency_key: &attempt.idempotency_key,
                        attempt: attempt.attempt,
                    })
                })
                .map_err(|error| {
                    TransportError::ambiguous(format!(
                        "provider response was accepted but durable completion evidence failed: {error}"
                    ))
                })?;
        }
        if response.message.is_empty() && response.tool_calls.is_empty() {
            return Err(TransportError::provider_rejected(
                empty_reply(&response),
                empty_reply_is_final(&response),
            ));
        }
        return Ok(response);
    }

    let retry_after = response
        .header("retry-after")
        .and_then(|value| value.parse::<u64>().ok())
        .map(Duration::from_secs);
    let preview = read_response_preview(response, inner.config.max_error_preview_bytes).await;
    let message = format!("provider rejected request: {status}: {preview}");
    let mut error = if status == 429 {
        TransportError::provider_rejected(message, false)
    } else if (400..500).contains(&status) && status != 408 {
        TransportError::provider_rejected(message, true)
    } else {
        TransportError::ambiguous(message)
    };
    if let Some(delay) = retry_after {
        error = error.with_server_delay(delay);
    }
    Err(error)
}

#[derive(Default)]
struct ToolCallAccumulator {
    id: String,
    name: String,
    arguments: String,
}

impl ToolCallAccumulator {
    /// Record the call's id and name, which must not change mid-stream.
    fn identify(
        &mut self,
        index: usize,
        id: Option<String>,
        name: Option<String>,
    ) -> Result<(), String> {
        if let Some(id) = id {
            if !self.id.is_empty() && self.id != id {
                return Err(format!("tool call {index} changed id during stream"));
            }
            self.id = id;
        }
        if let Some(name) = name {
            if !self.name.is_empty() && self.name != name {
                return Err(format!("tool call {index} changed name during stream"));
            }
            self.name = name;
        }
        Ok(())
    }
}

#[derive(Default)]
struct ReasoningAccumulator {
    provider: String,
    kind: String,
    content: String,
    signature: Option<String>,
}

#[derive(Default)]
struct StreamAccumulator {
    message: String,
    tool_calls: BTreeMap<usize, ToolCallAccumulator>,
    reasoning: BTreeMap<usize, ReasoningAccumulator>,
    usage: TokenUsage,
    input_tokens: Option<u64>,
    output_tokens: Option<u64>,
    total_tokens: Option<u64>,
    cached_input_tokens: Option<u64>,
    cache_miss_input_tokens: Option<u64>,
    cache_creation_input_tokens: Option<u64>,
    reported_cost_usd: Option<String>,
    time_to_first_token_ms: Option<u64>,
    output_truncated: bool,
    output_stop: Option<OutputStop>,
    done: bool,
}

impl StreamAccumulator {
    #[allow(clippy::excessive_nesting, reason = "stream event state machine")]
    fn apply(&mut self, event: ProviderStreamEvent) -> Result<Option<String>, String> {
        match event {
            ProviderStreamEvent::TextDelta(text) => {
                self.message.push_str(&text);
                Ok(Some(text))
            }
            ProviderStreamEvent::ToolCallDelta {
                index,
                id,
                name,
                arguments,
            } => {
                let call = self.tool_calls.entry(index).or_default();
                call.identify(index, id, name)?;
                call.arguments.push_str(&arguments);
                Ok(None)
            }
            ProviderStreamEvent::ToolCallDone { index, call: done } => {
                let call = self.tool_calls.entry(index).or_default();
                call.identify(index, Some(done.id), Some(done.name))?;
                call.arguments = done.arguments;
                Ok(None)
            }
            ProviderStreamEvent::ReasoningDelta {
                index,
                provider,
                kind,
                content,
                signature,
            } => {
                let item = self.reasoning.entry(index).or_default();
                if (!item.provider.is_empty() && item.provider != provider)
                    || (!item.kind.is_empty() && item.kind != kind)
                {
                    return Err(format!(
                        "reasoning item {index} changed identity during stream"
                    ));
                }
                item.provider = provider;
                item.kind = kind;
                item.content.push_str(&content);
                if let Some(signature) = signature {
                    item.signature
                        .get_or_insert_with(String::new)
                        .push_str(&signature);
                }
                Ok(None)
            }
            ProviderStreamEvent::Usage {
                usage,
                input_tokens,
                output_tokens,
                total_tokens,
                cached_input_tokens,
                cache_miss_input_tokens,
                cache_creation_input_tokens,
                reported_cost_usd,
            } => {
                self.usage.merge(usage);
                if input_tokens.is_some() {
                    self.input_tokens = input_tokens;
                }
                if output_tokens.is_some() {
                    self.output_tokens = output_tokens;
                }
                if total_tokens.is_some() {
                    self.total_tokens = total_tokens;
                }
                if cached_input_tokens.is_some() {
                    self.cached_input_tokens = cached_input_tokens;
                }
                if cache_miss_input_tokens.is_some() {
                    self.cache_miss_input_tokens = cache_miss_input_tokens;
                }
                if cache_creation_input_tokens.is_some() {
                    self.cache_creation_input_tokens = cache_creation_input_tokens;
                }
                if reported_cost_usd.is_some() {
                    self.reported_cost_usd = reported_cost_usd;
                }
                Ok(None)
            }
            ProviderStreamEvent::OutputTruncated => {
                self.output_truncated = true;
                Ok(None)
            }
            ProviderStreamEvent::OutputStopped(stop) => {
                self.output_stop = Some(stop);
                Ok(None)
            }
            ProviderStreamEvent::Done => {
                self.done = true;
                Ok(None)
            }
        }
    }

    fn finish(self) -> Result<ChatResponse, String> {
        if !self.done {
            return Err("stream ended without a provider finish marker".into());
        }
        let tool_calls = self
            .tool_calls
            .into_values()
            .map(|call| {
                if call.id.is_empty() || call.name.is_empty() {
                    return Err("provider returned an incomplete streamed tool call".into());
                }
                Ok(ProviderToolCall {
                    id: call.id,
                    name: call.name,
                    arguments: call.arguments,
                })
            })
            .collect::<Result<Vec<_>, String>>()?;
        let total_tokens = self.total_tokens.or_else(|| self.usage.total_tokens());
        let reasoning = self
            .reasoning
            .into_values()
            .map(|item| ReasoningItem {
                provider: item.provider,
                kind: item.kind,
                content: item.content,
                signature: item.signature,
            })
            .collect();
        Ok(ChatResponse {
            message: self.message,
            tool_calls,
            total_tokens,
            provider_usage: Some(ProviderUsage {
                input_tokens: self.input_tokens,
                output_tokens: self.output_tokens,
                cached_input_tokens: self.cached_input_tokens,
                cache_miss_input_tokens: self.cache_miss_input_tokens,
                cache_creation_input_tokens: self.cache_creation_input_tokens,
                reported_cost_usd: self.reported_cost_usd,
            }),
            time_to_first_token_ms: self.time_to_first_token_ms,
            reasoning,
            usage: self.usage,
            output_truncated: self.output_truncated,
            output_stop: self.output_stop,
        })
    }
}

#[allow(clippy::excessive_nesting, reason = "bounded streaming decode loop")]
async fn read_streaming_response<C: HttpCodec>(
    inner: Arc<Inner<C>>,
    attempt: ProviderAttempt,
    mut response: HttpResponse,
    session_id: String,
    turn: u64,
    dispatch_started: Instant,
) -> Result<ChatResponse, TransportError> {
    if response
        .content_length
        .is_some_and(|length| length > inner.config.max_response_body_bytes as u64)
    {
        return Err(TransportError::ambiguous(format!(
            "provider accepted the request but response exceeds {} bytes",
            inner.config.max_response_body_bytes
        )));
    }

    let mut raw_bytes = 0usize;
    let mut digest = Sha256::new();
    let mut decoder = SseDecoder::default();
    let mut accumulator = StreamAccumulator::default();
    'chunks: while let Some(chunk) = response.next_chunk().await.map_err(|error| {
        TransportError::ambiguous(format!(
            "provider accepted the request but the response stream failed: {error}"
        ))
    })? {
        raw_bytes = raw_bytes.saturating_add(chunk.len());
        if raw_bytes > inner.config.max_response_body_bytes {
            return Err(TransportError::ambiguous(format!(
                "provider accepted the request but response exceeds {} bytes",
                inner.config.max_response_body_bytes
            )));
        }
        digest.update(&chunk);
        for frame in decoder.push(&chunk).map_err(stream_decode_error)? {
            for event in inner
                .codec
                .decode_sse(frame.event.as_deref(), &frame.data)
                .map_err(stream_decode_error)?
            {
                if accumulator.time_to_first_token_ms.is_none()
                    && matches!(
                        &event,
                        ProviderStreamEvent::TextDelta(_)
                            | ProviderStreamEvent::ToolCallDelta { .. }
                            | ProviderStreamEvent::ToolCallDone { .. }
                            | ProviderStreamEvent::ReasoningDelta { .. }
                    )
                {
                    accumulator.time_to_first_token_ms = Some(
                        dispatch_started
                            .elapsed()
                            .as_millis()
                            .min(u128::from(u64::MAX)) as u64,
                    );
                }
                if let Some(text) = accumulator.apply(event).map_err(stream_decode_error)? {
                    attempt
                        .events
                        .emit_lazy(
                            AgentEventKind::AssistantDelta,
                            || serde_json::json!({ "content": text }),
                        )
                        .map_err(|error| {
                            TransportError::ambiguous(format!(
                                "provider delta could not be emitted: {error}"
                            ))
                        })?;
                }
                if accumulator.done {
                    break 'chunks;
                }
            }
        }
    }
    if !accumulator.done {
        decoder.finish().map_err(stream_decode_error)?;
    }
    let response = accumulator.finish().map_err(stream_decode_error)?;
    if let Some(journal) = &inner.journal {
        let response_sha256 = format!("{:x}", digest.finalize());
        journal
            .record_accepted(ProviderAcceptedEvidence {
                session_id: &session_id,
                turn,
                idempotency_key: &attempt.idempotency_key,
                attempt: attempt.attempt,
                response_sha256: &response_sha256,
            })
            .and_then(|_| {
                journal.record_finish(ProviderFinishEvidence {
                    session_id: &session_id,
                    turn,
                    idempotency_key: &attempt.idempotency_key,
                    attempt: attempt.attempt,
                })
            })
            .map_err(|error| {
                TransportError::ambiguous(format!(
                    "provider response was accepted but durable completion evidence failed: {error}"
                ))
            })?;
    }
    if response.message.is_empty() && response.tool_calls.is_empty() {
        return Err(TransportError::provider_rejected(
            empty_reply(&response),
            empty_reply_is_final(&response),
        ));
    }
    Ok(response)
}

/// Whether an empty reply would come back the same if asked again: one the
/// content filter withheld, or one cut off at the output-token limit before
/// any content. A reply with nothing in it, or one the provider interrupted
/// (overloaded, aborted), can differ next time, so it may be retried.
fn empty_reply_is_final(response: &ChatResponse) -> bool {
    match &response.output_stop {
        Some(OutputStop::Filtered) => true,
        Some(OutputStop::Interrupted(_)) => false,
        None => response.output_truncated,
    }
}

/// Why a completed request with nothing in it is refused. A reply cut off at
/// the output-token limit, interrupted or filtered says so, in the
/// executor's wording.
fn empty_reply(response: &ChatResponse) -> &'static str {
    match &response.output_stop {
        Some(OutputStop::Interrupted(_)) => {
            "provider interrupted the reply before producing any content"
        }
        Some(OutputStop::Filtered) => "provider's content filter withheld the whole reply",
        None if response.output_truncated => {
            "provider hit its output-token limit before producing any content"
        }
        None => {
            "provider completed the request but returned neither message content nor tool calls"
        }
    }
}

fn stream_decode_error(error: impl std::fmt::Display) -> TransportError {
    TransportError::ambiguous(format!(
        "provider accepted the request but the response stream was invalid: {error}"
    ))
}

/// Incrementally decode server-sent event records. Callers must bound the
/// total bytes they feed to the decoder.
#[derive(Default)]
pub struct SseDecoder {
    pending: Vec<u8>,
}

#[cfg_attr(any(test, fuzzing), derive(Debug, PartialEq))]
pub struct SseFrame {
    pub event: Option<String>,
    pub data: String,
}

impl SseDecoder {
    /// Feed a byte chunk and return completed records.
    pub fn push(&mut self, chunk: &[u8]) -> Result<Vec<SseFrame>, String> {
        self.pending.extend_from_slice(chunk);
        let mut frames = Vec::new();
        while let Some((end, delimiter_len)) = find_sse_delimiter(&self.pending) {
            let record = self.pending[..end].to_vec();
            self.pending.drain(..end + delimiter_len);
            if let Some(frame) = parse_sse_frame(&record)? {
                frames.push(frame);
            }
        }
        Ok(frames)
    }

    /// Reject an incomplete trailing record at end of stream.
    pub fn finish(&self) -> Result<(), String> {
        if self.pending.iter().all(u8::is_ascii_whitespace) {
            Ok(())
        } else {
            Err("stream ended in a partial SSE record".into())
        }
    }
}

fn find_sse_delimiter(bytes: &[u8]) -> Option<(usize, usize)> {
    for index in 0..bytes.len() {
        let first = match bytes[index] {
            b'\n' => 1,
            b'\r' if bytes.get(index + 1) == Some(&b'\n') => 2,
            b'\r' => 1,
            _ => continue,
        };
        let second = match bytes.get(index + first) {
            Some(b'\n') => 1,
            Some(b'\r') if bytes.get(index + first + 1) == Some(&b'\n') => 2,
            Some(b'\r') => 1,
            _ => continue,
        };
        return Some((index, first + second));
    }
    None
}

fn parse_sse_frame(record: &[u8]) -> Result<Option<SseFrame>, String> {
    let record = std::str::from_utf8(record).map_err(|error| error.to_string())?;
    let mut event = None;
    let mut data = Vec::new();
    for line in record.split(['\r', '\n']) {
        if line.starts_with(':') || line.is_empty() {
            continue;
        }
        let (field, value) = line.split_once(':').unwrap_or((line, ""));
        let value = value.strip_prefix(' ').unwrap_or(value);
        match field {
            "event" => event = Some(value.to_owned()),
            "data" => data.push(value),
            _ => {}
        }
    }
    if data.is_empty() {
        return Ok(None);
    }
    Ok(Some(SseFrame {
        event,
        data: data.join("\n"),
    }))
}

fn digest_bytes(bytes: &[u8]) -> String {
    format!("{:x}", Sha256::digest(bytes))
}

fn split_cycle_key(key: &str) -> Result<(&str, u64), TransportError> {
    let (session_id, turn) = key.rsplit_once(':').ok_or_else(|| {
        TransportError::not_dispatched("provider key is not in session:turn format")
    })?;
    if session_id.is_empty() {
        return Err(TransportError::not_dispatched(
            "provider key has an empty session id",
        ));
    }
    let turn = turn
        .parse::<u64>()
        .map_err(|_| TransportError::not_dispatched("provider key turn is not numeric"))?;
    Ok((session_id, turn))
}

async fn read_response_limited(
    mut response: HttpResponse,
    max_bytes: usize,
) -> Result<Vec<u8>, String> {
    if response
        .content_length
        .is_some_and(|length| length > max_bytes as u64)
    {
        return Err(format!("response exceeds {max_bytes} bytes"));
    }
    let mut bytes = Vec::new();
    while let Some(chunk) = response.next_chunk().await? {
        if bytes.len().saturating_add(chunk.len()) > max_bytes {
            return Err(format!("response exceeds {max_bytes} bytes"));
        }
        bytes.extend_from_slice(&chunk);
    }
    Ok(bytes)
}

async fn read_response_preview(mut response: HttpResponse, max_bytes: usize) -> String {
    let mut bytes = Vec::new();
    while bytes.len() < max_bytes {
        let Ok(Some(chunk)) = response.next_chunk().await else {
            break;
        };
        let remaining = max_bytes - bytes.len();
        bytes.extend_from_slice(&chunk[..chunk.len().min(remaining)]);
        if chunk.len() > remaining {
            bytes.extend_from_slice(b"\n[truncated]");
            break;
        }
    }
    String::from_utf8_lossy(&bytes).into_owned()
}

fn validate_header_name(name: &str) -> Result<String, TransportError> {
    let valid = !name.is_empty()
        && name.bytes().all(|byte| {
            byte.is_ascii_alphanumeric()
                || matches!(
                    byte,
                    b'!' | b'#'
                        | b'$'
                        | b'%'
                        | b'&'
                        | b'\''
                        | b'*'
                        | b'+'
                        | b'-'
                        | b'.'
                        | b'^'
                        | b'_'
                        | b'`'
                        | b'|'
                        | b'~'
                )
        });
    if !valid {
        return Err(TransportError::not_dispatched(
            "invalid provider header name",
        ));
    }
    Ok(name.to_ascii_lowercase())
}

fn validate_header_value(value: &str) -> Result<String, TransportError> {
    if value
        .bytes()
        .all(|byte| byte == b'\t' || (b' '..=b'~').contains(&byte))
    {
        Ok(value.to_owned())
    } else {
        Err(TransportError::not_dispatched(
            "invalid provider header value",
        ))
    }
}

#[cfg(all(feature = "native-http", not(target_arch = "wasm32")))]
fn default_transport() -> Result<Arc<dyn StreamingHttpTransport>, TransportError> {
    crate::ReqwestTransport::shared().map_err(|error| TransportError::not_dispatched(error.message))
}

#[cfg(not(all(feature = "native-http", not(target_arch = "wasm32"))))]
fn default_transport() -> Result<Arc<dyn StreamingHttpTransport>, TransportError> {
    Err(TransportError::not_dispatched(
        "no HTTP host adapter compiled; enable native-http",
    ))
}

#[cfg(test)]
mod sse_properties {
    use super::{SseDecoder, SseFrame};
    use proptest::prelude::*;

    /// Every frame `bytes` decodes to when it arrives in `chunks`, and
    /// whether the stream ends cleanly; `Err` once a record is invalid.
    fn decode(bytes: &[u8], cuts: &[usize]) -> Result<(Vec<SseFrame>, bool), String> {
        let mut decoder = SseDecoder::default();
        let mut frames = Vec::new();
        let mut at = 0;
        let mut ends: Vec<usize> = cuts.iter().map(|c| c % (bytes.len() + 1)).collect();
        ends.sort_unstable();
        ends.push(bytes.len());
        for end in ends {
            frames.extend(decoder.push(&bytes[at..end])?);
            at = end;
        }
        Ok((frames, decoder.finish().is_ok()))
    }

    /// An SSE stream: records of `event:`, `data:` and comment lines, each
    /// ended by LF, CRLF or CR line endings.
    fn stream() -> impl Strategy<Value = Vec<u8>> {
        let line = prop_oneof![
            "[a-z{}\":, ]{0,12}".prop_map(|d| format!("data: {d}")),
            "[a-z_]{1,8}".prop_map(|e| format!("event: {e}")),
            "[a-z ]{0,8}".prop_map(|c| format!(":{c}")),
        ];
        let record = (prop::collection::vec(line, 1..4), 0u8..3);
        prop::collection::vec(record, 0..6).prop_map(|records| {
            let mut out = String::new();
            for (lines, style) in records {
                let (eol, end) = match style {
                    0 => ("\n", "\n\n"),
                    1 => ("\r\n", "\r\n\r\n"),
                    _ => ("\r", "\r\r"),
                };
                out.push_str(&lines.join(eol));
                out.push_str(end);
            }
            out.into_bytes()
        })
    }

    #[test]
    fn cr_only_records_decode_across_chunk_boundaries() {
        let bytes = b"event: message\rdata: first\rdata: second\r\r";
        let expected = decode(bytes, &[]).unwrap();
        assert_eq!(expected.0.len(), 1);
        assert_eq!(expected.0[0].event.as_deref(), Some("message"));
        assert_eq!(expected.0[0].data, "first\nsecond");
        assert!(expected.1);
        for cut in 0..=bytes.len() {
            assert_eq!(decode(bytes, &[cut]).unwrap(), expected, "cut {cut}");
        }
    }

    proptest! {
        /// The frames do not depend on how the network cut the bytes.
        #[test]
        fn frames_do_not_depend_on_chunking(
            bytes in stream(),
            cuts in prop::collection::vec(any::<usize>(), 0..8),
        ) {
            let whole = decode(&bytes, &[]);
            prop_assert!(whole.is_ok(), "{:?}", whole);
            prop_assert_eq!(decode(&bytes, &cuts), whole);
        }

        /// The same for any bytes at all: equal frames, or an error both ways.
        #[test]
        fn any_bytes_decode_the_same_however_cut(
            bytes in prop::collection::vec(any::<u8>(), 0..96),
            cuts in prop::collection::vec(any::<usize>(), 0..8),
        ) {
            let whole = decode(&bytes, &[]);
            let cut = decode(&bytes, &cuts);
            match (&whole, &cut) {
                (Ok(a), Ok(b)) => prop_assert_eq!(a, b),
                (Err(_), Err(_)) => {}
                _ => prop_assert!(false, "whole {:?} but cut {:?}", whole, cut),
            }
        }
    }
}
