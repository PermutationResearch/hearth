//! A scripted model server for tests.
//!
//! It speaks two wire formats, both streaming (server-sent events) and not:
//! - OpenAI chat completions, at `/v1/chat/completions`;
//! - Anthropic Messages, at `/v1/messages`.
//!
//! Replies come from a script, in order, whichever format a request uses. A
//! reply can be text, tool calls, or both, with the token usage to report; it
//! can require the request to contain some text, fail with an HTTP status, or
//! stream slowly. Every valid JSON request is recorded. Nothing is random, so a test run
//! is the same every time.
//!
//! A request after the script runs out, or one missing its expected text, gets
//! an HTTP 400 that names the problem, so a test fails loudly instead of
//! hanging or quietly reusing a reply.

use std::collections::VecDeque;
use std::convert::Infallible;
use std::io::Write;
use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::Router;
use axum::body::{Body, Bytes};
use axum::extract::State;
use axum::http::{HeaderMap, StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::post;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

/// Characters per streamed text delta: small enough that every reply of a few
/// words arrives in several pieces.
const TEXT_CHUNK_CHARS: usize = 16;

/// One scripted model reply.
#[derive(Clone, Debug, Default, Deserialize, Serialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Reply {
    /// The assistant's text (may be empty when it only calls tools).
    #[serde(default)]
    pub text: String,
    /// Tool calls, in order.
    #[serde(default)]
    pub tool_calls: Vec<ScriptedCall>,
    /// Token usage to report.
    #[serde(default)]
    pub usage: Usage,
    /// Text the raw request body must contain, or the reply is refused.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expect: Option<String>,
    /// Report the output as cut off at the token limit.
    #[serde(default)]
    pub truncated: bool,
    /// The OpenAI Chat Completions `finish_reason` to report instead of the
    /// one the reply implies (`stop`, `tool_calls` or `length`), for example
    /// `content_filter` or `insufficient_system_resource`. Other APIs ignore
    /// it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub finish_reason: Option<String>,
    /// Answer with this HTTP error instead of a reply.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<ScriptedError>,
    /// Pause between streamed events, in milliseconds.
    #[serde(default)]
    pub chunk_delay_ms: u64,
    /// A private reasoning item (OpenAI Responses `{"type": "reasoning", ...}`)
    /// to return before the text and calls. Other APIs ignore it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reasoning: Option<Value>,
    /// Send each OpenAI Responses call's arguments only whole, once the call
    /// is done, with no deltas, as OpenAI's ChatGPT-plan route does for
    /// parallel calls. Other APIs ignore it.
    #[serde(default)]
    pub whole_call_arguments: bool,
}

/// A tool call the model makes.
#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct ScriptedCall {
    pub id: String,
    pub name: String,
    pub arguments: Value,
}

/// Token usage as a provider reports it.
#[derive(Clone, Copy, Debug, Default, Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Usage {
    #[serde(default)]
    pub input_tokens: u64,
    #[serde(default)]
    pub output_tokens: u64,
    #[serde(default)]
    pub cache_read_tokens: u64,
    #[serde(default)]
    pub cache_write_tokens: u64,
}

/// An HTTP error in place of a reply (for example 429 or 529).
#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct ScriptedError {
    pub status: u16,
    pub message: String,
}

impl Reply {
    pub fn text(text: impl Into<String>) -> Self {
        Self {
            text: text.into(),
            ..Self::default()
        }
    }

    pub fn tool(id: impl Into<String>, name: impl Into<String>, arguments: Value) -> Self {
        Self::default().and_tool(id, name, arguments)
    }

    pub fn error(status: u16, message: impl Into<String>) -> Self {
        Self {
            error: Some(ScriptedError {
                status,
                message: message.into(),
            }),
            ..Self::default()
        }
    }

    #[must_use]
    pub fn and_tool(
        mut self,
        id: impl Into<String>,
        name: impl Into<String>,
        arguments: Value,
    ) -> Self {
        self.tool_calls.push(ScriptedCall {
            id: id.into(),
            name: name.into(),
            arguments,
        });
        self
    }

    #[must_use]
    pub fn expecting(mut self, text: impl Into<String>) -> Self {
        self.expect = Some(text.into());
        self
    }

