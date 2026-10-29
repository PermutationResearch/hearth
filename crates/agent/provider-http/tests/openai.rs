use std::convert::Infallible;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::body::{Body, Bytes};
use axum::http::{HeaderMap, StatusCode};
use axum::response::IntoResponse;
use axum::routing::post;
use axum::{Json, Router};
use hearth_agent_core::{AgentEventKind, AgentEvents, EventSink};
use hearth_agent_provider_http::{
    OpenAiCompatibleConfig, OpenAiCompatibleModel, ProviderAcceptedEvidence,
    ProviderDispatchJournal, ProviderFinishEvidence, ProviderIntentEvidence,
};
use hearth_agent_transport::tower::Service;
use hearth_agent_transport::{
    BoundaryOutcome, ChatMessage, ChatRole, Model, ProviderAttempt, ReasoningItem,
    RecoveryCapability,
};
use serde_json::{json, Value};

async fn serve(router: Router) -> String {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
    format!("http://{address}/v1")
}

fn attempt() -> ProviderAttempt {
    let (events, _stream) = EventSink::channel("provider-http-test".into());
    ProviderAttempt {
        messages: vec![ChatMessage::text(ChatRole::User, "hello")],
        tools: Vec::new(),
        detached_call_ids: Vec::new(),
        tool_choice: hearth_agent_transport::ToolChoice::Auto,
        recovery_capability: RecoveryCapability::ReconcileOnly,
        idempotency_key: "session-a:7".into(),
        attempt: 1,
        max_attempts: 1,
        events,
        trace: hearth_agent_transport::TraceContext::none(),
    }
}

fn observed_attempt() -> (ProviderAttempt, AgentEvents) {
    let (events, stream) = EventSink::channel("provider-http-stream-test".into());
    (
        ProviderAttempt {
            messages: vec![ChatMessage::text(ChatRole::User, "hello")],
            tools: Vec::new(),
            detached_call_ids: Vec::new(),
            tool_choice: hearth_agent_transport::ToolChoice::Auto,
            recovery_capability: RecoveryCapability::ReconcileOnly,
            idempotency_key: "session-a:7".into(),
            attempt: 1,
            max_attempts: 3,
            events,
            trace: hearth_agent_transport::TraceContext::none(),
        },
        stream,
    )
}

fn config(base_url: String) -> OpenAiCompatibleConfig {
    OpenAiCompatibleConfig::new(base_url, "model-a", Duration::from_millis(250))
        .with_api_key(Some("secret-test-key".into()))
}

fn assert_model<M: Model>() {}

#[test]
fn openai_adapter_implements_provider_neutral_model() {
    assert_model::<OpenAiCompatibleModel>();
}

#[tokio::test]
async fn maps_neutral_request_headers_and_response() {
    let seen = Arc::new(Mutex::new(None));
    let route_seen = Arc::clone(&seen);
    let base_url = serve(Router::new().route(
        "/v1/chat/completions",
        post(move |headers: HeaderMap, Json(body): Json<Value>| {
            let route_seen = Arc::clone(&route_seen);
            async move {
                *route_seen.lock().unwrap() = Some((headers, body));
                Json(json!({
                    "choices": [{"message": {"content": "hello back"}}],
                    "usage": {"total_tokens": 9}
                }))
            }
        }),
    ))
    .await;
    let mut model = OpenAiCompatibleModel::new(config(base_url)).unwrap();

    let response = model.call(attempt()).await.unwrap();

    assert_eq!(response.message, "hello back");
    assert_eq!(response.total_tokens, Some(9));
    let (headers, body) = seen.lock().unwrap().take().unwrap();
    assert_eq!(headers["idempotency-key"], "session-a:7");
    assert_eq!(headers["authorization"], "Bearer secret-test-key");
    assert_eq!(body["model"], "model-a");
    assert_eq!(body["messages"][0]["role"], "user");
    assert_eq!(body["messages"][0]["content"], "hello");
    assert_eq!(body["stream"], true);
    assert_eq!(body["stream_options"]["include_usage"], true);
}

