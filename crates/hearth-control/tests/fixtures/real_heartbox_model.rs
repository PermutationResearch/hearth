//! Deterministic model only; native lifecycle, SSH/vsock and UID execution are real.
use axum::body::Body;
use axum::extract::State;
use axum::http::{StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::post;
use axum::{Json, Router};
use serde_json::{Value, json};
use std::collections::BTreeSet;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::sync::{Notify, oneshot};
use tokio::task::JoinHandle;

pub(super) const FIRST: &str = "real Heartbox first qualification task";
pub(super) const SECOND: &str = "real Heartbox second qualification task";
struct ModelState {
    login: String,
    uid: u32,
    started: Mutex<BTreeSet<String>>,
    released: AtomicBool,
    release: Notify,
}
pub(super) struct ModelServer {
    base: String,
    state: Arc<ModelState>,
    stop: Option<oneshot::Sender<()>>,
    join: Option<JoinHandle<()>>,
}
impl ModelServer {
    pub async fn start(login: String, uid: u32) -> Self {
        let state = Arc::new(ModelState {
            login,
            uid,
            started: Mutex::new(BTreeSet::new()),
            released: AtomicBool::new(false),
            release: Notify::new(),
        });
        let app = Router::new()
            .route("/v1/chat/completions", post(reply))
            .fallback(|| async { StatusCode::NOT_FOUND })
            .with_state(state.clone());
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}/v1", listener.local_addr().unwrap());
        let (stop, stopped) = oneshot::channel();
        let join = tokio::spawn(async move {
            axum::serve(listener, app)
                .with_graceful_shutdown(async {
                    let _ = stopped.await;
                })
                .await
                .unwrap();
        });
        Self {
            base,
            state,
            stop: Some(stop),
            join: Some(join),
        }
    }
    pub fn base_url(&self) -> String {
        self.base.clone()
    }
    pub fn started(&self) -> usize {
        self.state.started.lock().unwrap().len()
    }
    pub fn release(&self) {
        self.state.released.store(true, Ordering::SeqCst);
        self.state.release.notify_waiters();
    }
    pub async fn close(mut self) {
        self.release();
        if let Some(stop) = self.stop.take() {
            let _ = stop.send(());
        }
        if let Some(mut join) = self.join.take() {
            match tokio::time::timeout(Duration::from_secs(10), &mut join).await {
                Ok(result) => result.expect("deterministic model server joined without panic"),
                Err(_) => {
                    join.abort();
                    let _ = join.await;
                    panic!("deterministic model server did not join");
                }
            }
        }
    }
}
impl Drop for ModelServer {
    fn drop(&mut self) {
        self.release();
        if let Some(stop) = self.stop.take() {
            let _ = stop.send(());
        }
        if let Some(join) = self.join.take() {
            join.abort();
        }
    }
}
async fn reply(State(state): State<Arc<ModelState>>, Json(body): Json<Value>) -> Response {
    let Some(messages) = body["messages"].as_array() else {
        return StatusCode::BAD_REQUEST.into_response();
    };
    let text = messages
        .iter()
        .filter(|m| m["role"] == "user")
        .map(|m| m["content"].to_string())
        .collect::<Vec<_>>()
        .join("\n");
    let (first, file, word) = if text.contains(FIRST) && !text.contains(SECOND) {
        (true, "first.txt", "first")
    } else if text.contains(SECOND) && !text.contains(FIRST) {
        (false, "second.txt", "second")
    } else {
        let model = body["model"].as_str().unwrap_or("chat-v1");
        let chunk = json!({"id":"chatcmpl-heartbox-coordinator","object":"chat.completion.chunk","model":model,
            "choices":[{"index":0,"delta":{"role":"assistant","content":"ready to coordinate the native qualification"},"finish_reason":"stop"}],
            "usage":{"prompt_tokens":10,"completion_tokens":10,"total_tokens":20}});
        return (
            [(header::CONTENT_TYPE, "text/event-stream")],
            Body::from(format!("data: {chunk}\n\ndata: [DONE]\n\n")),
        )
            .into_response();
    };
    let finished = messages.iter().any(|m| m["role"] == "tool");
    if !finished {
        state.started.lock().unwrap().insert(file.into());
        loop {
            let released = state.release.notified();
            if state.released.load(Ordering::SeqCst) {
                break;
            }
            released.await;
        }
    }
    let id = format!("chatcmpl-real-fleet-{word}");
    let model = body["model"].as_str().unwrap_or("chat-v1");
    let frame = |delta: Value, finish: Value| {
        format!(
            "data: {}\n\n",
            json!({"id":id,"object":"chat.completion.chunk","model":model,"choices":[{"index":0,"delta":delta,"finish_reason":finish}]})
        )
    };
    let mut frames = frame(json!({"role":"assistant","content":""}), Value::Null);
    if finished {
        frames.push_str(&frame(
            json!({"content":"worker committed its result; Hearth must independently verify it"}),
            Value::Null,
        ));
        frames.push_str(&frame(json!({}), json!("stop")));
    } else {
        let login = hearth_control::sshexec::quote(&state.login);
        let command = format!(
            r#"set -e
uid=$(id -u)
login=$(id -un)
printf 'hearth-real-worker-uid=%s\nhearth-real-worker-login=%s\n' "$uid" "$login"
test "$uid" -eq {}
test "$login" = {login}
python3 -c 'import os; names=("ANTHROPIC_API_KEY","CLAUDE_CODE_OAUTH_TOKEN","OPENAI_API_KEY","GITHUB_TOKEN","GH_TOKEN"); assert not any(os.environ.get(n) for n in names); status=open("/proc/self/status").read(); assert any(line.split()==["NoNewPrivs:","1"] for line in status.splitlines()); print("hearth-real-worker-no-new-privs=1"); print("hearth-real-worker-no-secrets=1"); print("hearth-real-worker-boot="+open("/proc/sys/kernel/random/boot_id").read().strip())'
python3 - <<'PY_HEARTBOX_EGRESS'
import socket
s = socket.socket()
s.settimeout(2)
try:
    s.connect(("198.51.100.1", 443))
except OSError:
    print("hearth-real-worker-egress-denied=1")
else:
    raise SystemExit("non-local egress unexpectedly succeeded")
finally:
    s.close()
PY_HEARTBOX_EGRESS
printf '{word}\n' > {file}
git add -- {file}
git commit -m 'real Heartbox {word} result'
"#,
            state.uid
        );
        let call = if first { "work-first" } else { "work-second" };
        frames.push_str(&frame(json!({"tool_calls":[{"index":0,"id":call,"type":"function","function":{"name":"bash","arguments":json!({"command":command}).to_string()}}]}),Value::Null));
        frames.push_str(&frame(json!({}), json!("tool_calls")));
    }
    frames.push_str(&format!("data: {}\n\n",json!({"id":id,"object":"chat.completion.chunk","model":model,"choices":[],"usage":{"prompt_tokens":20,"completion_tokens":20,"total_tokens":40}})));
    frames.push_str("data: [DONE]\n\n");
    (
        [(header::CONTENT_TYPE, "text/event-stream")],
        Body::from(frames),
    )
        .into_response()
}
