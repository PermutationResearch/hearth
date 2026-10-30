use std::sync::{Arc, Mutex};
use std::time::Duration;

use hearth_agent_core::EventSink;
use hearth_agent_provider_http::{
    AkvCachePolicy, AkvPolicyError, HttpChunkFuture, HttpDispatchFuture, HttpRequest, HttpResponse,
    OpenAiCompatibleConfig, OpenAiCompatibleModel, StreamingHttpBody, StreamingHttpTransport,
};
use hearth_agent_transport::tower::Service;
use hearth_agent_transport::{
    BoundaryOutcome, ChatMessage, ChatRole, ProviderAttempt, ProviderToolCall, ReasoningItem,
    RecoveryCapability,
};
use serde_json::{json, Value};

#[derive(Clone, Default)]
struct Capture(Arc<Mutex<Vec<Value>>>);

struct Body(Option<Vec<u8>>);

impl StreamingHttpBody for Body {
    fn next_chunk(&mut self) -> HttpChunkFuture<'_> {
        let bytes = self.0.take();
        Box::pin(async { Ok(bytes) })
    }
}

impl StreamingHttpTransport for Capture {
    fn dispatch(&self, request: HttpRequest) -> HttpDispatchFuture {
        self.0
            .lock()
            .unwrap()
            .push(serde_json::from_slice(&request.body).unwrap());
        Box::pin(async {
            Ok(HttpResponse::new(200, None, Vec::new(), Box::new(Body(Some(
                serde_json::to_vec(&json!({
                    "choices": [{"message": {"content": "done"}, "finish_reason": "stop"}],
                    "usage": {"prompt_tokens": 100, "completion_tokens": 5, "total_tokens": 105,
                        "prompt_tokens_details": {"cached_tokens": 80, "drop_skipped_tokens": 200,
                            "repos_tokens": 40}}
                })).unwrap()
            )))))
        })
    }
}

fn config() -> OpenAiCompatibleConfig {
    OpenAiCompatibleConfig::new(
        "http://akv.invalid/v1",
        "qualified-test-model",
        Duration::from_secs(1),
    )
}

fn model(policy: Option<AkvCachePolicy>) -> (OpenAiCompatibleModel, Capture) {
    let capture = Capture::default();
    let mut config = config();
    if let Some(policy) = policy {
        config = config.with_akv_cache_policy(policy);
    }
    (
        OpenAiCompatibleModel::with_transport(config, Arc::new(capture.clone())).unwrap(),
        capture,
    )
}

fn call(id: &str) -> ProviderToolCall {
    ProviderToolCall {
        id: id.into(),
        name: "read_file".into(),
        arguments: "{\"path\":\"src/lib.rs\"}".into(),
    }
}

fn transcript(groups: usize) -> Vec<ChatMessage> {
    let mut messages = vec![
        ChatMessage::text(ChatRole::System, "system"),
        ChatMessage::text(ChatRole::User, "fix the code"),
    ];
    for index in 0..groups {
        let id = format!("read-{index}");
        let mut message = ChatMessage::assistant_tool_calls("inspect", vec![call(&id)]);
        message.reasoning.push(ReasoningItem {
            provider: "openai-compatible".into(),
            kind: "reasoning_content".into(),
            content: format!("reasoning {index}"),
            signature: None,
        });
        messages.push(message);
        messages.push(ChatMessage::tool_result(id, format!("source {index}")));
    }
    messages
}

fn attempt(messages: Vec<ChatMessage>, retry: u32) -> ProviderAttempt {
    let (events, _stream) = EventSink::channel("akv-test".into());
    ProviderAttempt {
        messages,
        tools: Vec::new(),
        detached_call_ids: Vec::new(),
        tool_choice: hearth_agent_transport::ToolChoice::Auto,
        recovery_capability: RecoveryCapability::ReconcileOnly,
        idempotency_key: "akv-test:1".into(),
        attempt: retry,
        max_attempts: 2,
        events,
        trace: hearth_agent_transport::TraceContext::none(),
    }
}

