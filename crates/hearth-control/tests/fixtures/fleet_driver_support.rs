//! External AgentBox/model fixtures for fleet_driver.rs; not isolation proof.
use crate::common::agent::{World, model, service, world};
use axum::{
    Router,
    body::{Body, to_bytes},
    extract::{Request, State},
    http::{StatusCode, header},
    response::{IntoResponse, Response},
    routing::any,
};
use hearth_control::{
    fleet::{
        agentbox::AgentBoxConfig,
        agentbox_io::AgentBoxIoConfig,
        runtime::{FleetConfig, FleetProject, FleetRuntime},
        store::{Attempt, NewFleet},
    },
    principal::Principal,
    sshexec::quote,
    tasks::NewTask,
    threads::{MachineAccess, Threads},
};
use hearth_testmodel::Reply;
use serde_json::{Value, json};
use std::{
    collections::HashMap,
    path::{Path, PathBuf},
    process::Command,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicUsize, Ordering},
    },
    time::Duration,
};
use tokio::{
    sync::{Notify, oneshot},
    task::JoinHandle,
};
use uuid::Uuid;
#[derive(Clone)]
struct Record {
    body: Value,
    root: PathBuf,
    attempt: Uuid,
}
pub(super) struct CloudState {
    pub(super) root: PathBuf,
    stage: PathBuf,
    pool: deadpool_postgres::Pool,
    uid: i32,
    records: Mutex<HashMap<String, Record>>,
    pub(super) events: Mutex<Vec<Value>>,
    model_started: AtomicUsize,
    active_models: AtomicUsize,
    pub(super) peak_models: AtomicUsize,
    changed: Notify,
    released: AtomicBool,
    release: Notify,
}
impl CloudState {
    pub(super) fn release_models(&self) {
        self.released.store(true, Ordering::SeqCst);
        self.release.notify_waiters();
    }
    pub(super) async fn started(&self, count: usize) {
        tokio::time::timeout(Duration::from_secs(20), async {
            loop {
                let notified = self.changed.notified();
                if self.model_started.load(Ordering::SeqCst) >= count {
                    break;
                }
                notified.await;
            }
        })
        .await
        .expect("both real built-in workers reached the external model");
    }
}
pub(super) struct Cloud {
    pub(super) url: String,
    pub(super) state: Arc<CloudState>,
    stop: oneshot::Sender<()>,
    join: JoinHandle<()>,
}
impl Cloud {
    async fn start(
        root: PathBuf,
        stage: PathBuf,
        pool: deadpool_postgres::Pool,
        uid: i32,
        hold: bool,
    ) -> Self {
        std::fs::create_dir_all(root.join("workers")).unwrap();
        let state = Arc::new(CloudState {
            root,
            stage,
            pool,
            uid,
            records: Mutex::new(HashMap::new()),
            events: Mutex::new(Vec::new()),
            model_started: AtomicUsize::new(0),
            active_models: AtomicUsize::new(0),
            peak_models: AtomicUsize::new(0),
            changed: Notify::new(),
            released: AtomicBool::new(!hold),
            release: Notify::new(),
        });
        let router = Router::new()
            .fallback(any(external))
            .with_state(state.clone());
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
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
            url,
            state,
            stop,
            join,
        }
    }
    pub(super) async fn close(self) {
        self.state.release_models();
        let _ = self.stop.send(());
        tokio::time::timeout(Duration::from_secs(10), self.join)
            .await
            .expect("external fixture joined")
            .unwrap();
    }
}
async fn external(State(s): State<Arc<CloudState>>, request: Request) -> Response {
    let method = request.method().to_string();
    let uri = request.uri().to_string();
    if uri.starts_with("/v1/chat/completions") {
        let bytes = to_bytes(request.into_body(), 2 * 1024 * 1024)
            .await
            .unwrap();
        let body: Value = serde_json::from_slice(&bytes).unwrap();
        return model_reply(s, body).await;
    }
    // Model context discovery is separate from the AgentBox bearer plane.
    if method == "GET" && matches!(uri.as_str(), "/props" | "/api/ps") {
        return StatusCode::NOT_FOUND.into_response();
    }
    if request
        .headers()
        .get(header::AUTHORIZATION)
        .is_none_or(|value| value != "Bearer fleet-driver-fixture-token")
    {
        return StatusCode::UNAUTHORIZED.into_response();
    }
    let bytes = to_bytes(request.into_body(), 65536).await.unwrap();
    let body: Value = if bytes.is_empty() {
        Value::Null
    } else {
        serde_json::from_slice(&bytes).unwrap()
    };
    if uri == "/api/v1/system" {
        return axum::Json(json!({"build":{"version":"0.33.0"}})).into_response();
    }
    if method == "POST" && uri == "/api/v1/boxes" {
        assert_eq!(body["agent"], "none");
        assert_eq!(body["opts"]["carrySkip"], true);
        assert_eq!(body["opts"]["borrowCredentials"], json!([]));
        let name = body["name"].as_str().unwrap();
        let attempt = Uuid::parse_str(
            name.strip_prefix("hearth-")
                .unwrap()
                .split("-e")
                .next()
                .unwrap(),
        )
        .unwrap();
        let id = format!("box-{name}");
        let root = s.root.join("workers").join(&id);
        let repo = root.join("repo");
        let home = root.join("home");
        std::fs::create_dir_all(&home).unwrap();
        git(
            &s.stage,
            &[
                "clone",
                "--no-hardlinks",
                s.stage.to_str().unwrap(),
                repo.to_str().unwrap(),
            ],
        );
        git(
            &repo,
            &[
                "checkout",
                "-b",
                &format!("agentbox/{name}"),
                body["fromBranch"].as_str().unwrap(),
            ],
        );
        let record = Record {
            body: json!({"id":id,"name":name,"projectId":body["projectId"],"provider":body["provider"],"state":"running","status":"running"}),
            root: root.clone(),
            attempt,
        };
        std::fs::write(
            root.join("fixture.json"),
            json!({"uid":s.uid,"repo":repo,"home":home}).to_string(),
        )
        .unwrap();
        assert!(
            s.records
                .lock()
                .unwrap()
                .insert(id.clone(), record)
                .is_none()
        );
        s.events
            .lock()
            .unwrap()
            .push(json!({"kind":"created","box":id,"attempt":attempt}));
        return (
            StatusCode::ACCEPTED,
            axum::Json(json!({"jobId":format!("job-{id}")})),
        )
            .into_response();
    }
    if let Some(job) = uri.strip_prefix("/api/v1/jobs/") {
        let id = job.strip_prefix("job-").unwrap();
        return axum::Json(json!({"id":job,"status":"done","boxId":id})).into_response();
    }
    if uri.starts_with("/api/v1/boxes?") {
        let records = s.records.lock().unwrap();
        let boxes: Vec<Value> = if uri == "/api/v1/boxes?live=1" {
            records.values().map(|r| r.body.clone()).collect()
        } else {
            let name = uri.strip_prefix("/api/v1/boxes?ref=").unwrap();
            records
                .values()
                .filter(|r| r.body["name"] == name)
                .map(|r| r.body.clone())
                .collect()
        };
        if uri.ends_with("?live=1") {
            s.events
                .lock()
                .unwrap()
                .push(json!({"kind":"live","boxes":boxes}));
        }
        return axum::Json(json!({"boxes":boxes})).into_response();
    }
    if let Some(rest) = uri.strip_prefix("/api/v1/boxes/") {
        let (id, action) = rest.split_once('/').unwrap_or((rest, ""));
        let record = s.records.lock().unwrap().get(id).cloned();
        let Some(record) = record else {
            return (
                StatusCode::NOT_FOUND,
                axum::Json(json!({"error":{"code":"not_found"}})),
            )
                .into_response();
        };
        if method == "GET" {
            return axum::Json(record.body).into_response();
        }
        let c = s.pool.get().await.unwrap();
        let row=c.query_one("SELECT a.receipt,e.state,e.joined,a.state,d.receipt,d.delete_after<=clock_timestamp() FROM fleet_attempts a JOIN fleet_environments e ON e.attempt_id=a.id LEFT JOIN fleet_diagnostic_retention d ON d.attempt_id=a.id WHERE a.id=$1",&[&record.attempt]).await.unwrap();
        let receipt: Option<Value> = row.get(0);
        let state: String = row.get(1);
        let joined: bool = row.get(2);
        let attempt_state: String = row.get(3);
        let diagnostic: Option<Value> = row.get(4);
        let retention_due: bool = row.get::<_, Option<bool>>(5).unwrap_or(false);
        drop(c);
        match action {
            "start" => {
                let mut records = s.records.lock().unwrap();
                let record = records.get_mut(id).unwrap();
                record.body["state"] = json!("running");
                record.body["status"] = json!("running");
            }
            "stop" => {
                assert!(
                    receipt.is_some()
                        || matches!(attempt_state.as_str(), "uncertain" | "failed" | "cancelled"),
                    "normal execution collects its proposal before stop; fixed cleanup may stop a known failed/uncertain worker without discarding it"
                );
                let mut records = s.records.lock().unwrap();
                let record = records.get_mut(id).unwrap();
                record.body["state"] = json!("stopped");
                record.body["status"] = json!("stopped");
            }
            "destroy" => {
                if receipt.is_none() {
                    use sha2::{Digest, Sha256};
                    assert!(
                        retention_due,
                        "uncollected worker deletion requires a due owner retention decision"
                    );
                    let diagnostic = diagnostic
                        .as_ref()
                        .expect("durable diagnostic receipt precedes provider deletion");
                    let path = diagnostic["path"].as_str().unwrap();
                    let bytes = std::fs::read(path)
                        .expect("home diagnostic bytes exist before provider destruction");
                    assert_eq!(diagnostic["bytes"].as_u64().unwrap(), bytes.len() as u64);
                    assert_eq!(
                        diagnostic["sha256"],
                        format!("{:x}", Sha256::digest(&bytes))
                    );
                    let manifest: Value = serde_json::from_slice(&bytes).unwrap();
                    assert_eq!(manifest["attempt_id"], record.attempt.to_string());
                    assert_eq!(manifest["resource_id"], id);
                    assert_eq!(manifest["discard_uncollected"], true);
                }
                assert!(
                    joined,
                    "worker deletion requires observed stopped/joined state"
                );
                assert_eq!(
                    state, "destroying",
                    "destroy intent must precede backend effect"
                );
                std::fs::remove_dir_all(&record.root).unwrap();
                s.records.lock().unwrap().remove(id);
            }
            _ => panic!("unexpected lifecycle action {action}"),
        }
        s.events.lock().unwrap().push(json!({"kind":action,"box":id,"attempt":record.attempt,"receipt":receipt.is_some(),"diagnostic_receipt":diagnostic.is_some(),"retention_due":retention_due,"joined":joined}));
        return axum::Json(json!({"ok":true})).into_response();
    }
    panic!("unexpected external request {method} {uri}")
}