#[tokio::test]
async fn openai_compatible_reasoning_is_private_round_trip_state() {
    let seen = Arc::new(Mutex::new(None));
    let route_seen = Arc::clone(&seen);
    let base_url = serve(Router::new().route(
        "/v1/chat/completions",
        post(move |Json(body): Json<Value>| {
            let route_seen = Arc::clone(&route_seen);
            async move {
                *route_seen.lock().unwrap() = Some(body);
                Json(json!({
                    "choices": [{"message": {
                        "content": "answer",
                        "reasoning_content": "private next-state"
                    }}]
                }))
            }
        }),
    ))
    .await;
    let mut model = OpenAiCompatibleModel::new(config(base_url)).unwrap();
    let mut request = attempt();
    request.messages.insert(
        0,
        ChatMessage::assistant_response(
            "prior",
            Vec::new(),
            vec![ReasoningItem {
                provider: "openai-compatible".into(),
                kind: "reasoning_content".into(),
                content: "private prior-state".into(),
                signature: None,
            }],
        ),
    );

    let response = model.call(request).await.unwrap();

    assert_eq!(response.reasoning[0].content, "private next-state");
    let body = seen.lock().unwrap().take().unwrap();
    assert_eq!(
        body["messages"][0]["reasoning_content"],
        "private prior-state"
    );
    assert_eq!(body["messages"][0]["content"], "prior");
}

#[derive(Default)]
struct JournalState {
    records: Mutex<Vec<&'static str>>,
    fail_intent: bool,
    fail_accepted: bool,
}

impl ProviderDispatchJournal for JournalState {
    fn record_intent(&self, evidence: ProviderIntentEvidence<'_>) -> Result<(), String> {
        assert_eq!(evidence.session_id, "session-a");
        assert_eq!(evidence.turn, 7);
        assert_eq!(evidence.idempotency_key, "session-a:7");
        assert_eq!(evidence.request_sha256.len(), 64);
        self.records.lock().unwrap().push("intent");
        if self.fail_intent {
            Err("intent store unavailable".into())
        } else {
            Ok(())
        }
    }

    fn record_accepted(&self, evidence: ProviderAcceptedEvidence<'_>) -> Result<(), String> {
        assert_eq!(evidence.response_sha256.len(), 64);
        self.records.lock().unwrap().push("accepted");
        if self.fail_accepted {
            Err("accepted store unavailable".into())
        } else {
            Ok(())
        }
    }

    fn record_finish(&self, _: ProviderFinishEvidence<'_>) -> Result<(), String> {
        self.records.lock().unwrap().push("finish");
        Ok(())
    }
}

#[tokio::test]
async fn journal_intent_failure_prevents_http_dispatch() {
    let hits = Arc::new(AtomicUsize::new(0));
    let route_hits = Arc::clone(&hits);
    let base_url = serve(Router::new().route(
        "/v1/chat/completions",
        post(move || {
            let route_hits = Arc::clone(&route_hits);
            async move {
                route_hits.fetch_add(1, Ordering::SeqCst);
                Json(json!({"choices": [{"message": {"content": "unexpected"}}]}))
            }
        }),
    ))
    .await;
    let journal = Arc::new(JournalState {
        fail_intent: true,
        ..JournalState::default()
    });
    let mut model = OpenAiCompatibleModel::with_journal(config(base_url), journal).unwrap();

    let error = model.call(attempt()).await.unwrap_err();

    assert_eq!(error.boundary, BoundaryOutcome::NotDispatched);
    assert_eq!(hits.load(Ordering::SeqCst), 0);
}

#[tokio::test]
async fn post_acceptance_journal_failure_is_ambiguous() {
    let base_url = serve(Router::new().route(
        "/v1/chat/completions",
        post(|| async { Json(json!({"choices": [{"message": {"content": "accepted"}}]})) }),
    ))
    .await;
    let journal = Arc::new(JournalState {
        fail_accepted: true,
        ..JournalState::default()
    });
    let mut model = OpenAiCompatibleModel::with_journal(config(base_url), journal.clone()).unwrap();

    let error = model.call(attempt()).await.unwrap_err();

    assert_eq!(error.boundary, BoundaryOutcome::Ambiguous);
    assert_eq!(*journal.records.lock().unwrap(), ["intent", "accepted"]);
}

