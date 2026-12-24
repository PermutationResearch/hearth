//! Standalone runtime ownership with real PostgreSQL and native FakeSys lifecycle.
//! Guest execution is the external fixture seam; these are not VM qualification.
use crate::common;
#[path = "fixtures/heartbox_frontdoors.rs"]
mod frontdoors;
#[path = "fixtures/heartbox_guest.rs"]
mod guest;
#[path = "fixtures/heartbox_runtime_supervision.rs"]
mod supervision;

use std::collections::VecDeque;
use std::ops::AsyncFnOnce;
use std::panic::AssertUnwindSafe;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::http::StatusCode;
use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use common::FakeRpc;
use common::harness::Harness;
use common::idp::FakeIdp;
use futures_util::FutureExt;
use hearth_control::fleet::heartbox::{HeartboxCreate, HeartboxExecution, HeartboxHost};
use hearth_control::heartbox::{
    Command, CommandKind, HeartboxStore, Heartboxes, NewSession, OperationRequest, Session,
    Settings,
};
use hearth_control::http::App;
use hearth_control::principal::Principal;
use hearth_control::registry::Machine;
use hearth_control::sshexec::Output;
use hearth_control::{Error, Result};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use tokio::sync::{oneshot, watch};
use uuid::Uuid;

const WAIT: Duration = Duration::from_secs(10);

enum Execution {
    Return(Output),
    Held {
        entered: oneshot::Sender<()>,
        release: oneshot::Receiver<Output>,
        joined: oneshot::Sender<()>,
        lock_row: bool,
    },
}

struct Held {
    entered: oneshot::Receiver<()>,
    release: oneshot::Sender<Output>,
    joined: oneshot::Receiver<()>,
}

struct NativeFixture {
    app: Arc<App<FakeRpc, FakeIdp>>,
    store: HeartboxStore,
    executions: Mutex<VecDeque<Execution>>,
    stop_gate: Mutex<Option<(oneshot::Sender<()>, oneshot::Receiver<()>)>>,
}
impl NativeFixture {
    fn hold_stop(&self) -> (oneshot::Receiver<()>, oneshot::Sender<()>) {
        let (entered, waiting) = oneshot::channel();
        let (release, ready) = oneshot::channel();
        *self.stop_gate.lock().unwrap() = Some((entered, ready));
        (waiting, release)
    }
    fn returns(&self, output: Output) {
        self.executions
            .lock()
            .unwrap()
            .push_back(Execution::Return(output));
    }
    fn hold(&self) -> Held {
        let (entered, entry) = oneshot::channel();
        let (release, result) = oneshot::channel();
        let (joined, completion) = oneshot::channel();
        self.executions.lock().unwrap().push_back(Execution::Held {
            entered,
            release: result,
            joined,
            lock_row: false,
        });
        Held {
            entered: entry,
            release,
            joined: completion,
        }
    }
}

