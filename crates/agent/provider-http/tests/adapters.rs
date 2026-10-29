use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::http::HeaderMap;
use axum::routing::post;
use axum::{Json, Router};
use hearth_agent_core::EventSink;
use hearth_agent_provider_http::{
    AnthropicConfig, AnthropicModel, GenericHttpConfig, GenericHttpModel, HttpCodec,
    LocalHttpConfig, LocalHttpModel,
};
use hearth_agent_transport::tower::Service;
use hearth_agent_transport::{
    ChatMessage, ChatResponse, ChatRole, Model, ProviderAttempt, ReasoningItem, RecoveryCapability,
};
use serde_json::{json, Value};

async fn serve(router: Router) -> String {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
    format!("http://{address}")
}

fn attempt(messages: Vec<ChatMessage>) -> ProviderAttempt {
    let (events, _stream) = EventSink::channel("provider-adapter-test".into());
    ProviderAttempt {
        messages,
        tools: Vec::new(),
        detached_call_ids: Vec::new(),
        tool_choice: hearth_agent_transport::ToolChoice::Auto,
        recovery_capability: RecoveryCapability::ReconcileOnly,
        idempotency_key: "adapter-session:2".into(),
        attempt: 1,
        max_attempts: 1,
        events,
        trace: hearth_agent_transport::TraceContext::none(),
    }
}

fn assert_model<M: Model>() {}

#[derive(Clone)]
struct EchoCodec;

impl HttpCodec for EchoCodec {
    fn encode(&self, attempt: &ProviderAttempt) -> Result<Vec<u8>, String> {
        serde_json::to_vec(&json!({"input": attempt.messages[0].content}))
            .map_err(|error| error.to_string())
    }

    fn decode(&self, response: &[u8]) -> Result<ChatResponse, String> {
        let value: Value = serde_json::from_slice(response).map_err(|error| error.to_string())?;
        Ok(ChatResponse {
            message: value["answer"].as_str().unwrap_or_default().into(),
            tool_calls: Vec::new(),
            total_tokens: None,
            provider_usage: None,
            time_to_first_token_ms: None,
            reasoning: Vec::new(),
            usage: Default::default(),
            output_truncated: false,
            output_stop: None,
        })
    }
}

#[tokio::test]
async fn generic_codec_adapter_uses_the_shared_http_contract() {
    assert_model::<GenericHttpModel<EchoCodec>>();
    let base = serve(Router::new().route(
        "/custom",
        post(|Json(body): Json<Value>| async move {
            assert_eq!(body["input"], "custom input");
            Json(json!({"answer": "custom output"}))
        }),
    ))
    .await;
    let mut model = GenericHttpModel::new(
        GenericHttpConfig::new(format!("{base}/custom"), Duration::from_secs(1)),
        EchoCodec,
    )
    .unwrap();

    let response = model
        .call(attempt(vec![ChatMessage::text(
            ChatRole::User,
            "custom input",
        )]))
        .await
        .unwrap();
    assert_eq!(response.message, "custom output");
}

