//! The scripted server against the lifted provider clients: what it sends is
//! what Anthropic, OpenAI-compatible and OpenAI Responses clients decode, and
//! what they send is recorded.

use std::time::Duration;

use hearth_agent_core::EventSink;
use hearth_agent_provider_http::{
    AnthropicConfig, AnthropicModel, OpenAiCompatibleConfig, OpenAiCompatibleModel,
    OpenAiResponsesConfig, OpenAiResponsesModel,
};
use hearth_agent_transport::tower::Service;
use hearth_agent_transport::{
    ChatMessage, ChatResponse, ChatRole, ProviderAttempt, RecoveryCapability, ToolChoice,
    TraceContext, TransportError,
};
use hearth_testmodel::{Api, Reply, ScriptedModel, Usage};
use serde_json::json;

fn attempt(text: &str) -> ProviderAttempt {
    let (events, _stream) = EventSink::channel("testmodel".into());
    ProviderAttempt {
        messages: vec![ChatMessage::text(ChatRole::User, text)],
        tools: Vec::new(),
        detached_call_ids: Vec::new(),
        tool_choice: ToolChoice::Auto,
        recovery_capability: RecoveryCapability::ReconcileOnly,
        idempotency_key: "testmodel:1".into(),
        attempt: 1,
        max_attempts: 1,
        events,
        trace: TraceContext::none(),
    }
}

fn usage() -> Usage {
    Usage {
        input_tokens: 120,
        output_tokens: 30,
        cache_read_tokens: 100,
        cache_write_tokens: 7,
    }
}

fn script() -> Vec<Reply> {
    vec![
        Reply::text("Let me look at the build first.")
            .and_tool(
                "call-1",
                "bash",
                json!({"command": "cargo build 2>&1 | tail -5"}),
            )
            .and_tool("call-2", "read_file", json!({"path": "src/main.rs"}))
            .with_usage(usage())
            .expecting("fix the build"),
        Reply::text("The build is fixed: a missing semicolon in main.rs, now added.")
            .with_usage(usage()),
    ]
}

fn check_first(response: &ChatResponse) {
    assert_eq!(response.message, "Let me look at the build first.");
    let calls: Vec<_> = response
        .tool_calls
        .iter()
        .map(|c| (c.id.as_str(), c.name.as_str()))
        .collect();
    assert_eq!(calls, [("call-1", "bash"), ("call-2", "read_file")]);
    let args: serde_json::Value = serde_json::from_str(&response.tool_calls[0].arguments).unwrap();
    assert_eq!(
        args,
        json!({"command": "cargo build 2>&1 | tail -5"}),
        "streamed halves are joined"
    );
    let usage = response.provider_usage.as_ref().expect("usage");
    assert_eq!(usage.input_tokens, Some(120));
    assert_eq!(usage.output_tokens, Some(30));
    assert_eq!(usage.cached_input_tokens, Some(100));
    assert_eq!(usage.cache_creation_input_tokens, Some(7));
    assert!(!response.output_truncated);
}

#[tokio::test]
async fn openai_compatible_clients_stream_text_tool_calls_and_usage() {
    let server = ScriptedModel::start(script()).await.unwrap();
    let mut model = OpenAiCompatibleModel::new(
        OpenAiCompatibleConfig::new(server.base_url(), "local-model", Duration::from_secs(5))
            .with_api_key(Some("test-key".into())),
    )
    .unwrap();
    check_first(&model.call(attempt("please fix the build")).await.unwrap());
    let second = model.call(attempt("go on")).await.unwrap();
    assert_eq!(
        second.message,
        "The build is fixed: a missing semicolon in main.rs, now added."
    );
    assert!(second.tool_calls.is_empty());

    let requests = server.requests();
    assert_eq!(requests.len(), 2);
    assert!(requests.iter().all(|r| r.api == Api::OpenAiChat));
    assert_eq!(requests[0].body["stream"], true, "the client streams");
    assert_eq!(
        requests[0].body["messages"][0]["content"],
        "please fix the build"
    );
    assert_eq!(requests[0].header("authorization"), Some("Bearer test-key"));
    assert_eq!(server.remaining(), 0);
}

#[tokio::test]
async fn anthropic_clients_stream_text_tool_calls_and_usage() {
    let server = ScriptedModel::start(script()).await.unwrap();
    let mut model = AnthropicModel::new(AnthropicConfig::new(
        server.base_url(),
        "test-key",
        "claude-test",
        Duration::from_secs(5),
    ))
    .unwrap();
    check_first(&model.call(attempt("please fix the build")).await.unwrap());
    let second = model.call(attempt("go on")).await.unwrap();
    assert!(second.message.starts_with("The build is fixed"));

    let requests = server.requests();
    assert!(requests.iter().all(|r| r.api == Api::AnthropicMessages));
    assert_eq!(requests[0].header("x-api-key"), Some("test-key"));
    assert_eq!(requests[0].body["model"], "claude-test");
}