#[test]
fn adapter_opt_in_adds_operations_without_changing_the_wire_transcript() {
    let (mut plain, plain_requests) = model(None);
    let (mut akv, akv_requests) = model(Some(AkvCachePolicy::new(1, 2).unwrap()));
    futures_executor::block_on(plain.call(attempt(transcript(3), 1))).unwrap();
    let reply = futures_executor::block_on(akv.call(attempt(transcript(3), 1))).unwrap();
    let plain = plain_requests.0.lock().unwrap()[0].clone();
    let enabled = akv_requests.0.lock().unwrap()[0].clone();
    assert!(
        plain.get("drop_message").is_none(),
        "default requests must not opt into AKV"
    );
    assert!(plain.get("reposition").is_none());
    assert_eq!(
        enabled["messages"], plain["messages"],
        "roles, results, declarations and reasoning must survive byte-for-byte"
    );
    assert_eq!(enabled["messages"][2]["reasoning_content"], "reasoning 0");
    assert_eq!(enabled["drop_message"], json!({"5": [3], "7": [5]}));
    assert_eq!(enabled["reposition"], json!([5]));
    assert_eq!(reply.message, "done");
    assert_eq!(reply.provider_usage.unwrap().cached_input_tokens, Some(80));
}

#[test]
fn growing_history_retains_prior_operations_and_retries_and_clones_are_identical() {
    let (mut model, requests) = model(Some(AkvCachePolicy::new(1, 2).unwrap()));
    futures_executor::block_on(model.call(attempt(transcript(2), 1))).unwrap();
    futures_executor::block_on(model.call(attempt(transcript(3), 1))).unwrap();
    let mut cloned = model.clone();
    futures_executor::block_on(cloned.call(attempt(transcript(3), 2))).unwrap();
    let requests = requests.0.lock().unwrap();
    assert_eq!(
        requests[0]["drop_message"]["5"], requests[1]["drop_message"]["5"],
        "earlier drop timing is semantic history"
    );
    assert_eq!(requests[0]["reposition"], requests[1]["reposition"]);
    assert_eq!(
        requests[1], requests[2],
        "attempt bookkeeping and client state must not change cache semantics"
    );
}

#[test]
fn partial_parallel_group_is_retained_until_its_last_result() {
    let policy = AkvCachePolicy::new(1, 1).unwrap();
    let mut messages = transcript(1);
    messages.push(ChatMessage::assistant_tool_calls(
        "parallel",
        vec![call("a"), call("b")],
    ));
    messages.push(ChatMessage::tool_result("b", "second result arrived first"));
    let (mut model, requests) = model(Some(policy));
    futures_executor::block_on(model.call(attempt(messages.clone(), 1))).unwrap();
    messages.push(ChatMessage::tool_result("a", "last result"));
    futures_executor::block_on(model.call(attempt(messages, 1))).unwrap();
    let requests = requests.0.lock().unwrap();
    assert_eq!(
        requests[0]["drop_message"],
        json!({}),
        "no operation may drop a pending group's cache"
    );
    assert_eq!(requests[0]["reposition"], json!([]));
    assert_eq!(
        requests[1]["drop_message"],
        json!({"6": [3, 5]}),
        "drop only after the whole parallel group completes"
    );
    assert_eq!(requests[1]["reposition"], json!([6]));
}

#[test]
fn invalid_policy_and_prompt_cache_combination_are_rejected_before_dispatch() {
    assert_eq!(
        AkvCachePolicy::new(0, 1),
        Err(AkvPolicyError::ZeroRetention)
    );
    assert_eq!(
        AkvCachePolicy::new(1, 0),
        Err(AkvPolicyError::ZeroRepositionInterval)
    );
    let capture = Capture::default();
    let invalid = config()
        .with_akv_cache_policy(AkvCachePolicy::new(1, 1).unwrap())
        .with_prompt_cache(true);
    let error = OpenAiCompatibleModel::with_transport(invalid, Arc::new(capture.clone()))
        .err()
        .expect("incompatible config must fail");
    assert_eq!(error.boundary, BoundaryOutcome::NotDispatched);
    assert!(capture.0.lock().unwrap().is_empty());
}

#[test]
fn malformed_history_cannot_silently_replace_a_schedule_or_dispatch() {
    let policy = AkvCachePolicy::new(1, 1).unwrap();
    for payload in [
        json!({}),
        json!({"messages": [], "drop_message": {}}),
        json!({"messages": [{"role":"tool", "tool_call_id":"orphan", "content":"x"}]}),
    ] {
        let mut actual = payload.clone();
        assert!(policy.apply(&mut actual).is_err());
        assert_eq!(
            actual, payload,
            "failed policy validation must not mutate the request"
        );
    }
    let (mut model, requests) = model(Some(policy));
    let error = futures_executor::block_on(
        model.call(attempt(vec![ChatMessage::tool_result("orphan", "x")], 1)),
    )
    .unwrap_err();
    assert_eq!(error.boundary, BoundaryOutcome::NotDispatched);
    assert!(requests.0.lock().unwrap().is_empty());
}
