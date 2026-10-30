//! Responses must preserve the host's optional-argument contract.
use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::routing::post;
use axum::{Json, Router};
use hearth_agent_core::EventSink;
use hearth_agent_provider_http::{OpenAiResponsesConfig, OpenAiResponsesModel};
use hearth_agent_transport::tower::Service;
use hearth_agent_transport::{
    ChatMessage, ChatRole, ProviderAttempt, RecoveryCapability, ToolChoice,
};
use serde_json::{json, Value};

#[tokio::test]
async fn optional_tool_arguments_are_not_promoted_to_required_by_responses() {
    let schema = json!({
        "type":"object",
        "properties":{"title":{"type":"string"},"parent":{"type":"integer"}},
        "required":["title"],
        "additionalProperties":false
    });
    let captured = Arc::new(Mutex::new(None));
    let seen = captured.clone();
    let router = Router::new().route(
        "/v1/responses",
        post(move |Json(body): Json<Value>| {
            let seen = seen.clone();
            async move {
                *seen.lock().unwrap() = Some(body);
                Json(json!({"output":[{
                    "type":"function_call","call_id":"create-task","name":"task_add",
                    "arguments":"{\"title\":\"Independent task\"}"
                }]}))
            }
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let (stop, stopped) = futures_channel::oneshot::channel::<()>();
    let server = tokio::spawn(async move {
        axum::serve(listener, router)
            .with_graceful_shutdown(async {
                let _ = stopped.await;
            })
            .await
    });
    let (events, _) = EventSink::noop("optional-responses-tool".into());
    let request = ProviderAttempt {
        messages: vec![ChatMessage::text(ChatRole::User, "Create a top-level task")],
        tools: vec![hearth_agent_tools::ToolDefinition::function(
            "task_add",
            "Add a task; parent is optional",
            schema.clone(),
        )],
        detached_call_ids: Vec::new(),
        tool_choice: ToolChoice::Auto,
        recovery_capability: RecoveryCapability::ReconcileOnly,
        idempotency_key: "optional-tool:1".into(),
        attempt: 1,
        max_attempts: 1,
        events,
        trace: Default::default(),
    };
    let mut model = OpenAiResponsesModel::new(OpenAiResponsesConfig::new(
        format!("http://{address}/v1"),
        "model",
        Duration::from_secs(5),
    ))
    .unwrap();
    let result = model.call(request).await;
    let _ = stop.send(());
    server.await.unwrap().unwrap();
    let result = result.unwrap();
    let body = captured.lock().unwrap().take().unwrap();
    assert_eq!(
        body["tools"][0]["strict"], false,
        "Responses otherwise normalizes optional integer fields into required ones"
    );
    assert_eq!(
        body["tools"][0]["parameters"], schema,
        "preserve the original schema; callers distinguish omission from null"
    );
    assert_eq!(
        serde_json::from_str::<Value>(&result.tool_calls[0].arguments).unwrap(),
        json!({"title":"Independent task"})
    );
}