fn responses_model(server: &ScriptedModel) -> OpenAiResponsesModel {
    OpenAiResponsesModel::new(
        OpenAiResponsesConfig::new(server.base_url(), "gpt-test", Duration::from_secs(5))
            .with_api_key(Some("test-key".into())),
    )
    .unwrap()
}

#[tokio::test]
async fn responses_clients_join_streamed_arguments_once() {
    let server = ScriptedModel::start(script()).await.unwrap();
    let mut model = responses_model(&server);
    let first = model.call(attempt("please fix the build")).await.unwrap();
    assert_eq!(first.message, "Let me look at the build first.");
    let calls: Vec<_> = first
        .tool_calls
        .iter()
        .map(|c| (c.id.as_str(), c.name.as_str(), c.arguments.as_str()))
        .collect();
    let (bash, read) = (
        json!({"command": "cargo build 2>&1 | tail -5"}).to_string(),
        json!({"path": "src/main.rs"}).to_string(),
    );
    assert_eq!(
        calls,
        [("call-1", "bash", &*bash), ("call-2", "read_file", &*read)],
        "the deltas are joined, and the finished call does not repeat them"
    );
    let second = model.call(attempt("go on")).await.unwrap();
    assert!(second.message.starts_with("The build is fixed"));
    assert!(
        server
            .requests()
            .iter()
            .all(|r| r.api == Api::OpenAiResponses)
    );
}

/// Parallel calls as OpenAI's ChatGPT-plan route streams them: no argument
/// deltas, each call's arguments only whole once it is done. Hearth once kept
/// only deltas, so every such call reached its tool with empty arguments.
#[tokio::test]
async fn responses_clients_keep_parallel_call_arguments_sent_whole() {
    let ids = [5, 9, 10, 13, 14];
    let reply = ids
        .iter()
        .fold(Reply::default().whole_call_arguments(), |reply, id| {
            reply.and_tool(format!("call-{id}"), "task_show", json!({"id": id}))
        });
    let server = ScriptedModel::start(vec![reply]).await.unwrap();
    let response = responses_model(&server)
        .call(attempt("show tasks 5, 9, 10, 13 and 14"))
        .await
        .unwrap();
    let calls: Vec<_> = response
        .tool_calls
        .iter()
        .map(|c| (c.id.clone(), c.name.clone(), c.arguments.clone()))
        .collect();
    let expected: Vec<_> = ids
        .iter()
        .map(|id| {
            (
                format!("call-{id}"),
                "task_show".to_owned(),
                json!({"id": id}).to_string(),
            )
        })
        .collect();
    assert_eq!(calls, expected);
}

#[tokio::test]
async fn a_request_past_the_end_of_the_script_fails_loudly() {
    let server = ScriptedModel::start(vec![Reply::text("only one")])
        .await
        .unwrap();
    let mut model = OpenAiCompatibleModel::new(OpenAiCompatibleConfig::new(
        server.base_url(),
        "m",
        Duration::from_secs(5),
    ))
    .unwrap();
    model.call(attempt("one")).await.unwrap();
    let error: TransportError = model.call(attempt("two")).await.unwrap_err();
    assert!(
        format!("{error:?}").contains("script exhausted after 1 replies"),
        "the failure names the cause: {error:?}"
    );
    assert_eq!(
        server.requests()[1].reply,
        None,
        "the refused request is still recorded"
    );
}

#[tokio::test]
async fn a_request_without_the_expected_text_is_refused() {
    let server = ScriptedModel::start(vec![Reply::text("ok").expecting("the secret word")])
        .await
        .unwrap();
    let mut model = OpenAiCompatibleModel::new(OpenAiCompatibleConfig::new(
        server.base_url(),
        "m",
        Duration::from_secs(5),
    ))
    .unwrap();
    let error = model.call(attempt("something else")).await.unwrap_err();
    assert!(
        format!("{error:?}").contains("expected the request to contain"),
        "{error:?}"
    );
}

#[tokio::test]
async fn scripted_errors_and_truncation_reach_the_client() {
    let server = ScriptedModel::start(vec![
        Reply::error(429, "slow down"),
        Reply::text("cut off here").truncated(),
    ])
    .await
    .unwrap();
    let mut model = AnthropicModel::new(AnthropicConfig::new(
        server.base_url(),
        "k",
        "c",
        Duration::from_secs(5),
    ))
    .unwrap();
    let error = model.call(attempt("a")).await.unwrap_err();
    assert!(format!("{error:?}").contains("429"), "{error:?}");
    let cut = model.call(attempt("b")).await.unwrap();
    assert!(cut.output_truncated);
}