#[tokio::test]
async fn classifies_429_and_permanent_4xx_without_blind_ambiguity() {
    let too_many = serve(Router::new().route(
        "/v1/chat/completions",
        post(|| async {
            (
                StatusCode::TOO_MANY_REQUESTS,
                [("retry-after", "3")],
                "slow down",
            )
                .into_response()
        }),
    ))
    .await;
    let mut model = OpenAiCompatibleModel::new(config(too_many)).unwrap();
    let error = model.call(attempt()).await.unwrap_err();
    assert_eq!(
        error.boundary,
        BoundaryOutcome::ProviderRejected { permanent: false }
    );
    assert_eq!(error.server_delay, Some(Duration::from_secs(3)));

    let bad_request = serve(Router::new().route(
        "/v1/chat/completions",
        post(|| async { (StatusCode::BAD_REQUEST, "bad input") }),
    ))
    .await;
    let mut model = OpenAiCompatibleModel::new(config(bad_request)).unwrap();
    let error = model.call(attempt()).await.unwrap_err();
    assert_eq!(
        error.boundary,
        BoundaryOutcome::ProviderRejected { permanent: true }
    );
}

#[tokio::test]
async fn timeout_and_malformed_success_are_ambiguous() {
    let timeout = serve(Router::new().route(
        "/v1/chat/completions",
        post(|| async {
            tokio::time::sleep(Duration::from_secs(1)).await;
            Json(json!({"choices": [{"message": {"content": "late"}}]}))
        }),
    ))
    .await;
    let mut timeout_config = config(timeout);
    timeout_config.request_timeout = Duration::from_millis(10);
    let mut model = OpenAiCompatibleModel::new(timeout_config).unwrap();
    assert_eq!(
        model.call(attempt()).await.unwrap_err().boundary,
        BoundaryOutcome::Ambiguous
    );

    let malformed = serve(Router::new().route(
        "/v1/chat/completions",
        post(|| async { (StatusCode::OK, "not-json") }),
    ))
    .await;
    let mut model = OpenAiCompatibleModel::new(config(malformed)).unwrap();
    assert_eq!(
        model.call(attempt()).await.unwrap_err().boundary,
        BoundaryOutcome::Ambiguous
    );
}

#[tokio::test]
async fn completed_empty_sse_is_retryable_and_durably_settled() {
    let base_url = serve(Router::new().route(
        "/v1/chat/completions",
        post(|| async {
            (
                [("content-type", "text/event-stream")],
                "data: {\"choices\":[{\"delta\":{},\"finish_reason\":\"stop\"}]}\n\ndata: [DONE]\n\n",
            )
        }),
    ))
    .await;
    let journal = Arc::new(JournalState::default());
    let mut model = OpenAiCompatibleModel::with_journal(config(base_url), journal.clone()).unwrap();

    let error = model.call(attempt()).await.unwrap_err();

    assert_eq!(
        error.boundary,
        BoundaryOutcome::ProviderRejected { permanent: false }
    );
    assert!(error
        .message
        .contains("neither message content nor tool calls"));
    assert_eq!(
        *journal.records.lock().unwrap(),
        ["intent", "accepted", "finish"]
    );
}