async fn model_reply(s: Arc<CloudState>, body: Value) -> Response {
    let messages = body["messages"].as_array().unwrap();
    let text = messages
        .iter()
        .filter(|m| m["role"] == "user")
        .map(|m| m["content"].to_string())
        .collect::<Vec<_>>()
        .join("\n");
    let first = text.contains("first task");
    let title = if first { "first task" } else { "second task" };
    let file = if first { "first.txt" } else { "second.txt" };
    let finished = messages.iter().any(|m| m["role"] == "tool");
    if !finished {
        s.model_started.fetch_add(1, Ordering::SeqCst);
        let active = s.active_models.fetch_add(1, Ordering::SeqCst) + 1;
        s.peak_models.fetch_max(active, Ordering::SeqCst);
        s.changed.notify_waiters();
        loop {
            let released = s.release.notified();
            if s.released.load(Ordering::SeqCst) {
                break;
            }
            released.await;
        }
    } else {
        let c = s.pool.get().await.unwrap();
        let status: String = c
            .query_one("SELECT status FROM machine_tasks WHERE title=$1", &[&title])
            .await
            .unwrap()
            .get(0);
        assert_eq!(
            status, "open",
            "model completion must not close a task before accepted integration"
        );
        drop(c);
        s.active_models.fetch_sub(1, Ordering::SeqCst);
    }
    let id = format!("chatcmpl-fleet-{file}");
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
            json!({"content":"committed worker result"}),
            Value::Null,
        ));
        frames.push_str(&frame(json!({}), json!("stop")));
    } else {
        let command = format!(
            "printf '{}\\n' > {file} && git add -- {file} && git commit -m 'fleet result'",
            if first { "first" } else { "second" }
        );
        frames.push_str(&frame(json!({"tool_calls":[{"index":0,"id":"work","type":"function","function":{"name":"bash","arguments":json!({"command":command}).to_string()}}]}),Value::Null));
        frames.push_str(&frame(json!({}), json!("tool_calls")));
    }
    frames.push_str(&format!("data: {}\n\n",json!({"id":id,"object":"chat.completion.chunk","model":model,"choices":[],"usage":{"prompt_tokens":10,"completion_tokens":10,"total_tokens":20}})));
    frames.push_str("data: [DONE]\n\n");
    (
        [(header::CONTENT_TYPE, "text/event-stream")],
        Body::from(frames),
    )
        .into_response()
}