#[async_trait::async_trait]
impl HeartboxHost for NativeFixture {
    async fn create(&self, request: HeartboxCreate) -> Result<Machine> {
        self.app.create(request).await
    }
    async fn observe(&self, user: Uuid, team: &str, id: Uuid) -> Result<Option<Machine>> {
        self.app.observe(user, team, id).await
    }
    async fn start(&self, user: Uuid, team: &str, id: Uuid) -> Result<Machine> {
        self.app.start(user, team, id).await
    }
    async fn stop(&self, user: Uuid, team: &str, id: Uuid) -> Result<Machine> {
        let gate = { self.stop_gate.lock().unwrap().take() };
        if let Some((entered, release)) = gate {
            let _ = entered.send(());
            release
                .await
                .map_err(|_| Error::Host("fixture stop release was abandoned".into()))?;
        }
        self.app.stop(user, team, id).await
    }
    async fn destroy(&self, user: Uuid, team: &str, id: Uuid) -> Result<()> {
        self.app.destroy(user, team, id).await
    }
    async fn execute(
        &self,
        request: HeartboxExecution,
        cancel: &mut watch::Receiver<bool>,
    ) -> Result<Output> {
        let session = self
            .store
            .session_binding(request.resource)
            .await?
            .ok_or_else(|| Error::Host("fixture execution has no admitted session".into()))?;
        let operation = session
            .active_command
            .ok_or_else(|| Error::Host("fixture execution has no active command".into()))?;
        let command = self.store.command_record(session.id, operation).await?;
        if command.kind == CommandKind::Initialize {
            return Ok(output(
                json!({"ready":true,"seed_head":session.seed_head})
                    .to_string()
                    .into_bytes(),
                Vec::new(),
                0,
            ));
        }
        let execution = { self.executions.lock().unwrap().pop_front() }
            .ok_or_else(|| Error::Host("unexpected additional guest execution".into()))?;
        match execution {
            Execution::Return(output) => Ok(output),
            Execution::Held {
                entered,
                release,
                joined,
                lock_row,
            } => {
                let mut connection = self.store.pool.get().await?;
                let transaction = if lock_row {
                    Some(connection.transaction().await?)
                } else {
                    None
                };
                if let Some(transaction) = &transaction {
                    transaction
                        .query_one(
                            "SELECT id FROM heartbox_sessions WHERE id=$1 FOR UPDATE",
                            &[&session.id],
                        )
                        .await?;
                }
                let _ = entered.send(());
                let result = tokio::select! {
                    _ = cancel.wait_for(|flag| *flag) => Output {
                        stdout: b"partial\0stdout".to_vec(), stderr: vec![0xff],
                        cancelled: true, group_started: true, cleanup_confirmed: true,
                        ..Output::default()
                    },
                    output = release => output.map_err(|_| Error::Host("fixture release was abandoned".into()))?,
                };
                if let Some(transaction) = transaction {
                    transaction.commit().await?;
                }
                let _ = joined.send(());
                Ok(result)
            }
        }
    }
}

struct Fixture {
    h: Harness,
    runtime: Arc<Heartboxes>,
    host: Arc<NativeFixture>,
    who: Principal,
    admin: String,
    token: String,
    bob: String,
}
impl Fixture {
    async fn new() -> Self {
        let h = Harness::with_heartboxes(settings()).await;
        let admin = h.login("root-admin").await;
        let alice = h.login("alice").await;
        let bob = h.login("bob").await;
        for (path, body, token) in [
            (
                "/api/v1/teams",
                json!({"slug":"hb-runtime","name":"Heartbox runtime"}),
                admin.as_str(),
            ),
            (
                "/api/v1/teams/hb-runtime/members",
                json!({"email":"alice@example.test","role":"member"}),
                admin.as_str(),
            ),
            (
                "/api/v1/teams/hb-runtime/members",
                json!({"email":"bob@example.test","role":"member"}),
                admin.as_str(),
            ),
        ] {
            let (status, result, _) = h.call("POST", path, Some(token), Some(body)).await;
            assert!(status.is_success(), "fixture {path}: {status} {result}");
        }
        let user =
            h.db.connect()
                .await
                .query_one("SELECT id FROM users WHERE oidc_subject='alice'", &[])
                .await
                .unwrap()
                .get(0);
        let runtime = h.app.control.heartboxes().unwrap().clone();
        let host = Arc::new(NativeFixture {
            app: h.app.clone(),
            store: runtime.store.clone(),
            executions: Mutex::new(VecDeque::new()),
            stop_gate: Mutex::new(None),
        });
        let boundary: Arc<dyn HeartboxHost> = host.clone();
        runtime.attach(Arc::downgrade(&boundary)).unwrap();
        Self {
            h,
            runtime,
            host,
            who: Principal::User {
                id: user,
                instance_admin: false,
                via: hearth_control::principal::Via::Internal,
            },
            admin,
            token: alice,
            bob,
        }
    }
    fn request() -> NewSession {
        NewSession {
            id: Uuid::new_v4(),
            team: "hb-runtime".into(),
            seed_head: "a".repeat(40),
            bundle: b"fixture guest execution receives this admitted bundle".to_vec(),
        }
    }
    async fn ready(&self) -> Session {
        let session = self
            .runtime
            .create(&self.who, Self::request())
            .await
            .unwrap();
        wait_session(&self.runtime, &self.who, session.id, "ready").await
    }
    async fn close(self) {
        self.runtime.shutdown().await.unwrap();
        drop(self.runtime);
        drop(self.host);
        let Harness {
            db,
            keys,
            app,
            router,
            ..
        } = self.h;
        drop(router);
        drop(app);
        drop(keys);
        db.drop_db().await;
    }
}