#[tokio::test]
async fn sse_emits_first_delta_before_completion_and_orders_journal_evidence() {
    let base_url = serve(Router::new().route(
        "/v1/chat/completions",
        post(|| async {
            let body = async_stream::stream! {
                yield Ok::<Bytes, Infallible>(Bytes::from_static(
                    b"data: {\"choices\":[{\"delta\":{\"content\":\"hel\"}}]}\n\n",
                ));
                tokio::time::sleep(Duration::from_millis(200)).await;
                yield Ok::<Bytes, Infallible>(Bytes::from_static(
                    b"data: {\"choices\":[{\"delta\":{\"content\":\"lo\"}}],\"usage\":{\"prompt_tokens\":2,\"completion_tokens\":1,\"total_tokens\":3,\"prompt_tokens_details\":{\"cached_tokens\":2},\"cost\":0.0003}}\n\ndata: [DONE]\n\n",
                ));
            };
            (
                [("content-type", "text/event-stream")],
                Body::from_stream(body),
            )
        }),
    ))
    .await;
    let journal = Arc::new(JournalState::default());
    let mut model = OpenAiCompatibleModel::with_journal(config(base_url), journal.clone()).unwrap();
    let (attempt, mut events) = observed_attempt();
    let call = tokio::spawn(async move { model.call(attempt).await });

    let encoded = tokio::time::timeout(Duration::from_secs(1), events.recv())
        .await
        .expect("encoded request event should arrive")
        .expect("event stream should remain open");
    assert_eq!(encoded.kind, AgentEventKind::ModelRequestEncoded);
    assert_eq!(
        encoded.decode_payload::<Value>().unwrap()["cache_identity"]["tool_count"],
        0
    );
    let first = tokio::time::timeout(Duration::from_secs(1), events.recv())
        .await
        .expect("first delta should arrive")
        .expect("event stream should remain open");
    assert_eq!(first.kind, AgentEventKind::AssistantDelta);
    assert_eq!(first.decode_payload::<Value>().unwrap()["content"], "hel");
    assert!(
        !call.is_finished(),
        "completion must wait for the finish marker"
    );

    let response = call.await.unwrap().unwrap();
    assert_eq!(response.message, "hello");
    assert_eq!(response.total_tokens, Some(3));
    assert_eq!(
        response
            .provider_usage
            .as_ref()
            .unwrap()
            .cached_input_tokens,
        Some(2)
    );
    assert_eq!(
        response
            .provider_usage
            .as_ref()
            .unwrap()
            .reported_cost_usd
            .as_deref(),
        Some("0.0003")
    );
    assert!(response.time_to_first_token_ms.is_some());
    assert_eq!(
        *journal.records.lock().unwrap(),
        ["intent", "accepted", "finish"]
    );
}