pub(super) struct Journey {
    pub(super) w: World,
    pub(super) runtime: Arc<FleetRuntime>,
    pub(super) threads: Threads,
    pub(super) cloud: Cloud,
    pub(super) run: Uuid,
    pub(super) attempts: Vec<Attempt>,
    pub(super) canonical: PathBuf,
    pub(super) base: String,
    pub(super) checks: PathBuf,
}
impl Journey {
    pub(super) async fn new(count: usize, fail_verify: bool, hold_models: bool) -> Self {
        let w = world(vec![Reply::text("ready")], Duration::from_secs(60)).await;
        let canonical = w.sshd.work();
        git(&canonical, &["init", "--template=", "-b", "main"]);
        git(&canonical, &["config", "user.name", "Home Fixture"]);
        git(
            &canonical,
            &["config", "user.email", "home@example.invalid"],
        );
        std::fs::write(canonical.join("base.txt"), "base\n").unwrap();
        git(&canonical, &["add", "base.txt"]);
        git(&canonical, &["commit", "-m", "base"]);
        let base = git(&canonical, &["rev-parse", "HEAD"]);
        let coordinator = w.start("coordinate", json!({"mode":"auto"})).await;
        assert_eq!(w.settled(&coordinator).await["state"], "idle");
        let coordinator: Uuid = coordinator.parse().unwrap();
        let c = w.h.db.connect().await;
        let row=c.query_one("SELECT t.started_by,t.machine_id,u.unix_uid FROM threads t JOIN users u ON u.id=t.started_by WHERE t.id=$1",&[&coordinator]).await.unwrap();
        let user: Uuid = row.get(0);
        let machine: Uuid = row.get(1);
        let uid: i32 = row
            .get::<_, Option<i32>>(2)
            .expect("world has admitted the initiating person's Unix account");
        drop(c);
        let root = w.sshd.dir.0.join("agentbox-driver");
        std::fs::create_dir_all(&root).unwrap();
        let stage = root.join("stage");
        git(
            &canonical,
            &[
                "clone",
                "--no-hardlinks",
                canonical.to_str().unwrap(),
                stage.to_str().unwrap(),
            ],
        );
        let cli = root.join("agentbox-cli.py");
        std::fs::write(&cli, include_str!("fleet_driver_cli.py")).unwrap();
        private_mode(&cli, 0o700);
        let token = root.join("token");
        std::fs::write(&token, "fleet-driver-fixture-token").unwrap();
        private_mode(&token, 0o600);
        let operator = root.join("operator");
        std::fs::create_dir_all(&operator).unwrap();
        let cloud = Cloud::start(
            root.clone(),
            stage.clone(),
            w.h.db.pool.clone(),
            uid,
            hold_models,
        )
        .await;
        let runtime = Arc::new(
            FleetRuntime::new(
                w.h.db.pool.clone(),
                FleetConfig {
                    agentbox: AgentBoxConfig {
                        base_url: format!("{}/api/v1/", cloud.url),
                        token_file: token,
                        pinned_version: "0.33.0".into(),
                        provider: "docker".into(),
                        allow_loopback_http: true,
                        request_timeout_secs: 10,
                    },
                    io: AgentBoxIoConfig {
                        executable: cli,
                        operator_home: operator,
                        project_dir: stage.clone(),
                        pinned_version: "0.33.0".into(),
                        login: "fixture".into(),
                        expected_uid: uid as u32,
                        worker_home: root.join("unused-home"),
                        timeout_secs: 20,
                        max_output_bytes: 4 * 1024 * 1024,
                    },
                    projects: vec![FleetProject {
                        machine,
                        repository: canonical.display().to_string(),
                        project_id: "fixture-project".into(),
                        staging_dir: stage,
                        seed_head: base.clone(),
                        worker_workdir: "/workspace".into(),
                        artifact_root: root.join("artifacts").display().to_string(),
                    }],
                    lease_secs: 300,
                    tick_secs: 1,
                    max_workers: 2,
                },
            )
            .unwrap(),
        );
        let mut chat = model("chat", &w.chat);
        chat.base_url = format!("{}/v1", cloud.url);
        chat.timeout_secs = 30;
        let threads = service(
            w.h.db.pool.clone(),
            &[chat, model("small", &w.compressor)],
            Duration::from_secs(60),
            &w.key,
            &w.sshd,
            &w.deploys,
        )
        .with_fleet_tools(runtime.clone());
        let access: Arc<dyn MachineAccess> = w.h.app.clone();
        threads.attach(Arc::downgrade(&access));
        let checks = root.join("checked-candidates");
        let lock = root.join("verification-held");
        let verify = format!(
            "mkdir -- {lock}\ntrap 'rmdir -- {lock}' EXIT\ntest -f base.txt\nprintf '%s:%s:%s\\n' \"$(git rev-parse HEAD)\" \"$(if test -f first.txt; then echo 1; else echo 0; fi)\" \"$(if test -f second.txt; then echo 1; else echo 0; fi)\" >> {checks}\nsleep 0.05\n{last}",
            lock = quote(lock.to_str().unwrap()),
            checks = quote(checks.to_str().unwrap()),
            last = if fail_verify { "false" } else { "true" }
        );
        let who = Principal::User {
            id: user,
            instance_admin: false,
        };
        let run = runtime
            .store
            .create(
                &who,
                NewFleet {
                    coordinator,
                    repo: canonical.display().to_string(),
                    target_ref: "refs/heads/main".into(),
                    verify: vec![verify],
                    max_parallel: 2,
                    max_attempts: 2,
                    timeout_secs: 120,
                },
            )
            .await
            .unwrap();
        for index in 0..count {
            let (title, path) = if index == 0 {
                ("first task", "first.txt")
            } else {
                ("second task", "second.txt")
            };
            let task =
                w.h.app
                    .control
                    .add_task(
                        &who,
                        "acme",
                        "dev",
                        NewTask {
                            title,
                            detail: "create and commit the named file",
                            blocked_by: &[],
                            parent: None,
                        },
                    )
                    .await
                    .unwrap()["id"]
                    .as_i64()
                    .unwrap();
            runtime
                .store
                .enqueue(&who, run, task, vec![path.into()])
                .await
                .unwrap();
        }
        let mut attempts = Vec::new();
        for _ in 0..count {
            attempts.push(
                runtime
                    .store
                    .claim_next(run, Uuid::new_v4(), 300)
                    .await
                    .unwrap()
                    .expect("independent task admitted"),
            );
        }
        Self {
            w,
            runtime,
            threads,
            cloud,
            run,
            attempts,
            canonical,
            base,
            checks,
        }
    }
    pub(super) async fn open_tasks(&self) -> i64 {
        self.w.h.db.connect().await.query_one("SELECT count(*) FROM machine_tasks t JOIN fleet_items i ON i.task_id=t.id WHERE i.run_id=$1 AND t.status='open'",&[&self.run]).await.unwrap().get(0)
    }
    pub(super) async fn close(self) {
        self.cloud.state.release_models();
        self.threads.crash_for_tests().await;
        self.w.h.app.threads.crash_for_tests().await;
        self.cloud.close().await;
    }
}
fn private_mode(path: &Path, mode: u32) {
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode)).unwrap();
}
pub(super) fn git(repo: &Path, args: &[&str]) -> String {
    let out = Command::new("git")
        .arg("-C")
        .arg(repo)
        .args(args)
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8(out.stdout).unwrap().trim().into()
}
