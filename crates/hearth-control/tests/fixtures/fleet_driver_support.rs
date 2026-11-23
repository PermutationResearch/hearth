//! Native-host and model fixtures for fleet_driver.rs; not identity/isolation proof.
use crate::common::agent::{World, model, service, world};
use axum::Router;
use axum::body::{Body, to_bytes};
use axum::extract::{Request, State};
use axum::http::{StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::any;
use hearth_control::fleet::heartbox::{
    HeartboxConfig, HeartboxCreate, HeartboxExecution, HeartboxHost, Ownership,
};
use hearth_control::fleet::runtime::{FleetConfig, FleetProject, FleetRuntime};
use hearth_control::fleet::store::{Attempt, NewFleet};
use hearth_control::principal::Principal;
use hearth_control::registry::Machine;
use hearth_control::sshexec::{Output, quote};
use hearth_control::tasks::NewTask;
use hearth_control::threads::{MachineAccess, Threads};
use hearth_control::{Error, Result};
use hearth_testmodel::Reply;
use serde_json::{Value, json};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWriteExt};
use tokio::process::Command as AsyncCommand;
use tokio::sync::{Notify, oneshot, watch};
use tokio::task::JoinHandle;
use uuid::Uuid;

#[derive(Clone)]
struct Record {
    machine: Machine,
    root: PathBuf,
    user: Uuid,
    team: String,
    stop: watch::Sender<bool>,
    active: Arc<AtomicUsize>,
    joined: Arc<Notify>,
}
pub(super) struct NativeState {
    pub(super) root: PathBuf,
    pool: deadpool_postgres::Pool,
    uid: i32,
    records: Mutex<HashMap<Uuid, Record>>,
    pub(super) events: Mutex<Vec<Value>>,
    pub(super) cancel_after_create: Mutex<Option<watch::Sender<bool>>>,
    model_started: AtomicUsize,
    active_models: AtomicUsize,
    pub(super) peak_models: AtomicUsize,
    changed: Notify,
    released: AtomicBool,
    release: Notify,
}
impl NativeState {
    pub(super) fn release_models(&self) {
        self.released.store(true, Ordering::SeqCst);
        self.release.notify_waiters();
    }
    pub(super) async fn started(&self, count: usize) {
        self.wait_started(count)
            .await
            .unwrap_or_else(|diagnostic| panic!("{diagnostic}"));
    }
    pub(super) async fn wait_started(&self, count: usize) -> std::result::Result<(), String> {
        let reached = tokio::time::timeout(Duration::from_secs(20), async {
            loop {
                let notified = self.changed.notified();
                if self.model_started.load(Ordering::SeqCst) >= count {
                    break;
                }
                notified.await;
            }
        })
        .await;
        if reached.is_ok() {
            return Ok(());
        }
        // Lifecycle metadata and persisted failure messages only: no scripts,
        // model prompts, tool outputs, credentials or ambient environment.
        let events = self.events.lock().unwrap().clone();
        let persisted = tokio::time::timeout(Duration::from_secs(2), async {
            let c = self.pool.get().await.map_err(|error| error.to_string())?;
            let rows = c.query("SELECT jsonb_build_object('attempt',a.id,'attempt_state',a.state,'attempt_error',left(a.error,1000),'environment_state',e.state,'resource',e.resource_id,'worker_thread',a.worker_thread,'worker_state',t.state,'worker_error',(SELECT left(payload->>'error',1000) FROM thread_events v WHERE v.thread_id=a.worker_thread AND v.kind='turn.failed' ORDER BY seq DESC LIMIT 1),'worker_events',(SELECT jsonb_agg(jsonb_build_object('seq',v.seq,'kind',v.kind) ORDER BY v.seq) FROM thread_events v WHERE v.thread_id=a.worker_thread)) FROM fleet_attempts a LEFT JOIN fleet_environments e ON e.attempt_id=a.id LEFT JOIN threads t ON t.id=a.worker_thread ORDER BY a.created_at", &[]).await.map_err(|error| error.to_string())?;
            Ok::<_, String>(rows.iter().map(|row| row.get::<_, Value>(0)).collect::<Vec<_>>())
        }).await;
        let persisted = match persisted {
            Ok(Ok(rows)) => json!({"attempts":rows}),
            Ok(Err(error)) => json!({"diagnostic_error":error}),
            Err(_) => json!({"diagnostic_error":"persisted state probe exceeded 2 seconds"}),
        };
        Err(format!(
            "built-in workers did not reach the external model within 20 seconds: {}",
            json!({"wanted":count,"started":self.model_started.load(Ordering::SeqCst),"native_events":events,"persisted":persisted})
        ))
    }
    fn owned(&self, user: Uuid, team: &str, id: Uuid) -> Result<Record> {
        let record = self
            .records
            .lock()
            .unwrap()
            .get(&id)
            .cloned()
            .ok_or_else(|| Error::NotFound("native fixture machine is absent".into()))?;
        if record.user != user || record.team != team {
            return Err(Error::Denied(
                "native fixture identity differs from its owner".into(),
            ));
        }
        Ok(record)
    }
    async fn lifecycle(&self, user: Uuid, team: &str, id: Uuid, action: &str) -> Result<Machine> {
        let record = self.owned(user, team, id)?;
        let c = self.pool.get().await?;
        let row = c.query_one("SELECT a.receipt,e.state,e.joined,a.state,d.receipt,d.delete_after<=clock_timestamp() FROM fleet_attempts a JOIN fleet_environments e ON e.attempt_id=a.id LEFT JOIN fleet_diagnostic_retention d ON d.attempt_id=a.id WHERE a.id=$1", &[&id]).await?;
        let receipt: Option<Value> = row.get(0);
        let state: String = row.get(1);
        let joined: bool = row.get(2);
        let attempt_state: String = row.get(3);
        let diagnostic: Option<Value> = row.get(4);
        let retention_due = row.get::<_, Option<bool>>(5).unwrap_or(false);
        drop(c);
        match action {
            "start" => {
                record.stop.send_replace(false);
                self.records
                    .lock()
                    .unwrap()
                    .get_mut(&id)
                    .unwrap()
                    .machine
                    .state = "running".into();
            }
            "stop" => {
                assert!(
                    receipt.is_some()
                        || matches!(attempt_state.as_str(), "uncertain" | "failed" | "cancelled"),
                    "normal work collects its proposal before stop; failed/uncertain cleanup can stop without discarding files"
                );
                record.stop.send_replace(true);
                tokio::time::timeout(Duration::from_secs(5), async {
                    loop {
                        let notified = record.joined.notified();
                        if record.active.load(Ordering::SeqCst) == 0 {
                            break;
                        }
                        notified.await;
                    }
                })
                .await
                .expect("native fixture joins all owned command processes before stop");
                self.records
                    .lock()
                    .unwrap()
                    .get_mut(&id)
                    .unwrap()
                    .machine
                    .state = "stopped".into();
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
                        .expect("durable diagnostic receipt precedes native deletion");
                    let bytes = std::fs::read(diagnostic["path"].as_str().unwrap())
                        .expect("canonical diagnostic bytes exist before native destruction");
                    assert_eq!(diagnostic["bytes"].as_u64().unwrap(), bytes.len() as u64);
                    assert_eq!(
                        diagnostic["sha256"],
                        format!("{:x}", Sha256::digest(&bytes))
                    );
                    let manifest: Value = serde_json::from_slice(&bytes).unwrap();
                    assert_eq!(manifest["attempt_id"], id.to_string());
                    assert_eq!(manifest["resource_id"], id.to_string());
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
                assert_eq!(record.machine.state, "stopped");
                assert_eq!(record.active.load(Ordering::SeqCst), 0);
                std::fs::remove_dir_all(&record.root).unwrap();
                self.records.lock().unwrap().remove(&id);
            }
            _ => panic!("unexpected native lifecycle action {action}"),
        }
        self.events.lock().unwrap().push(json!({"kind":action,"box":id,"attempt":id,"receipt":receipt.is_some(),"diagnostic_receipt":diagnostic.is_some(),"retention_due":retention_due,"joined":joined}));
        Ok(self
            .records
            .lock()
            .unwrap()
            .get(&id)
            .map(|r| r.machine.clone())
            .unwrap_or(record.machine))
    }
}