    #[must_use]
    pub fn with_usage(mut self, usage: Usage) -> Self {
        self.usage = usage;
        self
    }

    #[must_use]
    pub fn truncated(mut self) -> Self {
        self.truncated = true;
        self
    }

    /// Finish with this Chat Completions `finish_reason`.
    #[must_use]
    pub fn finishing(mut self, reason: impl Into<String>) -> Self {
        self.finish_reason = Some(reason.into());
        self
    }

    #[must_use]
    pub fn with_reasoning(mut self, item: Value) -> Self {
        self.reasoning = Some(item);
        self
    }

    #[must_use]
    pub fn slow(mut self, chunk_delay_ms: u64) -> Self {
        self.chunk_delay_ms = chunk_delay_ms;
        self
    }

    #[must_use]
    pub fn whole_call_arguments(mut self) -> Self {
        self.whole_call_arguments = true;
        self
    }
}

/// Which wire format a request used.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum Api {
    OpenAiChat,
    AnthropicMessages,
    OpenAiResponses,
}

/// One request as the server saw it.
#[derive(Clone, Debug, Serialize)]
pub struct Recorded {
    pub api: Api,
    /// Header names in lower case, with their values.
    pub headers: Vec<(String, String)>,
    pub body: Value,
    /// The script position that answered it; `None` when it was refused.
    pub reply: Option<usize>,
}

impl Recorded {
    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(n, _)| n.eq_ignore_ascii_case(name))
            .map(|(_, v)| v.as_str())
    }
}

struct Shared {
    replies: VecDeque<Reply>,
    served: usize,
    requests: Vec<Recorded>,
    record_to: Option<PathBuf>,
    record_failed: bool,
    /// The window `/props` reports, as llama.cpp's server does; unset: 404.
    context_window: Option<u64>,
    /// The loaded models `/api/ps` lists, as Ollama does; unset: 404.
    loaded: Option<Vec<(String, u64)>>,
}

/// A running scripted model server. It stops when dropped.
pub struct ScriptedModel {
    addr: SocketAddr,
    shared: Arc<Mutex<Shared>>,
    task: tokio::task::JoinHandle<()>,
}

impl ScriptedModel {
    /// Serve `script` on a free loopback port.
    pub async fn start(script: Vec<Reply>) -> std::io::Result<Self> {
        Self::serve(SocketAddr::from(([127, 0, 0, 1], 0)), script, None).await
    }

    /// Serve `script` on `addr`, also appending each request as one JSON line
    /// to `record_to` when given.
    pub async fn serve(
        addr: SocketAddr,
        script: Vec<Reply>,
        record_to: Option<PathBuf>,
    ) -> std::io::Result<Self> {
        if let Some(path) = &record_to {
            std::fs::OpenOptions::new()
                .create(true)
                .append(true)
                .open(path)?;
        }
        let shared = Arc::new(Mutex::new(Shared {
            replies: script.into(),
            served: 0,
            requests: Vec::new(),
            record_to,
            record_failed: false,
            context_window: None,
            loaded: None,
        }));
        let router = Router::new()
            .route("/v1/chat/completions", post(openai))
            .route("/v1/messages", post(anthropic))
            .route("/v1/responses", post(responses))
            .route("/props", axum::routing::get(props))
            .route("/api/ps", axum::routing::get(ps))
            .fallback(|| async { refuse(StatusCode::NOT_FOUND, "scripted model: no such route") })
            .with_state(shared.clone());
        let listener = tokio::net::TcpListener::bind(addr).await?;
        let addr = listener.local_addr()?;
        let task = tokio::spawn(async move {
            let _ = axum::serve(listener, router).await;
        });
        Ok(Self { addr, shared, task })
    }

    /// Stop the server and wait until its serving task has ended.
    pub async fn shutdown(mut self) {
        self.task.abort();
        let _ = (&mut self.task).await;
    }

    /// The base URL both clients take: `http://127.0.0.1:<port>/v1`.
    pub fn base_url(&self) -> String {
        format!("http://{}/v1", self.addr)
    }

    pub fn addr(&self) -> SocketAddr {
        self.addr
    }

    /// Every request so far, in arrival order.
    pub fn requests(&self) -> Vec<Recorded> {
        self.shared.lock().unwrap().requests.clone()
    }