#[tokio::test]
async fn sse_reconstructs_fragmented_tool_arguments_exactly() {
    let base_url = serve(Router::new().route(
        "/v1/chat/completions",
        post(|| async {
            (
                [("content-type", "text/event-stream")],
                concat!(
                    "data: {\"choices\":[{\"delta\":{\"tool_calls\":[{\"index\":0,\"id\":\"call-1\",\"function\":{\"name\":\"lookup\",\"arguments\":\"{\\\"q\\\":\\\"\"}}]}}]}\n\n",
                    "data: {\"choices\":[{\"delta\":{\"tool_calls\":[{\"index\":0,\"function\":{\"arguments\":\"x\\\"}\"}}]}}]}\n\n",
                    "data: [DONE]\n\n"
                ),
            )
        }),
    ))
    .await;
    let mut model = OpenAiCompatibleModel::new(config(base_url)).unwrap();

    let response = model.call(attempt()).await.unwrap();

    assert_eq!(response.tool_calls.len(), 1);
    assert_eq!(response.tool_calls[0].id, "call-1");
    assert_eq!(response.tool_calls[0].name, "lookup");
    assert_eq!(response.tool_calls[0].arguments, r#"{"q":"x"}"#);
}

#[tokio::test]
async fn sse_bounds_and_missing_finish_are_ambiguous() {
    let oversized = serve(Router::new().route(
        "/v1/chat/completions",
        post(|| async {
            (
                [("content-type", "text/event-stream")],
                format!(
                    "data: {{\"choices\":[{{\"delta\":{{\"content\":\"{}\"}}}}]}}\n\ndata: [DONE]\n\n",
                    "x".repeat(256)
                ),
            )
        }),
    ))
    .await;
    let mut bounded = config(oversized);
    bounded.max_response_body_bytes = 128;
    let mut model = OpenAiCompatibleModel::new(bounded).unwrap();
    assert_eq!(
        model.call(attempt()).await.unwrap_err().boundary,
        BoundaryOutcome::Ambiguous
    );

    let truncated = serve(Router::new().route(
        "/v1/chat/completions",
        post(|| async {
            (
                [("content-type", "text/event-stream")],
                "data: {\"choices\":[{\"delta\":{\"content\":\"accepted but unfinished\"}}]}\n\n",
            )
        }),
    ))
    .await;
    let mut model = OpenAiCompatibleModel::new(config(truncated)).unwrap();
    let error = model.call(attempt()).await.unwrap_err();
    assert_eq!(error.boundary, BoundaryOutcome::Ambiguous);
    assert!(error.message.contains("finish marker"), "{}", error.message);
}

#[tokio::test]
async fn sse_finish_marker_completes_without_waiting_for_connection_eof() {
    let base_url = serve(Router::new().route(
        "/v1/chat/completions",
        post(|| async {
            let body = async_stream::stream! {
                yield Ok::<Bytes, Infallible>(Bytes::from_static(
                    b"data: {\"choices\":[{\"delta\":{\"content\":\"done\"}}]}\n\ndata: [DONE]\n\n",
                ));
                tokio::time::sleep(Duration::from_secs(1)).await;
            };
            (
                [("content-type", "text/event-stream")],
                Body::from_stream(body),
            )
        }),
    ))
    .await;
    let mut model = OpenAiCompatibleModel::new(config(base_url)).unwrap();

    let response = tokio::time::timeout(Duration::from_millis(250), model.call(attempt()))
        .await
        .expect("provider finish marker should complete before socket EOF")
        .unwrap();

    assert_eq!(response.message, "done");
}

#[tokio::test]
async fn usage_splits_cached_prompt_tokens_into_billing_classes() {
    let base_url = serve(Router::new().route(
        "/v1/chat/completions",
        post(|| async {
            Json(json!({
                "choices": [{"message": {"content": "hello back"}}],
                "usage": {
                    "prompt_tokens": 1000,
                    "completion_tokens": 50,
                    "total_tokens": 1050,
                    "prompt_tokens_details": {"cached_tokens": 800, "cache_write_tokens": 150},
                    "completion_tokens_details": {"reasoning_tokens": 20}
                }
            }))
        }),
    ))
    .await;
    let mut model = OpenAiCompatibleModel::new(config(base_url)).unwrap();

    let response = model.call(attempt()).await.unwrap();

    assert_eq!(response.usage.input_tokens, Some(50));
    assert_eq!(response.usage.cache_read_input_tokens, Some(800));
    assert_eq!(response.usage.cache_creation_input_tokens, Some(150));
    assert_eq!(response.usage.output_tokens, Some(50));
    assert_eq!(response.usage.reasoning_output_tokens, Some(20));
    assert_eq!(response.total_tokens, Some(1050));
}

#[tokio::test]
async fn an_empty_reply_that_would_come_back_the_same_is_final() {
    // Filtered or cut off before any content: asking again gets the same.
    // Interrupted (the provider ran out of room or aborted): it may not.
    for (finish, permanent) in [
        ("content_filter", true),
        ("length", true),
        ("insufficient_system_resource", false),
    ] {
        let body = format!(
            "data: {{\"choices\":[{{\"delta\":{{}},\"finish_reason\":\"{finish}\"}}]}}\n\ndata: [DONE]\n\n"
        );
        let base_url = serve(Router::new().route(
            "/v1/chat/completions",
            post(move || {
                let body = body.clone();
                async move { ([("content-type", "text/event-stream")], body) }
            }),
        ))
        .await;
        let mut model = OpenAiCompatibleModel::new(config(base_url)).unwrap();
        let error = model.call(attempt()).await.unwrap_err();
        assert_eq!(
            error.boundary,
            BoundaryOutcome::ProviderRejected { permanent },
            "{finish}: {}",
            error.message
        );
    }
}