#[async_trait::async_trait]
impl HeartboxHost for NativeState {
    async fn create(&self, request: HeartboxCreate) -> Result<Machine> {
        let c = self.pool.get().await?;
        let team = c
            .query_one("SELECT id FROM teams WHERE slug=$1", &[&request.team])
            .await?
            .get(0);
        let host = c
            .query_one("SELECT id FROM hosts ORDER BY name LIMIT 1", &[])
            .await?
            .get(0);
        drop(c);
        let machine = Machine {
            id: request.id,
            team_id: team,
            name: Ownership {
                attempt: request.id,
                epoch: 1,
            }
            .name(),
            host_id: host,
            host_machine_name: format!("m-{}", request.id.simple()),
            image: request.config.image,
            vcpus: i32::from(request.config.vcpus),
            mem_mib: request.config.mem_mib as i32,
            disk_gib: request.config.disk_gib.map(|n| n as i32),
            state: "stopped".into(),
            last_stop: None,
            guest_ip: Some("127.0.0.1".into()),
            guest_host_key: Some("fixture".into()),
            idle_stop_minutes: 0,
            cloned_from: None,
            trial_of: None,
        };
        let root = self.root.join("workers").join(request.id.to_string());
        std::fs::create_dir(&root).unwrap();
        std::fs::create_dir(root.join("repo")).unwrap();
        std::fs::create_dir(root.join("home")).unwrap();
        assert!(
            !root.join("repo/.git").exists(),
            "native worker starts without a cloned staging repository"
        );
        let (stop, _) = watch::channel(false);
        let record = Record {
            machine: machine.clone(),
            root,
            user: request.user,
            team: request.team,
            stop,
            active: Arc::new(AtomicUsize::new(0)),
            joined: Arc::new(Notify::new()),
        };
        assert!(
            self.records
                .lock()
                .unwrap()
                .insert(request.id, record)
                .is_none()
        );
        self.events
            .lock()
            .unwrap()
            .push(json!({"kind":"created","box":request.id,"attempt":request.id}));
        if let Some(cancel) = self.cancel_after_create.lock().unwrap().take() {
            cancel.send_replace(true);
        }
        Ok(machine)
    }
    async fn observe(&self, user: Uuid, team: &str, id: Uuid) -> Result<Option<Machine>> {
        let record = self.records.lock().unwrap().get(&id).cloned();
        if let Some(record) = &record
            && (record.user != user || record.team != team)
        {
            return Err(Error::Denied(
                "native fixture inventory belongs to another owner".into(),
            ));
        }
        let boxes: Vec<_> = self
            .records
            .lock()
            .unwrap()
            .values()
            .map(|r| json!({"id":r.machine.id,"status":r.machine.state}))
            .collect();
        self.events
            .lock()
            .unwrap()
            .push(json!({"kind":"live","boxes":boxes}));
        Ok(record.map(|r| r.machine))
    }
    async fn start(&self, user: Uuid, team: &str, id: Uuid) -> Result<Machine> {
        self.lifecycle(user, team, id, "start").await
    }
    async fn stop(&self, user: Uuid, team: &str, id: Uuid) -> Result<Machine> {
        self.lifecycle(user, team, id, "stop").await
    }
    async fn destroy(&self, user: Uuid, team: &str, id: Uuid) -> Result<()> {
        self.lifecycle(user, team, id, "destroy").await.map(|_| ())
    }
    async fn execute(
        &self,
        request: HeartboxExecution,
        cancel: &mut watch::Receiver<bool>,
    ) -> Result<Output> {
        let record = self.owned(request.user, &request.team, request.resource)?;
        assert_eq!(request.resource, request.attempt);
        assert_eq!(
            request.expected_uid, self.uid as u32,
            "fixture receives the admitted identity metadata; this is not UID isolation proof"
        );
        assert_eq!(record.machine.state, "running");
        let repo = record.root.join("repo");
        let home = record.root.join("home");
        let person_home = hearth_control::people::home(&request.login);
        let argv: Vec<_> = request
            .argv
            .iter()
            .map(|arg| {
                arg.replace(&request.workdir, repo.to_str().unwrap())
                    .replace(&person_home, home.to_str().unwrap())
            })
            .collect();
        let mut stopped = record.stop.subscribe();
        if *cancel.borrow() || *stopped.borrow() {
            return Ok(Output {
                cancelled: true,
                ..Output::default()
            });
        }
        let mut child = AsyncCommand::new(&argv[0])
            .args(&argv[1..])
            .current_dir(&repo)
            .env_clear()
            .env("HOME", &home)
            .env("USER", &request.login)
            .env("LOGNAME", &request.login)
            .env("PATH", "/usr/local/bin:/usr/bin:/bin")
            .env("LANG", "C.UTF-8")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .process_group(0)
            .kill_on_drop(true)
            .spawn()?;
        let pid = rustix::process::Pid::from_raw(child.id().unwrap() as i32).unwrap();
        let mut group = WorkerGroup(Some(pid));
        record.active.fetch_add(1, Ordering::SeqCst);
        let _active = ActiveExecution {
            active: record.active.clone(),
            joined: record.joined.clone(),
        };
        let mut input = child.stdin.take().unwrap();
        let stdout = child.stdout.take().unwrap();
        let stderr = child.stderr.take().unwrap();
        let exchange = async {
            tokio::join!(
                async {
                    input.write_all(&request.input).await?;
                    input.shutdown().await?;
                    drop(input);
                    Ok::<_, std::io::Error>(())
                },
                read_bounded(stdout),
                read_bounded(stderr)
            )
        };
        tokio::pin!(exchange);
        let exited = leader_exited(pid);
        tokio::pin!(exited);
        let deadline = tokio::time::sleep(request.timeout);
        tokio::pin!(deadline);
        let mut transferred = None;
        let mut timed_out = false;
        let mut cancelled = false;
        loop {
            tokio::select! {
                result=&mut exchange,if transferred.is_none()=>transferred=Some(result),
                result=&mut exited=>{result?;break;},
                _=&mut deadline=>{timed_out=true;break;},
                _=cancel.changed()=>{cancelled=true;break;},
                _=stopped.changed()=>{cancelled=true;break;},
            }
        }
        group.kill();
        let status = tokio::time::timeout(Duration::from_secs(3), child.wait())
            .await
            .map_err(|_| Error::Host("native fixture command did not join".into()))??;
        let (written, out, err) = match transferred {
            Some(result) => result,
            None => tokio::time::timeout(Duration::from_secs(3), &mut exchange)
                .await
                .map_err(|_| Error::Host("native fixture command pipes did not join".into()))?,
        };
        written?;
        let (stdout, out_dropped) = out?;
        let (stderr, err_dropped) = err?;
        Ok(Output {
            stdout,
            stderr,
            status: if cancelled || timed_out {
                None
            } else {
                status.code()
            },
            timed_out,
            cancelled,
            dropped: out_dropped + err_dropped,
            group_started: true,
            cleanup_confirmed: true,
        })
    }
}
struct ActiveExecution {
    active: Arc<AtomicUsize>,
    joined: Arc<Notify>,
}
impl Drop for ActiveExecution {
    fn drop(&mut self) {
        self.active.fetch_sub(1, Ordering::SeqCst);
        self.joined.notify_waiters();
    }
}
struct WorkerGroup(Option<rustix::process::Pid>);
impl WorkerGroup {
    fn kill(&mut self) {
        if let Some(pid) = self.0.take() {
            let _ = rustix::process::kill_process_group(pid, rustix::process::Signal::KILL);
        }
    }
}
impl Drop for WorkerGroup {
    fn drop(&mut self) {
        self.kill();
    }
}
async fn leader_exited(pid: rustix::process::Pid) -> std::io::Result<()> {
    use rustix::process::{WaitId, WaitIdOptions, waitid};
    loop {
        match waitid(
            WaitId::Pid(pid),
            WaitIdOptions::EXITED | WaitIdOptions::NOHANG | WaitIdOptions::NOWAIT,
        ) {
            Ok(Some(_)) => return Ok(()),
            Ok(None) => {}
            Err(rustix::io::Errno::INTR) => continue,
            Err(error) => return Err(error.into()),
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
}
async fn read_bounded(mut pipe: impl AsyncRead + Unpin) -> std::io::Result<(Vec<u8>, usize)> {
    let mut kept = Vec::new();
    let mut dropped = 0;
    let mut chunk = [0; 8192];
    loop {
        let count = pipe.read(&mut chunk).await?;
        if count == 0 {
            break;
        }
        let take = count.min((4 * 1024 * 1024usize).saturating_sub(kept.len()));
        kept.extend_from_slice(&chunk[..take]);
        dropped += count - take;
    }
    Ok((kept, dropped))
}

pub(super) struct NativeFixture {
    pub(super) url: String,
    pub(super) state: Arc<NativeState>,
    stop: oneshot::Sender<()>,
    join: JoinHandle<()>,
}
impl NativeFixture {
    async fn start(root: PathBuf, pool: deadpool_postgres::Pool, uid: i32, hold: bool) -> Self {
        std::fs::create_dir_all(root.join("workers")).unwrap();
        let state = Arc::new(NativeState {
            root,
            pool,
            uid,
            records: Mutex::new(HashMap::new()),
            events: Mutex::new(Vec::new()),
            cancel_after_create: Mutex::new(None),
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
            .expect("model fixture joined")
            .unwrap();
    }
}
async fn external(State(state): State<Arc<NativeState>>, request: Request) -> Response {
    if request.uri().path() == "/v1/chat/completions"
        && request.method() == axum::http::Method::POST
    {
        let bytes = to_bytes(request.into_body(), 2 * 1024 * 1024)
            .await
            .unwrap();
        return model_reply(state, serde_json::from_slice(&bytes).unwrap()).await;
    }
    StatusCode::NOT_FOUND.into_response()
}

async fn model_reply(s: Arc<NativeState>, body: Value) -> Response {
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
    pub(super) native: NativeFixture,
    pub(super) run: Uuid,
    pub(super) attempts: Vec<Attempt>,
    pub(super) canonical: PathBuf,
    pub(super) base: String,
    pub(super) checks: PathBuf,
    pub(super) who: Principal,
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
        let root = w.sshd.dir.0.join("heartbox-driver");
        std::fs::create_dir_all(&root).unwrap();
        let native =
            NativeFixture::start(root.clone(), w.h.db.pool.clone(), uid, hold_models).await;
        let runtime = Arc::new(
            FleetRuntime::new(
                w.h.db.pool.clone(),
                FleetConfig {
                    heartbox: HeartboxConfig {
                        image: "heartbox-worker".into(),
                        vcpus: 1,
                        mem_mib: 256,
                        disk_gib: None,
                        region: None,
                    },
                    projects: vec![FleetProject {
                        machine,
                        repository: canonical.display().to_string(),
                        seed_head: base.clone(),
                        artifact_root: root.join("artifacts").display().to_string(),
                    }],
                    lease_secs: 300,
                    tick_secs: 1,
                    max_workers: 2,
                },
            )
            .unwrap(),
        );
        let host: Arc<dyn HeartboxHost> = native.state.clone();
        runtime.client.attach(Arc::downgrade(&host)).unwrap();
        let mut chat = model("chat", &w.chat);
        chat.base_url = format!("{}/v1", native.url);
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
            via: hearth_control::principal::Via::Internal,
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
            native,
            run,
            attempts,
            canonical,
            base,
            checks,
            who,
        }
    }
    /// Drive one admitted attempt to its landing park. Review is required by
    /// default, so the production driver must stop there and report success.
    pub(super) async fn park(&self, attempt: &Attempt) {
        let (signal, cancel) = watch::channel(false);
        tokio::time::timeout(
            Duration::from_secs(90),
            self.runtime
                .execute_attempt(self.threads.clone(), attempt.clone(), cancel),
        )
        .await
        .expect("production driver reaches the landing park")
        .expect("parking for review is not a failure");
        drop(signal);
        self.assert_parked(attempt).await;
    }
    /// A received proposal waits for a person: nothing published, nothing landed.
    pub(super) async fn assert_parked(&self, attempt: &Attempt) {
        let c = self.w.h.db.connect().await;
        let r = c.query_one("SELECT a.state,(SELECT count(*) FROM fleet_integrations g WHERE g.attempt_id=a.id) FROM fleet_attempts a WHERE a.id=$1",&[&attempt.id]).await.unwrap();
        assert_eq!(
            r.get::<_, String>(0),
            "awaiting_review",
            "a received proposal must wait for a person before it lands"
        );
        assert_eq!(
            r.get::<_, i64>(1),
            0,
            "a parked proposal has no integration"
        );
    }
    /// Approve a parked proposal as the person who started the run, then claim
    /// it as the supervisor does; `execute_attempt` on the result lands it.
    pub(super) async fn approve(&self, parked: &Attempt) -> Attempt {
        self.runtime
            .store
            .decide_review(&self.who, parked.id, true, Some("fixture review"))
            .await
            .unwrap();
        let claimed = self
            .runtime
            .store
            .claim_reviewed(self.run, 300)
            .await
            .unwrap()
            .expect("an approved park is claimable");
        assert_eq!(claimed.id, parked.id);
        claimed
    }
    pub(super) async fn open_tasks(&self) -> i64 {
        self.w.h.db.connect().await.query_one("SELECT count(*) FROM machine_tasks t JOIN fleet_items i ON i.task_id=t.id WHERE i.run_id=$1 AND t.status='open'",&[&self.run]).await.unwrap().get(0)
    }
    pub(super) async fn close(self) {
        self.native.state.release_models();
        self.threads.crash_for_tests().await;
        self.w.h.app.threads.crash_for_tests().await;
        self.native.close().await;
    }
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