    /// Replies not yet used.
    pub fn remaining(&self) -> usize {
        self.shared.lock().unwrap().replies.len()
    }

    /// Report `tokens` as the served context window on `/props`
    /// (`default_generation_settings.n_ctx`, as llama.cpp does); `None`
    /// answers 404, like a server that does not say.
    pub fn set_context_window(&self, tokens: Option<u64>) {
        self.shared.lock().unwrap().context_window = tokens;
    }

    /// List `models` (name, context length) as loaded on `/api/ps`, as
    /// Ollama does; an empty list is a server whose model is not loaded
    /// yet, and `None` answers 404.
    pub fn set_loaded_models(&self, models: Option<Vec<(String, u64)>>) {
        self.shared.lock().unwrap().loaded = models;
    }
}

impl Drop for ScriptedModel {
    fn drop(&mut self) {
        self.task.abort();
    }
}

async fn openai(
    State(shared): State<Arc<Mutex<Shared>>>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    answer(&shared, Api::OpenAiChat, &headers, &body)
}

async fn anthropic(
    State(shared): State<Arc<Mutex<Shared>>>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    answer(&shared, Api::AnthropicMessages, &headers, &body)
}

async fn responses(
    State(shared): State<Arc<Mutex<Shared>>>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    answer(&shared, Api::OpenAiResponses, &headers, &body)
}

fn answer(shared: &Mutex<Shared>, api: Api, headers: &HeaderMap, raw: &[u8]) -> Response {
    let Ok(body) = serde_json::from_slice::<Value>(raw) else {
        return refuse(
            StatusCode::BAD_REQUEST,
            "scripted model: the request body is not JSON",
        );
    };
    let raw_text = String::from_utf8_lossy(raw);
    let (reply, position) = {
        let mut shared = shared.lock().unwrap();
        if shared.record_failed {
            return refuse(
                StatusCode::INTERNAL_SERVER_ERROR,
                "scripted model: request recording failed",
            );
        }
        let next = shared.replies.front().cloned();
        let position = shared.served;
        let refused = match &next {
            None => true,
            Some(reply) => reply
                .expect
                .as_deref()
                .is_some_and(|want| !raw_text.contains(want)),
        };
        let recorded = Recorded {
            api,
            headers: headers
                .iter()
                .map(|(n, v)| {
                    (
                        n.as_str().to_owned(),
                        String::from_utf8_lossy(v.as_bytes()).into_owned(),
                    )
                })
                .collect(),
            body: body.clone(),
            reply: (!refused).then_some(position),
        };
        if let Some(path) = &shared.record_to {
            let write = (|| -> std::io::Result<()> {
                let mut file = std::fs::OpenOptions::new()
                    .create(true)
                    .append(true)
                    .open(path)?;
                let encoded = serde_json::to_string(&recorded).map_err(std::io::Error::other)?;
                writeln!(file, "{encoded}")
            })();
            if let Err(error) = write {
                eprintln!("scripted model: request recording failed: {error}");
                shared.record_failed = true;
                return refuse(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    "scripted model: request recording failed",
                );
            }
        }
        shared.requests.push(recorded);
        if next.is_some() {
            shared.replies.pop_front();
            shared.served += 1;
        }
        (next, position)
    };
    let Some(reply) = reply else {
        return refuse(
            StatusCode::BAD_REQUEST,
            &format!("scripted model: script exhausted after {position} replies"),
        );
    };
    if let Some(want) = &reply.expect
        && !raw_text.contains(want.as_str())
    {
        return refuse(
            StatusCode::BAD_REQUEST,
            &format!("scripted model: reply {position} expected the request to contain {want:?}"),
        );
    }
    if let Some(error) = &reply.error {
        let status =
            StatusCode::from_u16(error.status).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR);
        return refuse(status, &error.message);
    }
    let stream = body["stream"].as_bool() == Some(true);
    let model = body["model"].as_str().unwrap_or("scripted").to_owned();
    match (api, stream) {
        (Api::OpenAiChat, false) => json_response(openai_json(&reply, &model, position)),
        (Api::OpenAiChat, true) => sse_response(
            openai_events(&reply, &model, position),
            reply.chunk_delay_ms,
        ),
        (Api::AnthropicMessages, false) => json_response(anthropic_json(&reply, &model, position)),
        (Api::AnthropicMessages, true) => sse_response(
            anthropic_events(&reply, &model, position),
            reply.chunk_delay_ms,
        ),
        (Api::OpenAiResponses, false) => json_response(responses_json(&reply, &model, position)),
        (Api::OpenAiResponses, true) => sse_response(
            responses_events(&reply, &model, position),
            reply.chunk_delay_ms,
        ),
    }
}