#[tokio::test]
async fn anthropic_adapter_maps_headers_messages_and_content_blocks() {
    assert_model::<AnthropicModel>();
    let seen = Arc::new(Mutex::new(None));
    let route_seen = Arc::clone(&seen);
    let base = serve(Router::new().route(
        "/v1/messages",
        post(move |headers: HeaderMap, Json(body): Json<Value>| {
            let route_seen = Arc::clone(&route_seen);
            async move {
                *route_seen.lock().unwrap() = Some((headers, body));
                Json(json!({
                    "content": [
                        {"type": "text", "text": "anthropic answer"},
                        {"type": "tool_use", "id": "call-1", "name": "lookup", "input": {"q": "x"}}
                    ],
                    "usage": {"input_tokens": 4, "output_tokens": 5}
                }))
            }
        }),
    ))
    .await;
    let mut model = AnthropicModel::new(AnthropicConfig::new(
        format!("{base}/v1"),
        "anthropic-secret",
        "claude-test",
        Duration::from_secs(1),
    ))
    .unwrap();

    let response = model
        .call(attempt(vec![
            ChatMessage::text(ChatRole::System, "be concise"),
            ChatMessage::text(ChatRole::User, "hello"),
        ]))
        .await
        .unwrap();

    assert_eq!(response.message, "anthropic answer");
    assert_eq!(response.total_tokens, Some(9));
    assert_eq!(response.tool_calls[0].name, "lookup");
    assert_eq!(response.tool_calls[0].arguments, r#"{"q":"x"}"#);
    let (headers, body) = seen.lock().unwrap().take().unwrap();
    assert_eq!(headers["x-api-key"], "anthropic-secret");
    assert_eq!(headers["anthropic-version"], "2023-06-01");
    assert!(!headers.contains_key("authorization"));
    assert_eq!(body["model"], "claude-test");
    assert_eq!(body["system"][0]["text"], "be concise");
    assert_eq!(body["messages"][0]["role"], "user");
    assert_eq!(body["stream"], true);
}

#[tokio::test]
async fn anthropic_prompt_cache_marks_system_prefix_and_conversation_tail() {
    let seen = Arc::new(Mutex::new(Vec::new()));
    let route_seen = Arc::clone(&seen);
    let base = serve(Router::new().route(
        "/v1/messages",
        post(move |Json(body): Json<Value>| {
            let route_seen = Arc::clone(&route_seen);
            async move {
                route_seen.lock().unwrap().push(body);
                Json(json!({"content": [{"type": "text", "text": "ok"}]}))
            }
        }),
    ))
    .await;
    let config = AnthropicConfig::new(
        format!("{base}/v1"),
        "anthropic-secret",
        "claude-test",
        Duration::from_secs(1),
    );
    let messages = vec![
        ChatMessage::text(ChatRole::System, "stable harness prompt"),
        ChatMessage::text(ChatRole::User, "hello"),
    ];
    AnthropicModel::new(config.clone())
        .unwrap()
        .call(attempt(messages.clone()))
        .await
        .unwrap();
    AnthropicModel::new(config.with_prompt_cache(false))
        .unwrap()
        .call(attempt(messages))
        .await
        .unwrap();

    let bodies = seen.lock().unwrap();
    let cached = &bodies[0];
    assert_eq!(
        cached["system"],
        json!([{
            "type": "text",
            "text": "stable harness prompt",
            "cache_control": {"type": "ephemeral"}
        }]),
        "the static system prefix carries an explicit breakpoint"
    );
    assert_eq!(
        cached["cache_control"],
        json!({"type": "ephemeral"}),
        "automatic caching follows the growing conversation"
    );
    let uncached = &bodies[1];
    assert_eq!(uncached["system"], "stable harness prompt");
    assert!(uncached.get("cache_control").is_none());
}

#[tokio::test]
async fn anthropic_signed_thinking_is_replayed_as_a_native_content_block() {
    let seen = Arc::new(Mutex::new(None));
    let route_seen = Arc::clone(&seen);
    let base = serve(Router::new().route(
        "/v1/messages",
        post(move |Json(body): Json<Value>| {
            let route_seen = Arc::clone(&route_seen);
            async move {
                *route_seen.lock().unwrap() = Some(body);
                Json(json!({
                    "content": [
                        {"type":"thinking","thinking":"next private state","signature":"sig-next"},
                        {"type":"text","text":"answer"}
                    ]
                }))
            }
        }),
    ))
    .await;
    let mut model = AnthropicModel::new(AnthropicConfig::new(
        format!("{base}/v1"),
        "anthropic-secret",
        "claude-test",
        Duration::from_secs(1),
    ))
    .unwrap();
    let prior = ChatMessage::assistant_response(
        "prior answer",
        Vec::new(),
        vec![ReasoningItem {
            provider: "anthropic".into(),
            kind: "thinking".into(),
            content: "prior private state".into(),
            signature: Some("sig-prior".into()),
        }],
    );

    let response = model
        .call(attempt(vec![
            prior,
            ChatMessage::text(ChatRole::User, "continue"),
        ]))
        .await
        .unwrap();

    assert_eq!(response.reasoning[0].content, "next private state");
    assert_eq!(response.reasoning[0].signature.as_deref(), Some("sig-next"));
    let body = seen.lock().unwrap().take().unwrap();
    assert_eq!(body["messages"][0]["content"][0]["type"], "thinking");
    assert_eq!(body["messages"][0]["content"][0]["signature"], "sig-prior");
    assert_eq!(body["messages"][0]["content"][1]["text"], "prior answer");
}

#[tokio::test]
async fn anthropic_adapter_decodes_native_sse() {
    let base = serve(Router::new().route(
        "/v1/messages",
        post(|| async {
            (
                [("content-type", "text/event-stream")],
                concat!(
                    "event: message_start\ndata: {\"type\":\"message_start\",\"message\":{\"usage\":{\"input_tokens\":4}}}\n\n",
                    "event: content_block_start\ndata: {\"type\":\"content_block_start\",\"index\":0,\"content_block\":{\"type\":\"text\",\"text\":\"\"}}\n\n",
                    "event: content_block_delta\ndata: {\"type\":\"content_block_delta\",\"index\":0,\"delta\":{\"type\":\"text_delta\",\"text\":\"anthropic stream\"}}\n\n",
                    "event: message_delta\ndata: {\"type\":\"message_delta\",\"usage\":{\"output_tokens\":5}}\n\n",
                    "event: message_stop\ndata: {\"type\":\"message_stop\"}\n\n"
                ),
            )
        }),
    ))
    .await;
    let mut model = AnthropicModel::new(AnthropicConfig::new(
        format!("{base}/v1"),
        "anthropic-secret",
        "claude-test",
        Duration::from_secs(1),
    ))
    .unwrap();

    let response = model
        .call(attempt(vec![ChatMessage::text(ChatRole::User, "hello")]))
        .await
        .unwrap();

    assert_eq!(response.message, "anthropic stream");
    assert_eq!(response.total_tokens, Some(9));
}

#[tokio::test]
async fn anthropic_stream_preserves_thinking_and_signature_without_surface_delta() {
    let base = serve(Router::new().route(
        "/v1/messages",
        post(|| async {
            (
                [("content-type", "text/event-stream")],
                concat!(
                    "event: content_block_start\ndata: {\"type\":\"content_block_start\",\"index\":0,\"content_block\":{\"type\":\"thinking\",\"thinking\":\"\"}}\n\n",
                    "event: content_block_delta\ndata: {\"type\":\"content_block_delta\",\"index\":0,\"delta\":{\"type\":\"thinking_delta\",\"thinking\":\"private\"}}\n\n",
                    "event: content_block_delta\ndata: {\"type\":\"content_block_delta\",\"index\":0,\"delta\":{\"type\":\"signature_delta\",\"signature\":\"sig\"}}\n\n",
                    "event: content_block_start\ndata: {\"type\":\"content_block_start\",\"index\":1,\"content_block\":{\"type\":\"text\",\"text\":\"answer\"}}\n\n",
                    "event: message_stop\ndata: {\"type\":\"message_stop\"}\n\n"
                ),
            )
        }),
    ))
    .await;
    let mut model = AnthropicModel::new(AnthropicConfig::new(
        format!("{base}/v1"),
        "anthropic-secret",
        "claude-test",
        Duration::from_secs(1),
    ))
    .unwrap();

    let response = model
        .call(attempt(vec![ChatMessage::text(ChatRole::User, "hello")]))
        .await
        .unwrap();

    assert_eq!(response.message, "answer");
    assert_eq!(response.reasoning[0].content, "private");
    assert_eq!(response.reasoning[0].signature.as_deref(), Some("sig"));
}

#[tokio::test]
async fn local_adapter_is_keyless_and_openai_compatible() {
    assert_model::<LocalHttpModel>();
    let seen_headers = Arc::new(Mutex::new(None));
    let route_headers = Arc::clone(&seen_headers);
    let base = serve(Router::new().route(
        "/v1/chat/completions",
        post(move |headers: HeaderMap| {
            let route_headers = Arc::clone(&route_headers);
            async move {
                *route_headers.lock().unwrap() = Some(headers);
                Json(json!({"choices": [{"message": {"content": "local answer"}}]}))
            }
        }),
    ))
    .await;
    let mut model = LocalHttpModel::new(LocalHttpConfig::new(
        format!("{base}/v1"),
        "local-model",
        Duration::from_secs(1),
    ))
    .unwrap();

    let response = model
        .call(attempt(vec![ChatMessage::text(ChatRole::User, "hello")]))
        .await
        .unwrap();

    assert_eq!(response.message, "local answer");
    assert!(!seen_headers
        .lock()
        .unwrap()
        .take()
        .unwrap()
        .contains_key("authorization"));
}

#[tokio::test]
async fn anthropic_usage_splits_cache_classes_and_totals_the_full_prompt() {
    let base = serve(Router::new().route(
        "/v1/messages",
        post(|| async {
            Json(json!({
                "content": [{"type": "text", "text": "cached answer"}],
                "usage": {
                    "input_tokens": 40,
                    "cache_read_input_tokens": 9000,
                    "cache_creation_input_tokens": 300,
                    "output_tokens": 25
                }
            }))
        }),
    ))
    .await;
    let mut model = AnthropicModel::new(AnthropicConfig::new(
        format!("{base}/v1"),
        "anthropic-secret",
        "claude-test",
        Duration::from_secs(1),
    ))
    .unwrap();

    let response = model
        .call(attempt(vec![ChatMessage::text(ChatRole::User, "hello")]))
        .await
        .unwrap();

    assert_eq!(response.usage.input_tokens, Some(40));
    assert_eq!(response.usage.cache_read_input_tokens, Some(9000));
    assert_eq!(response.usage.cache_creation_input_tokens, Some(300));
    assert_eq!(response.usage.output_tokens, Some(25));
    assert_eq!(
        response.total_tokens,
        Some(9365),
        "context accounting must count cached input, or compaction never triggers"
    );
}

#[tokio::test]
async fn anthropic_stream_merges_cache_usage_from_start_and_delta() {
    let base = serve(Router::new().route(
        "/v1/messages",
        post(|| async {
            (
                [("content-type", "text/event-stream")],
                concat!(
                    "event: message_start\ndata: {\"type\":\"message_start\",\"message\":{\"usage\":{\"input_tokens\":12,\"cache_read_input_tokens\":5000,\"cache_creation_input_tokens\":80,\"output_tokens\":1}}}\n\n",
                    "event: content_block_start\ndata: {\"type\":\"content_block_start\",\"index\":0,\"content_block\":{\"type\":\"text\",\"text\":\"ok\"}}\n\n",
                    "event: message_delta\ndata: {\"type\":\"message_delta\",\"usage\":{\"output_tokens\":30}}\n\n",
                    "event: message_stop\ndata: {\"type\":\"message_stop\"}\n\n"
                ),
            )
        }),
    ))
    .await;
    let mut model = AnthropicModel::new(AnthropicConfig::new(
        format!("{base}/v1"),
        "anthropic-secret",
        "claude-test",
        Duration::from_secs(1),
    ))
    .unwrap();

    let response = model
        .call(attempt(vec![ChatMessage::text(ChatRole::User, "hello")]))
        .await
        .unwrap();

    assert_eq!(response.usage.cache_read_input_tokens, Some(5000));
    assert_eq!(
        response.usage.output_tokens,
        Some(30),
        "delta output is cumulative"
    );
    assert_eq!(response.total_tokens, Some(5122));
}