fn settings() -> Settings {
    Settings {
        image: "ubuntu".into(),
        vcpus: 1,
        mem_mib: 128,
        disk_gib: None,
        region: None,
        max_sessions: 4,
        max_timeout_secs: 60,
        projects: Vec::new(),
    }
}

fn operation(kind: CommandKind) -> OperationRequest {
    OperationRequest {
        id: Uuid::new_v4(),
        kind,
        payload: json!({"argv":["fixture-command"]}),
        timeout_secs: 30,
    }
}

fn output(stdout: Vec<u8>, stderr: Vec<u8>, status: i32) -> Output {
    Output {
        stdout,
        stderr,
        status: Some(status),
        group_started: true,
        cleanup_confirmed: true,
        ..Output::default()
    }
}

async fn with_fixture(scenario: impl AsyncFnOnce(&Fixture)) {
    let fixture = Fixture::new().await;
    let result = AssertUnwindSafe(scenario(&fixture)).catch_unwind().await;
    fixture.close().await;
    if let Err(panic) = result {
        std::panic::resume_unwind(panic);
    }
}

async fn wait_session(runtime: &Heartboxes, who: &Principal, id: Uuid, state: &str) -> Session {
    tokio::time::timeout(WAIT, async {
        loop {
            let result = runtime.store.get(who, id).await.unwrap();
            if result.state == state {
                return result;
            }
            assert!(
                result.state != "uncertain" || state == "uncertain",
                "session became uncertain: {:?}",
                result.error
            );
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("session did not reach expected state")
}

async fn wait_command(runtime: &Heartboxes, who: &Principal, id: Uuid, command: Uuid) -> Command {
    tokio::time::timeout(WAIT, async {
        loop {
            let result = runtime.store.command(who, id, command).await.unwrap();
            if matches!(result.state.as_str(), "completed" | "uncertain") {
                return result;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("command did not settle")
}

#[tokio::test]
async fn admitted_command_outlives_the_call_and_preserves_nonzero_binary_output() {
    with_fixture(async |f| {
        let session = f.ready().await;
        let held = f.host.hold();
        let request = operation(CommandKind::Exec);
        let admitted = f
            .runtime
            .submit(&f.who, session.id, request.clone())
            .await
            .unwrap();
        assert_eq!(admitted.id, request.id);
        drop(admitted);
        tokio::time::timeout(WAIT, held.entered)
            .await
            .unwrap()
            .unwrap();
        let repeated = f
            .runtime
            .submit(&f.who, session.id, request.clone())
            .await
            .unwrap();
        assert_eq!(
            repeated.id, request.id,
            "retry names the same admitted operation"
        );
        let stdout = vec![0, 0xff, b'X'];
        let stderr = vec![b'E', 0];
        held.release
            .send(output(stdout.clone(), stderr.clone(), 23))
            .unwrap();
        tokio::time::timeout(WAIT, held.joined)
            .await
            .unwrap()
            .unwrap();
        let done = wait_command(&f.runtime, &f.who, session.id, request.id).await;
        assert_eq!(done.state, "completed");
        assert_eq!(done.exit_code, Some(23));
        assert_eq!(STANDARD.decode(done.stdout_base64).unwrap(), stdout);
        assert_eq!(STANDARD.decode(done.stderr_base64).unwrap(), stderr);
        let chunk = f
            .runtime
            .store
            .output_chunk(&f.who, session.id, request.id, "stdout", 1, 2)
            .await
            .unwrap();
        assert_eq!(
            STANDARD
                .decode(chunk["data_base64"].as_str().unwrap())
                .unwrap(),
            vec![0xff, b'X']
        );
        f.runtime.destroy(&f.who, session.id, true).await.unwrap();
        wait_session(&f.runtime, &f.who, session.id, "destroyed").await;
    })
    .await;
}

#[tokio::test]
async fn one_active_operation_cancels_and_joins_without_losing_cleanup_evidence() {
    with_fixture(async |f| {
        let session = f.ready().await;
        let held = f.host.hold();
        let request = operation(CommandKind::Exec);
        f.runtime
            .submit(&f.who, session.id, request.clone())
            .await
            .unwrap();
        tokio::time::timeout(WAIT, held.entered)
            .await
            .unwrap()
            .unwrap();
        assert!(
            f.runtime
                .submit(&f.who, session.id, operation(CommandKind::Exec))
                .await
                .is_err(),
            "a second command cannot run concurrently"
        );
        f.runtime
            .cancel(&f.who, session.id, request.id)
            .await
            .unwrap();
        tokio::time::timeout(WAIT, held.joined)
            .await
            .unwrap()
            .unwrap();
        let done = wait_command(&f.runtime, &f.who, session.id, request.id).await;
        assert_eq!(done.state, "uncertain");
        assert!(done.cancelled && done.group_started && done.cleanup_confirmed);
        assert_eq!(done.exit_code, None);
        assert_eq!(
            STANDARD.decode(done.stdout_base64).unwrap(),
            b"partial\0stdout"
        );
        assert_eq!(STANDARD.decode(done.stderr_base64).unwrap(), vec![0xff]);
        assert!(
            f.runtime.destroy(&f.who, session.id, false).await.is_err(),
            "uncollected work requires an explicit disposal decision"
        );
        f.runtime.destroy(&f.who, session.id, true).await.unwrap();
        wait_session(&f.runtime, &f.who, session.id, "destroyed").await;
        assert!(
            f.host
                .observe(session.owner_id, &session.team, session.id)
                .await
                .unwrap()
                .is_none()
        );
        drop(held.release);
    })
    .await;
}

#[tokio::test]
async fn transport_timeout_preserves_partial_output_and_requires_diagnostic_cleanup() {
    with_fixture(async |f| {
        let session = f.ready().await;
        f.host.returns(Output {
            stdout: b"before timeout".to_vec(),
            timed_out: true,
            group_started: true,
            cleanup_confirmed: true,
            ..Output::default()
        });
        let request = operation(CommandKind::Exec);
        f.runtime
            .submit(&f.who, session.id, request.clone())
            .await
            .unwrap();
        let done = wait_command(&f.runtime, &f.who, session.id, request.id).await;
        assert!(done.timed_out && done.group_started && done.cleanup_confirmed);
        assert_eq!(
            STANDARD.decode(done.stdout_base64).unwrap(),
            b"before timeout"
        );
        assert!(
            f.runtime
                .submit(&f.who, session.id, operation(CommandKind::Exec))
                .await
                .is_err()
        );
        f.runtime.destroy(&f.who, session.id, true).await.unwrap();
        wait_session(&f.runtime, &f.who, session.id, "destroyed").await;
    })
    .await;
}

#[tokio::test]
async fn revocation_stops_current_execution_but_retains_owned_cleanup() {
    with_fixture(async |f| {
        let session = f.ready().await;
        let held = f.host.hold();
        let request = operation(CommandKind::Exec);
        f.runtime
            .submit(&f.who, session.id, request.clone())
            .await
            .unwrap();
        tokio::time::timeout(WAIT, held.entered)
            .await
            .unwrap()
            .unwrap();
        let (status, body, _) =
            f.h.call(
                "DELETE",
                "/api/v1/teams/hb-runtime/members/alice@example.test",
                Some(&f.admin),
                None,
            )
            .await;
        assert!(status.is_success(), "revocation: {status} {body}");
        tokio::time::timeout(WAIT, held.joined)
            .await
            .unwrap()
            .unwrap();
        let done = wait_command(&f.runtime, &f.who, session.id, request.id).await;
        assert!(done.cancelled && done.cleanup_confirmed && done.group_started);
        assert!(
            f.runtime
                .submit(&f.who, session.id, operation(CommandKind::Exec))
                .await
                .is_err()
        );
        f.runtime.destroy(&f.who, session.id, true).await.unwrap();
        wait_session(&f.runtime, &f.who, session.id, "destroyed").await;
        drop(held.release);
    })
    .await;
}

#[tokio::test]
async fn collection_survives_exact_stop_and_deletion_of_its_disposable_machine() {
    with_fixture(async |f| {
        let session = f.ready().await;
        assert!(f.runtime.destroy(&f.who, session.id, false).await.is_err());
        let archive = b"fixture archive\0\xff";
        f.host.returns(output(json!({"archive_base64":STANDARD.encode(archive),"sha256":format!("{:x}",Sha256::digest(archive)),"manifest":[{"path":"result.bin","bytes":2}]}).to_string().into_bytes(), Vec::new(), 0));
        let request = operation(CommandKind::Collect);
        f.runtime.submit(&f.who, session.id, request.clone()).await.unwrap();
        let collected = wait_command(&f.runtime, &f.who, session.id, request.id).await;
        assert_eq!(collected.state, "completed");
        let artifact = collected.artifact_id.expect("successful collection has a durable artifact");
        f.runtime.destroy(&f.who, session.id, false).await.unwrap();
        let destroyed = wait_session(&f.runtime, &f.who, session.id, "destroyed").await;
        assert_eq!(destroyed.last_artifact, Some(artifact));
        assert!(f.host.observe(session.owner_id, &session.team, session.id).await.unwrap().is_none());
        let data = f.runtime.store.artifact_chunk(&f.who, session.id, artifact, 0, 1024).await.unwrap();
        assert_eq!(STANDARD.decode(data["data_base64"].as_str().unwrap()).unwrap(), archive);
    }).await;
}

#[tokio::test]
async fn shutdown_joins_admitted_work_and_refuses_new_dispatch() {
    with_fixture(async |f| {
        let session = f.ready().await;
        let idle = f.ready().await;
        let held = f.host.hold();
        let request = operation(CommandKind::Exec);
        f.runtime
            .submit(&f.who, session.id, request.clone())
            .await
            .unwrap();
        tokio::time::timeout(WAIT, held.entered)
            .await
            .unwrap()
            .unwrap();
        f.runtime.shutdown().await.unwrap();
        tokio::time::timeout(WAIT, held.joined)
            .await
            .unwrap()
            .unwrap();
        let done = wait_command(&f.runtime, &f.who, session.id, request.id).await;
        assert!(done.cancelled && done.cleanup_confirmed);
        let refused_create = Fixture::request();
        assert!(
            f.runtime
                .create(&f.who, refused_create.clone())
                .await
                .is_err()
        );
        assert!(
            matches!(
                f.runtime.store.get(&f.who, refused_create.id).await,
                Err(Error::NotFound(_))
            ),
            "shutdown must refuse before durable create admission"
        );
        let refused_command = operation(CommandKind::Exec);
        assert!(
            f.runtime
                .submit(&f.who, idle.id, refused_command.clone())
                .await
                .is_err()
        );
        assert!(
            matches!(
                f.runtime
                    .store
                    .command(&f.who, idle.id, refused_command.id)
                    .await,
                Err(Error::NotFound(_))
            ),
            "an otherwise-ready session cannot admit work after shutdown"
        );
        let restarted = Arc::new(Heartboxes::new(f.h.db.pool.clone(), settings()).unwrap());
        let boundary: Arc<dyn HeartboxHost> = f.host.clone();
        restarted.attach(Arc::downgrade(&boundary)).unwrap();
        restarted.destroy(&f.who, session.id, true).await.unwrap();
        wait_session(&restarted, &f.who, session.id, "destroyed").await;
        restarted.destroy(&f.who, idle.id, true).await.unwrap();
        wait_session(&restarted, &f.who, idle.id, "destroyed").await;
        restarted.shutdown().await.unwrap();
        drop(held.release);
    })
    .await;
}

#[tokio::test]
async fn reserved_create_intent_can_finish_admission_once_without_replaying_native_create() {
    with_fixture(async |f| {
        let request = Fixture::request();
        let (reserved, fresh) = f
            .runtime
            .store
            .reserve(&f.who, &request, &settings())
            .await
            .unwrap();
        assert!(fresh && reserved.active_command.is_none());
        assert!(
            f.host
                .observe(reserved.owner_id, &reserved.team, reserved.id)
                .await
                .unwrap()
                .is_none()
        );
        f.runtime.create(&f.who, request.clone()).await.unwrap();
        let ready = wait_session(&f.runtime, &f.who, reserved.id, "ready").await;
        let repeated = f.runtime.create(&f.who, request).await.unwrap();
        assert_eq!(repeated.id, ready.id);
        assert_eq!(repeated.state, "ready");
        let initialize = f
            .runtime
            .store
            .command(&f.who, ready.id, ready.id)
            .await
            .unwrap();
        assert_eq!(initialize.state, "completed");
        f.runtime.destroy(&f.who, ready.id, true).await.unwrap();
        wait_session(&f.runtime, &f.who, ready.id, "destroyed").await;
    })
    .await;
}

fn create_body(request: &NewSession) -> Value {
    json!({"id":request.id,"team":request.team,"seed_head":request.seed_head,"bundle_base64":STANDARD.encode(&request.bundle)})
}

async fn http_session(f: &Fixture, id: Uuid, expected: &str) -> Value {
    tokio::time::timeout(WAIT, async {
        loop {
            let (status, body, _) =
                f.h.call(
                    "GET",
                    &format!("/api/v1/heartboxes/{id}"),
                    Some(&f.token),
                    None,
                )
                .await;
            assert_eq!(status, StatusCode::OK, "{body}");
            if body["state"] == expected {
                return body;
            }
            assert!(
                body["state"] != "uncertain" || expected == "uncertain",
                "{body}"
            );
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("HTTP session did not settle")
}

async fn http_command(f: &Fixture, id: Uuid, operation: Uuid) -> Value {
    tokio::time::timeout(WAIT, async {
        loop {
            let (status, body, _) =
                f.h.call(
                    "GET",
                    &format!("/api/v1/heartboxes/{id}/commands/{operation}"),
                    Some(&f.token),
                    None,
                )
                .await;
            assert_eq!(status, StatusCode::OK, "{body}");
            if matches!(body["state"].as_str(), Some("completed" | "uncertain")) {
                return body;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("HTTP command did not settle")
}

#[tokio::test]
async fn real_http_front_door_runs_the_standalone_journey_and_preserves_artifacts() {
    with_fixture(async |f| {
        let request = Fixture::request();
        let id = request.id;
        let base = format!("/api/v1/heartboxes/{id}");
        let (status, body, _) = f.h.call("POST", "/api/v1/heartboxes", Some(&f.token), Some(create_body(&request))).await;
        assert_eq!(status, StatusCode::ACCEPTED, "{body}");
        assert_eq!(body["resource_id"], id.to_string());
        http_session(f, id, "ready").await;

        f.host.returns(output(vec![0,0xff], b"ordinary failure\n".to_vec(), 7));
        let exec = Uuid::new_v4();
        let (status, body, _) = f.h.call("POST", &format!("{base}/exec"), Some(&f.token), Some(json!({"id":exec,"argv":["false"],"timeout_secs":10}))).await;
        assert_eq!(status, StatusCode::ACCEPTED, "{body}");
        let done = http_command(f, id, exec).await;
        assert_eq!(done["exit_code"], 7);
        assert_eq!(done["state"], "completed");
        let (status, chunk, _) = f.h.call("GET", &format!("{base}/commands/{exec}/output?stream=stdout&offset=0&limit=2"), Some(&f.token), None).await;
        assert_eq!(status, StatusCode::OK, "{chunk}");
        assert_eq!(STANDARD.decode(chunk["data_base64"].as_str().unwrap()).unwrap(), vec![0,0xff]);

        let bytes = vec![0xff,0,1];
        let write = Uuid::new_v4();
        f.host.returns(output(json!({"path":"result.bin","bytes":bytes.len()}).to_string().into_bytes(), Vec::new(), 0));
        let (status, body, _) = f.h.call("POST", &format!("{base}/write"), Some(&f.token), Some(json!({"id":write,"path":"result.bin","content_base64":STANDARD.encode(&bytes)}))).await;
        assert_eq!(status, StatusCode::ACCEPTED, "{body}");
        assert_eq!(http_command(f,id,write).await["state"], "completed");

        let read = Uuid::new_v4();
        f.host.returns(output(json!({"path":"result.bin","bytes":bytes.len(),"content_base64":STANDARD.encode(&bytes)}).to_string().into_bytes(), Vec::new(), 0));
        let (status, body, _) = f.h.call("POST", &format!("{base}/read"), Some(&f.token), Some(json!({"id":read,"path":"result.bin"}))).await;
        assert_eq!(status, StatusCode::ACCEPTED, "{body}");
        let done = http_command(f,id,read).await;
        let result:Value = serde_json::from_slice(&STANDARD.decode(done["stdout_base64"].as_str().unwrap()).unwrap()).unwrap();
        assert_eq!(STANDARD.decode(result["content_base64"].as_str().unwrap()).unwrap(), bytes);

        let diff = Uuid::new_v4();
        f.host.returns(output(b"result.bin\n".to_vec(), Vec::new(), 0));
        let (status, body, _) = f.h.call("POST", &format!("{base}/diff"), Some(&f.token), Some(json!({"id":diff}))).await;
        assert_eq!(status, StatusCode::ACCEPTED, "{body}");
        let done = http_command(f,id,diff).await;
        assert_eq!(STANDARD.decode(done["stdout_base64"].as_str().unwrap()).unwrap(), b"result.bin\n");

        let archive = b"durable fixture archive\0\xff";
        f.host.returns(output(json!({"archive_base64":STANDARD.encode(archive),"sha256":format!("{:x}",Sha256::digest(archive)),"manifest":[{"path":"result.bin","bytes":3}]}).to_string().into_bytes(), Vec::new(), 0));
        let collect = Uuid::new_v4();
        let (status, body, _) = f.h.call("POST", &format!("{base}/collect"), Some(&f.token), Some(json!({"id":collect}))).await;
        assert_eq!(status, StatusCode::ACCEPTED, "{body}");
        let artifact = http_command(f,id,collect).await["artifact_id"].as_str().unwrap().to_owned();
        let (status, list, _) = f.h.call("GET", "/api/v1/heartboxes", Some(&f.token), None).await;
        assert_eq!(status, StatusCode::OK, "{list}");
        assert!(list.as_array().unwrap().iter().any(|s|s["id"]==id.to_string()));
        let (status, body, _) = f.h.call("POST", &format!("{base}/destroy"), Some(&f.token), Some(json!({}))).await;
        assert_eq!(status, StatusCode::ACCEPTED, "{body}");
        http_session(f,id,"destroyed").await;
        let (status, data, _) = f.h.call("GET", &format!("{base}/artifacts/{artifact}/content?offset=0&limit=1024"), Some(&f.token), None).await;
        assert_eq!(status, StatusCode::OK, "{data}");
        assert_eq!(STANDARD.decode(data["data_base64"].as_str().unwrap()).unwrap(), archive);
    }).await;
}

#[tokio::test]
async fn heartbox_http_refuses_anonymous_foreign_owner_and_cookie_csrf_requests() {
    with_fixture(async |f| {
        let request = Fixture::request();
        let (status, _, _) =
            f.h.call(
                "POST",
                "/api/v1/heartboxes",
                None,
                Some(create_body(&request)),
            )
            .await;
        assert_eq!(status, StatusCode::UNAUTHORIZED);
        let (token, _, _) = f.h.web_login("alice", "/").await;
        let cookie = format!("hearth_session={token}");
        for origin in ["http://evil.test", "http://control.test"] {
            let (status, _, _) =
                f.h.send(
                    "POST",
                    "/api/v1/heartboxes",
                    &[("cookie", &cookie), ("origin", origin)],
                    Some(create_body(&request)),
                )
                .await;
            assert_eq!(
                status,
                StatusCode::FORBIDDEN,
                "cookie mutations require matching origin and CSRF"
            );
        }
        let session = f.ready().await;
        let base = format!("/api/v1/heartboxes/{}", session.id);
        for (method, path, body) in [
            ("GET", base.clone(), None),
            (
                "POST",
                format!("{base}/read"),
                Some(json!({"id":Uuid::new_v4(),"path":"main.txt"})),
            ),
            (
                "POST",
                format!("{base}/destroy"),
                Some(json!({"discard_uncollected_changes":true})),
            ),
        ] {
            let (status, body, _) = f.h.call(method, &path, Some(&f.bob), body).await;
            assert_eq!(status, StatusCode::FORBIDDEN, "{body}");
        }
        assert_eq!(
            http_session(f, session.id, "ready").await["id"],
            session.id.to_string()
        );
        f.runtime.destroy(&f.who, session.id, true).await.unwrap();
        wait_session(&f.runtime, &f.who, session.id, "destroyed").await;
    })
    .await;
}

async fn ordinary_routes_are_fenced(f: &Fixture, session: &Session) {
    let machine = format!("hb-{}", session.id.simple());
    let base = format!("/api/v1/teams/hb-runtime/machines/{machine}");
    for (method, path) in [("POST", format!("{base}/start")), ("DELETE", base)] {
        let (status, body, _) = f.h.call(method, &path, Some(&f.token), None).await;
        if method == "DELETE" {
            assert!(
                matches!(status, StatusCode::CONFLICT | StatusCode::BAD_GATEWAY),
                "deletion must be refused by the session or native running-resource gate: {path}: {body}"
            );
        } else {
            assert_eq!(status, StatusCode::CONFLICT, "{path}: {body}");
        }
    }
    // This is the public Control seam invoked after the WebSocket extractor;
    // a plain Router::oneshot request cannot construct Hyper's upgrade object.
    assert!(
        f.h.app
            .control
            .open_tunnel(&f.who, "hb-runtime", &machine)
            .await
            .is_err(),
        "ordinary tunnels cannot revive disposable authority"
    );
}

#[tokio::test]
async fn ordinary_machine_routes_cannot_revive_uncertain_or_destroying_sessions() {
    with_fixture(async |f| {
        let session = f.ready().await;
        f.host.returns(Output {
            timed_out: true,
            group_started: true,
            cleanup_confirmed: true,
            ..Output::default()
        });
        let request = operation(CommandKind::Exec);
        f.runtime
            .submit(&f.who, session.id, request.clone())
            .await
            .unwrap();
        wait_command(&f.runtime, &f.who, session.id, request.id).await;
        ordinary_routes_are_fenced(f, &session).await;
        let (entered, release) = f.host.hold_stop();
        f.runtime.destroy(&f.who, session.id, true).await.unwrap();
        tokio::time::timeout(WAIT, entered).await.unwrap().unwrap();
        assert_eq!(
            f.runtime.store.get(&f.who, session.id).await.unwrap().state,
            "destroying"
        );
        ordinary_routes_are_fenced(f, &session).await;
        release.send(()).unwrap();
        wait_session(&f.runtime, &f.who, session.id, "destroyed").await;
    })
    .await;
}

#[tokio::test]
async fn failed_collection_keeps_its_observed_exit_and_diagnostic_bytes() {
    with_fixture(async |f| {
        let session = f.ready().await;
        f.host.returns(output(
            b"partial collection\0".to_vec(),
            b"archive too large\n".to_vec(),
            37,
        ));
        let request = operation(CommandKind::Collect);
        f.runtime
            .submit(&f.who, session.id, request.clone())
            .await
            .unwrap();
        let done = wait_command(&f.runtime, &f.who, session.id, request.id).await;
        assert_eq!(done.state, "uncertain");
        assert_eq!(done.exit_code, Some(37));
        assert!(done.group_started && done.cleanup_confirmed);
        assert_eq!(
            STANDARD.decode(done.stdout_base64).unwrap(),
            b"partial collection\0"
        );
        assert_eq!(
            STANDARD.decode(done.stderr_base64).unwrap(),
            b"archive too large\n"
        );
        assert!(done.artifact_id.is_none());
        assert!(f.runtime.destroy(&f.who, session.id, false).await.is_err());
        f.runtime.destroy(&f.who, session.id, true).await.unwrap();
        wait_session(&f.runtime, &f.who, session.id, "destroyed").await;
    })
    .await;
}

#[tokio::test]
async fn configured_http_deadline_retry_preserves_the_admitted_operation() {
    with_fixture(async |f| {
        let session = f.ready().await;
        let request = OperationRequest {
            id: Uuid::new_v4(),
            kind: CommandKind::Read,
            payload: json!({"path":"main.txt"}),
            timeout_secs: 30,
        };
        f.host
            .returns(output(b"original read result".to_vec(), Vec::new(), 0));
        f.runtime
            .submit(&f.who, session.id, request.clone())
            .await
            .unwrap();
        let original = wait_command(&f.runtime, &f.who, session.id, request.id).await;
        assert_eq!(original.state, "completed");
        let (status, body, _) =
            f.h.call(
                "POST",
                &format!("/api/v1/heartboxes/{}/read", session.id),
                Some(&f.token),
                Some(json!({"id":request.id,"path":"main.txt"})),
            )
            .await;
        assert_eq!(status, StatusCode::ACCEPTED, "{body}");
        assert_eq!(body["timeout_secs"], 30);
        assert_eq!(body["state"], "completed");
        assert_eq!(body["stdout_base64"], original.stdout_base64);
        f.runtime.destroy(&f.who, session.id, true).await.unwrap();
        wait_session(&f.runtime, &f.who, session.id, "destroyed").await;
    })
    .await;
}