/// `GET /api/ps`: the models set with [`ScriptedModel::set_loaded_models`].
async fn ps(State(shared): State<Arc<Mutex<Shared>>>) -> Response {
    let loaded = shared.lock().unwrap().loaded.clone();
    match loaded {
        Some(models) => (
            [(header::CONTENT_TYPE, "application/json")],
            json!({"models": models.iter().map(|(name, n)| json!({
                "name": name, "model": name, "context_length": n,
            })).collect::<Vec<_>>()})
            .to_string(),
        )
            .into_response(),
        None => refuse(
            StatusCode::NOT_FOUND,
            "scripted model: not an Ollama server",
        ),
    }
}

/// `GET /props`: the window set with [`ScriptedModel::set_context_window`].
async fn props(State(shared): State<Arc<Mutex<Shared>>>) -> Response {
    match shared.lock().unwrap().context_window {
        Some(n) => (
            [(header::CONTENT_TYPE, "application/json")],
            json!({"default_generation_settings": {"n_ctx": n}}).to_string(),
        )
            .into_response(),
        None => refuse(StatusCode::NOT_FOUND, "scripted model: no window to report"),
    }
}

fn refuse(status: StatusCode, message: &str) -> Response {
    (
        status,
        [(header::CONTENT_TYPE, "application/json")],
        json!({"error": {"type": "scripted_model_error", "message": message}}).to_string(),
    )
        .into_response()
}

fn json_response(body: Value) -> Response {
    (
        [(header::CONTENT_TYPE, "application/json")],
        body.to_string(),
    )
        .into_response()
}

/// Server-sent events, one frame per item, optionally paced.
fn sse_response(frames: Vec<String>, delay_ms: u64) -> Response {
    let delay = Duration::from_millis(delay_ms);
    let stream = futures_util::stream::unfold(frames.into_iter(), move |mut frames| async move {
        let frame = frames.next()?;
        if !delay.is_zero() {
            tokio::time::sleep(delay).await;
        }
        Some((Ok::<_, Infallible>(Bytes::from(frame)), frames))
    });
    (
        [
            (header::CONTENT_TYPE, "text/event-stream"),
            (header::CACHE_CONTROL, "no-cache"),
        ],
        Body::from_stream(stream),
    )
        .into_response()
}

fn text_pieces(text: &str) -> Vec<String> {
    let chars: Vec<char> = text.chars().collect();
    chars
        .chunks(TEXT_CHUNK_CHARS)
        .map(|c| c.iter().collect())
        .collect()
}

/// Tool arguments as JSON text, split in two so clients must join deltas.
fn argument_halves(arguments: &Value) -> (String, String) {
    let text = arguments.to_string();
    let mid = text
        .char_indices()
        .nth(text.chars().count() / 2)
        .map_or(text.len(), |(i, _)| i);
    (text[..mid].to_owned(), text[mid..].to_owned())
}

fn openai_finish(reply: &Reply) -> String {
    if let Some(reason) = &reply.finish_reason {
        return reason.clone();
    }
    if reply.truncated {
        "length"
    } else if reply.tool_calls.is_empty() {
        "stop"
    } else {
        "tool_calls"
    }
    .to_owned()
}

fn openai_usage(usage: &Usage) -> Value {
    json!({
        "prompt_tokens": usage.input_tokens,
        "completion_tokens": usage.output_tokens,
        "total_tokens": usage.input_tokens + usage.output_tokens,
        // As OpenRouter reports them: cached and written tokens are part of
        // `prompt_tokens`.
        "prompt_tokens_details": {
            "cached_tokens": usage.cache_read_tokens,
            "cache_write_tokens": usage.cache_write_tokens,
        },
    })
}

