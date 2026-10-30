//! A joined local model fixture; it never forwards requests or uses a provider key.
use axum::body::Body;
use axum::extract::State;
use axum::http::{StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::post;
use axum::{Json, Router};
use serde_json::{Value, json};
use std::collections::VecDeque;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::sync::oneshot;
use tokio::task::JoinHandle;

pub enum Reply {
    Text(String),
    Tool { id: String, arguments: Value },
}
pub struct Model {
    base: String,
    script: Arc<Mutex<VecDeque<Reply>>>,
    stop: Option<oneshot::Sender<()>>,
    join: Option<JoinHandle<()>>,
}
impl Model {
    pub async fn start() -> Self {
        let script = Arc::new(Mutex::new(VecDeque::new()));
        let router = Router::new()
            .route("/v1/chat/completions", post(reply))
            .with_state(script.clone());
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}/v1", listener.local_addr().unwrap());
        let (stop, stopped) = oneshot::channel();
        let join = tokio::spawn(async move {
            axum::serve(listener, router)
                .with_graceful_shutdown(async {
                    let _ = stopped.await;
                })
                .await
                .unwrap();
        });
        Self {
            base,
            script,
            stop: Some(stop),
            join: Some(join),
        }
    }
    pub fn base_url(&self) -> String {
        self.base.clone()
    }
    pub fn script(&self, replies: impl IntoIterator<Item = Reply>) {
        let mut script = self.script.lock().unwrap();
        assert!(
            script.is_empty(),
            "previous native model script must be consumed"
        );
        script.extend(replies);
    }
    pub async fn close(&mut self) {
        if let Some(stop) = self.stop.take() {
            let _ = stop.send(());
        }
        if let Some(mut join) = self.join.take() {
            match tokio::time::timeout(Duration::from_secs(10), &mut join).await {
                Ok(result) => result.expect("native model server joined without panic"),
                Err(_) => {
                    join.abort();
                    let _ = join.await;
                    panic!("native model server did not join");
                }
            }
        }
    }
}
impl Drop for Model {
    fn drop(&mut self) {
        if let Some(stop) = self.stop.take() {
            let _ = stop.send(());
        }
        if let Some(join) = self.join.take() {
            join.abort();
        }
    }
}
async fn reply(
    State(script): State<Arc<Mutex<VecDeque<Reply>>>>,
    Json(body): Json<Value>,
) -> Response {
    if !body["messages"].is_array() {
        return StatusCode::BAD_REQUEST.into_response();
    }
    let reply = script
        .lock()
        .unwrap()
        .pop_front()
        .unwrap_or_else(|| Reply::Text("native fixture ready".into()));
    let (delta, finish) = match reply {
        Reply::Text(text) => (json!({"role":"assistant","content":text}), "stop"),
        Reply::Tool { id, arguments } => (
            json!({"role":"assistant","tool_calls":[{"index":0,"id":id,"type":"function","function":{"name":"integration_run","arguments":arguments.to_string()}}]}),
            "tool_calls",
        ),
    };
    let chunk = json!({"id":"native-workbench-model","object":"chat.completion.chunk","model":body["model"],"choices":[{"index":0,"delta":delta,"finish_reason":finish}],"usage":{"prompt_tokens":10,"completion_tokens":10,"total_tokens":20}});
    (
        [(header::CONTENT_TYPE, "text/event-stream")],
        Body::from(format!("data: {chunk}\n\ndata: [DONE]\n\n")),
    )
        .into_response()
}