fn openai_json(reply: &Reply, model: &str, position: usize) -> Value {
    let mut message = json!({"role": "assistant", "content": reply.text});
    if !reply.tool_calls.is_empty() {
        message["tool_calls"] = reply
            .tool_calls
            .iter()
            .map(|c| json!({"id": c.id, "type": "function", "function": {"name": c.name, "arguments": c.arguments.to_string()}}))
            .collect();
    }
    json!({
        "id": format!("chatcmpl-scripted-{position}"),
        "object": "chat.completion",
        "model": model,
        "choices": [{"index": 0, "message": message, "finish_reason": openai_finish(reply)}],
        "usage": openai_usage(&reply.usage),
    })
}

fn openai_events(reply: &Reply, model: &str, position: usize) -> Vec<String> {
    let id = format!("chatcmpl-scripted-{position}");
    let chunk = |delta: Value, finish: Value| {
        let data = json!({
            "id": id, "object": "chat.completion.chunk", "model": model,
            "choices": [{"index": 0, "delta": delta, "finish_reason": finish}],
        });
        format!("data: {data}\n\n")
    };
    let mut frames = vec![chunk(
        json!({"role": "assistant", "content": ""}),
        Value::Null,
    )];
    for piece in text_pieces(&reply.text) {
        frames.push(chunk(json!({"content": piece}), Value::Null));
    }
    for (index, call) in reply.tool_calls.iter().enumerate() {
        let (first, second) = argument_halves(&call.arguments);
        frames.push(chunk(
            json!({"tool_calls": [{"index": index, "id": call.id, "type": "function", "function": {"name": call.name, "arguments": first}}]}),
            Value::Null,
        ));
        frames.push(chunk(
            json!({"tool_calls": [{"index": index, "function": {"arguments": second}}]}),
            Value::Null,
        ));
    }
    frames.push(chunk(json!({}), json!(openai_finish(reply))));
    let usage = json!({"id": id, "object": "chat.completion.chunk", "model": model, "choices": [], "usage": openai_usage(&reply.usage)});
    frames.push(format!("data: {usage}\n\n"));
    frames.push("data: [DONE]\n\n".to_owned());
    frames
}

fn anthropic_stop(reply: &Reply) -> &'static str {
    if reply.truncated {
        "max_tokens"
    } else if reply.tool_calls.is_empty() {
        "end_turn"
    } else {
        "tool_use"
    }
}

fn anthropic_json(reply: &Reply, model: &str, position: usize) -> Value {
    let mut content = Vec::new();
    if !reply.text.is_empty() {
        content.push(json!({"type": "text", "text": reply.text}));
    }
    for call in &reply.tool_calls {
        content.push(
            json!({"type": "tool_use", "id": call.id, "name": call.name, "input": call.arguments}),
        );
    }
    json!({
        "id": format!("msg_scripted_{position}"),
        "type": "message",
        "role": "assistant",
        "model": model,
        "content": content,
        "stop_reason": anthropic_stop(reply),
        "usage": {
            "input_tokens": reply.usage.input_tokens,
            "output_tokens": reply.usage.output_tokens,
            "cache_read_input_tokens": reply.usage.cache_read_tokens,
            "cache_creation_input_tokens": reply.usage.cache_write_tokens,
        },
    })
}

fn anthropic_events(reply: &Reply, model: &str, position: usize) -> Vec<String> {
    let event = |name: &str, data: Value| format!("event: {name}\ndata: {data}\n\n");
    let mut frames = vec![event(
        "message_start",
        json!({"type": "message_start", "message": {
            "id": format!("msg_scripted_{position}"), "type": "message", "role": "assistant",
            "model": model, "content": [], "stop_reason": null,
            "usage": {
                "input_tokens": reply.usage.input_tokens,
                "output_tokens": 0,
                "cache_read_input_tokens": reply.usage.cache_read_tokens,
                "cache_creation_input_tokens": reply.usage.cache_write_tokens,
            },
        }}),
    )];
    let mut index = 0;
    if !reply.text.is_empty() {
        frames.push(event(
            "content_block_start",
            json!({"type": "content_block_start", "index": index, "content_block": {"type": "text", "text": ""}}),
        ));
        for piece in text_pieces(&reply.text) {
            frames.push(event(
                "content_block_delta",
                json!({"type": "content_block_delta", "index": index, "delta": {"type": "text_delta", "text": piece}}),
            ));
        }
        frames.push(event(
            "content_block_stop",
            json!({"type": "content_block_stop", "index": index}),
        ));
        index += 1;
    }
    for call in &reply.tool_calls {
        let (first, second) = argument_halves(&call.arguments);
        frames.push(event(
            "content_block_start",
            json!({"type": "content_block_start", "index": index, "content_block": {"type": "tool_use", "id": call.id, "name": call.name, "input": {}}}),
        ));
        for part in [first, second] {
            frames.push(event(
                "content_block_delta",
                json!({"type": "content_block_delta", "index": index, "delta": {"type": "input_json_delta", "partial_json": part}}),
            ));
        }
        frames.push(event(
            "content_block_stop",
            json!({"type": "content_block_stop", "index": index}),
        ));
        index += 1;
    }
    frames.push(event(
        "message_delta",
        json!({"type": "message_delta", "delta": {"stop_reason": anthropic_stop(reply)}, "usage": {"output_tokens": reply.usage.output_tokens}}),
    ));
    frames.push(event("message_stop", json!({"type": "message_stop"})));
    frames
}

/// The Responses output items: the reasoning item, the message, then calls.
fn responses_output(reply: &Reply) -> Vec<Value> {
    let mut output: Vec<Value> = reply.reasoning.iter().cloned().collect();
    if !reply.text.is_empty() {
        output.push(json!({
            "type": "message", "role": "assistant", "status": "completed",
            "content": [{"type": "output_text", "text": reply.text, "annotations": []}],
        }));
    }
    output.extend(reply.tool_calls.iter().map(responses_call));
    output
}

/// A finished Responses call item.
fn responses_call(call: &ScriptedCall) -> Value {
    json!({
        "type": "function_call", "call_id": call.id, "name": call.name,
        "arguments": call.arguments.to_string(), "status": "completed",
    })
}

fn responses_json(reply: &Reply, model: &str, position: usize) -> Value {
    let mut response = json!({
        "id": format!("resp_scripted_{position}"),
        "object": "response",
        "model": model,
        "status": if reply.truncated { "incomplete" } else { "completed" },
        "output": responses_output(reply),
        "usage": {
            "input_tokens": reply.usage.input_tokens,
            "output_tokens": reply.usage.output_tokens,
            "total_tokens": reply.usage.input_tokens + reply.usage.output_tokens,
            // Responses counts cached input inside `input_tokens`.
            "input_tokens_details": {"cached_tokens": reply.usage.cache_read_tokens},
        },
    });
    if reply.truncated {
        response["incomplete_details"] = json!({"reason": "max_output_tokens"});
    }
    response
}

fn responses_events(reply: &Reply, model: &str, position: usize) -> Vec<String> {
    let event = |name: &str, mut data: Value| {
        data["type"] = json!(name);
        format!("event: {name}\ndata: {data}\n\n")
    };
    let mut frames = vec![event(
        "response.created",
        json!({"response": {"id": format!("resp_scripted_{position}"), "model": model, "status": "in_progress"}}),
    )];
    let mut index = usize::from(reply.reasoning.is_some());
    if !reply.text.is_empty() {
        for piece in text_pieces(&reply.text) {
            frames.push(event(
                "response.output_text.delta",
                json!({"output_index": index, "content_index": 0, "delta": piece}),
            ));
        }
        index += 1;
    }
    for call in &reply.tool_calls {
        frames.push(event(
            "response.output_item.added",
            json!({"output_index": index, "item": {"type": "function_call", "call_id": call.id, "name": call.name, "arguments": ""}}),
        ));
        if !reply.whole_call_arguments {
            let (first, second) = argument_halves(&call.arguments);
            for part in [first, second] {
                frames.push(event(
                    "response.function_call_arguments.delta",
                    json!({"output_index": index, "delta": part}),
                ));
            }
        }
        // As OpenAI does, the whole arguments again once the call is done.
        frames.push(event(
            "response.function_call_arguments.done",
            json!({"output_index": index, "arguments": call.arguments.to_string()}),
        ));
        frames.push(event(
            "response.output_item.done",
            json!({"output_index": index, "item": responses_call(call)}),
        ));
        index += 1;
    }
    let terminal = if reply.truncated {
        "response.incomplete"
    } else {
        "response.completed"
    };
    frames.push(event(
        terminal,
        json!({"response": responses_json(reply, model, position)}),
    ));
    frames
}
