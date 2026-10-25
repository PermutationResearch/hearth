//! AgentBox is an external lifecycle service, exercised through real HTTP.
use axum::{Router, extract::State, http::StatusCode, response::IntoResponse, routing::any};
use hearth_control::fleet::agentbox::{AgentBoxClient, AgentBoxConfig, Ownership};
use serde_json::{Value, json};
use std::sync::{Arc, Mutex};
use tokio::sync::oneshot;
use uuid::Uuid;

type Seen = Arc<Mutex<Vec<(String, String, Value)>>>;
struct Server {
    url: String,
    seen: Seen,
    stop: oneshot::Sender<()>,
    join: tokio::task::JoinHandle<()>,
}
impl Server {
    async fn start(status: StatusCode, body: Value) -> Self {
        let seen = Arc::new(Mutex::new(Vec::new()));
        let app = Router::new()
            .fallback(any(handler))
            .with_state((seen.clone(), status, body));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}/api/v1/", listener.local_addr().unwrap());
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
            url,
            seen,
            stop,
            join,
        }
    }
    fn client(&self) -> AgentBoxClient {
        AgentBoxClient::with_token(
            AgentBoxConfig {
                base_url: self.url.clone(),
                token_file: "/unused".into(),
                pinned_version: "0.33.0".into(),
                provider: "docker".into(),
                allow_loopback_http: true,
                request_timeout_secs: 2,
            },
            "secret-fixture-token".into(),
        )
        .unwrap()
    }
    async fn close(self) {
        let _ = self.stop.send(());
        self.join.await.unwrap();
    }
}
async fn handler(
    State((seen, status, body)): State<(Seen, StatusCode, Value)>,
    request: axum::extract::Request,
) -> impl IntoResponse {
    let method = request.method().to_string();
    let path = request.uri().to_string();
    assert_eq!(
        request.headers()["authorization"],
        "Bearer secret-fixture-token"
    );
    let bytes = axum::body::to_bytes(request.into_body(), 64 * 1024)
        .await
        .unwrap();
    let parsed = if bytes.is_empty() {
        Value::Null
    } else {
        serde_json::from_slice(&bytes).unwrap()
    };
    seen.lock().unwrap().push((method, path.clone(), parsed));
    if path == "/api/v1/system" && body.get("build").is_none() {
        return (
            StatusCode::OK,
            axum::Json(json!({"build":{"version":"0.33.0"}})),
        );
    }
    (status, axum::Json(body))
}
fn owner() -> Ownership {
    Ownership {
        attempt: Uuid::from_u128(42),
        epoch: 3,
    }
}
#[tokio::test]
async fn creates_an_agentless_worker_at_an_immutable_base_without_carrying_credentials() {
    let server = Server::start(StatusCode::ACCEPTED, json!({"jobId":"create-1"})).await;
    let job = server
        .client()
        .create("project-a", owner(), &"a".repeat(40))
        .await
        .unwrap();
    assert_eq!(job.job_id, "create-1");
    let seen = server.seen.lock().unwrap().clone();
    let posts: Vec<_> = seen.iter().filter(|r| r.0 == "POST").collect();
    assert_eq!(posts.len(), 1);
    assert_eq!(posts[0].1, "/api/v1/boxes");
    let body = &posts[0].2;
    assert_eq!(body["agent"], "none");
    assert_eq!(body["name"], owner().name());
    assert_eq!(body["fromBranch"], "a".repeat(40));
    assert_eq!(body["setupWizard"], false);
    assert_eq!(body["opts"]["carrySkip"], true);
    assert_eq!(body["opts"]["borrowCredentials"], json!([]));
    assert_eq!(body["opts"]["envFiles"], json!([]));
    assert_eq!(body["opts"]["persistent"], false);
    server.close().await;
}
#[tokio::test]
async fn an_ambiguous_create_is_not_retried_and_does_not_expose_the_bearer() {
    let server = Server::start(
        StatusCode::BAD_GATEWAY,
        json!({"error":{"message":"secret-fixture-token"}}),
    )
    .await;
    let message = server
        .client()
        .create("project-a", owner(), &"a".repeat(40))
        .await
        .unwrap_err()
        .to_string();
    assert!(message.contains("uncertain"), "{message}");
    assert!(!message.contains("secret-fixture-token"), "{message}");
    assert_eq!(
        server
            .seen
            .lock()
            .unwrap()
            .iter()
            .filter(|r| r.0 == "POST")
            .count(),
        1
    );
    server.close().await;
}
#[tokio::test]
async fn creation_reconciliation_refuses_a_resource_with_the_wrong_project() {
    let server = Server::start(StatusCode::OK, json!({"boxes":[{"id":"box-1","name":owner().name(),"projectId":"someone-else","provider":"docker","state":"running","status":"running"}]})).await;
    assert!(
        server
            .client()
            .reconcile("project-a", owner())
            .await
            .is_err()
    );
    server.close().await;
}
#[tokio::test]
async fn stale_attempt_cannot_destroy_a_different_owned_worker() {
    let server = Server::start(StatusCode::OK, json!({"id":"box-1","name":Ownership {epoch:4,..owner()}.name(),"projectId":"project-a","provider":"docker","state":"running","status":"running"})).await;
    assert!(
        server
            .client()
            .destroy_owned("project-a", owner(), "box-1")
            .await
            .is_err()
    );
    assert_eq!(
        server.seen.lock().unwrap().len(),
        1,
        "only an ownership inspection may occur"
    );
    server.close().await;
}
#[tokio::test]
async fn job_status_is_polled_without_implicitly_retrying_creation() {
    let server = Server::start(
        StatusCode::OK,
        json!({"id":"create-1","status":"done","boxId":"box-1"}),
    )
    .await;
    let job = server.client().job("create-1").await.unwrap();
    assert_eq!(job.status, "done");
    assert_eq!(job.box_id.as_deref(), Some("box-1"));
    assert_eq!(server.seen.lock().unwrap()[0].0, "GET");
    server.close().await;
}
#[test]
fn refuses_plaintext_remote_hubs() {
    let config = AgentBoxConfig {
        base_url: "http://example.com/api/v1/".into(),
        token_file: "/unused".into(),
        pinned_version: "0.33.0".into(),
        provider: "docker".into(),
        allow_loopback_http: true,
        request_timeout_secs: 2,
    };
    assert!(AgentBoxClient::with_token(config, "fixture".into()).is_err());
    assert!(
        Ownership {
            attempt: Uuid::nil(),
            epoch: 0
        }
        .validate()
        .is_err()
    );
}

#[tokio::test]
async fn version_mismatch_refuses_provisioning_before_any_post() {
    let server = Server::start(StatusCode::OK, json!({"build":{"version":"0.34.0"}})).await;
    let result = server
        .client()
        .create("project-a", owner(), &"a".repeat(40))
        .await;
    assert!(matches!(result, Err(hearth_control::Error::Conflict(_))));
    assert!(server.seen.lock().unwrap().iter().all(|r| r.0 == "GET"));
    server.close().await;
}

#[tokio::test]
async fn mutable_base_is_refused_without_contacting_the_hub() {
    let server = Server::start(StatusCode::ACCEPTED, json!({"jobId":"create-1"})).await;
    assert!(
        server
            .client()
            .create("project-a", owner(), "main")
            .await
            .is_err()
    );
    assert!(server.seen.lock().unwrap().is_empty());
    server.close().await;
}

#[tokio::test]
async fn cli_preserves_binary_streams_and_literal_arguments_under_the_admitted_uid() {
    use hearth_control::fleet::agentbox_io::{AgentBoxIo, AgentBoxIoConfig};
    use std::os::unix::fs::PermissionsExt;
    let dir = std::env::temp_dir().join(format!("hearth-agentbox-io-{}", Uuid::new_v4()));
    std::fs::create_dir(&dir).unwrap();
    let cli = dir.join("agentbox");
    std::fs::write(
        &cli,
        r#"#!/usr/bin/python3
import json,sys
from pathlib import Path
if sys.argv[1:] == ['--version']:
 print('0.33.0'); sys.exit(0)
if sys.argv[8:] == ['/usr/bin/id','-u']:
 print('501'); sys.exit(0)
Path(__file__).with_name('args.json').write_text(json.dumps(sys.argv[1:]))
sys.stdout.buffer.write(sys.stdin.buffer.read())
"#,
    )
    .unwrap();
    std::fs::set_permissions(&cli, std::fs::Permissions::from_mode(0o700)).unwrap();
    let io = AgentBoxIo::new(AgentBoxIoConfig {
        executable: cli,
        operator_home: dir.clone(),
        project_dir: dir.clone(),
        pinned_version: "0.33.0".into(),
        login: "alice".into(),
        expected_uid: 501,
        worker_home: "/home/alice".into(),
        timeout_secs: 2,
        max_output_bytes: 4096,
    })
    .unwrap();
    let (_cancel, mut cancelled) = tokio::sync::watch::channel(false);
    let bytes = vec![0, 255, 0, 128, b'\n'];
    let args = vec![
        "/bin/printf".into(),
        "$(touch should-not-exist); literal".into(),
    ];
    let output = io
        .execute("box-1", &args, &bytes, &mut cancelled)
        .await
        .unwrap();
    assert_eq!(output.exit_code, Some(0));
    assert!(!output.uncertain);
    assert_eq!(output.stdout, bytes);
    let seen: Vec<String> =
        serde_json::from_slice(&std::fs::read(dir.join("args.json")).unwrap()).unwrap();
    assert_eq!(
        &seen[..7],
        [
            "shell",
            "box-1",
            "--user",
            "alice",
            "--no-login",
            "--no-tmux",
            "--"
        ]
    );
    assert_eq!(
        &seen[7..11],
        ["/usr/bin/setpriv", "--no-new-privs", "/usr/bin/env", "-i"]
    );
    assert_eq!(&seen[seen.len() - 2..], args.as_slice());
    std::fs::remove_dir_all(dir).unwrap();
}

#[tokio::test]
async fn wrong_unix_identity_refuses_the_task_before_dispatch() {
    use hearth_control::fleet::agentbox_io::{AgentBoxIo, AgentBoxIoConfig};
    use std::os::unix::fs::PermissionsExt;
    let dir = std::env::temp_dir().join(format!("hearth-agentbox-uid-{}", Uuid::new_v4()));
    std::fs::create_dir(&dir).unwrap();
    let cli = dir.join("agentbox");
    std::fs::write(
        &cli,
        "#!/bin/sh\nif [ \"$1\" = --version ]; then echo 0.33.0; else echo 0; fi\n",
    )
    .unwrap();
    std::fs::set_permissions(&cli, std::fs::Permissions::from_mode(0o700)).unwrap();
    let io = AgentBoxIo::new(AgentBoxIoConfig {
        executable: cli,
        operator_home: dir.clone(),
        project_dir: dir.clone(),
        pinned_version: "0.33.0".into(),
        login: "alice".into(),
        expected_uid: 501,
        worker_home: "/home/alice".into(),
        timeout_secs: 2,
        max_output_bytes: 4096,
    })
    .unwrap();
    let (_cancel, mut cancelled) = tokio::sync::watch::channel(false);
    let result = io
        .execute("box-1", &["/bin/true".into()], &[], &mut cancelled)
        .await;
    assert!(matches!(result, Err(hearth_control::Error::Denied(_))));
    std::fs::remove_dir_all(dir).unwrap();
}

#[cfg(target_os = "linux")]
struct DescendantFixture {
    dir: std::path::PathBuf,
    io: hearth_control::fleet::agentbox_io::AgentBoxIo,
}
#[cfg(target_os = "linux")]
impl DescendantFixture {
    fn new(timeout_secs: u64) -> Self {
        use hearth_control::fleet::agentbox_io::{AgentBoxIo, AgentBoxIoConfig};
        use std::os::unix::fs::PermissionsExt;
        let dir =
            std::env::temp_dir().join(format!("hearth-agentbox-supervision-{}", Uuid::new_v4()));
        std::fs::create_dir(&dir).unwrap();
        let cli = dir.join("agentbox");
        std::fs::write(&cli,r#"#!/usr/bin/python3
import subprocess,sys,time
from pathlib import Path
if sys.argv[1:] == ['--version']:
 print('0.33.0');sys.exit(0)
if sys.argv[8:] == ['/usr/bin/id','-u']:
 print('501');sys.exit(0)
root=Path(__file__).parent
code="import time; from pathlib import Path; Path("+repr(str(root/'ready'))+").write_text('ready'); time.sleep(60)"
child=subprocess.Popen([sys.executable,'-c',code])
(root/'descendant.pid').write_text(str(child.pid))
while True: time.sleep(1)
"#).unwrap();
        std::fs::set_permissions(&cli, std::fs::Permissions::from_mode(0o700)).unwrap();
        let io = AgentBoxIo::new(AgentBoxIoConfig {
            executable: cli,
            operator_home: dir.clone(),
            project_dir: dir.clone(),
            pinned_version: "0.33.0".into(),
            login: "alice".into(),
            expected_uid: 501,
            worker_home: "/home/alice".into(),
            timeout_secs,
            max_output_bytes: 4096,
        })
        .unwrap();
        Self { dir, io }
    }
    async fn descendant(&self) -> u32 {
        tokio::time::timeout(std::time::Duration::from_secs(5), async {
            loop {
                if self.dir.join("ready").exists() {
                    return std::fs::read_to_string(self.dir.join("descendant.pid"))
                        .unwrap()
                        .trim()
                        .parse()
                        .unwrap();
                }
                tokio::time::sleep(std::time::Duration::from_millis(10)).await;
            }
        })
        .await
        .expect("the owned CLI descendant must actually start")
    }
    async fn stopped(pid: u32) -> bool {
        for _ in 0..100 {
            let stat = std::fs::read_to_string(format!("/proc/{pid}/stat"));
            let live = stat
                .ok()
                .and_then(|s| s.rsplit_once(") ").map(|(_, tail)| !tail.starts_with('Z')))
                .unwrap_or(false);
            if !live {
                return true;
            }
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
        false
    }
    async fn finish(self, pid: u32) {
        // Always clean this test's exact descendant, including on a red proof.
        let _ = tokio::process::Command::new("/bin/kill")
            .args(["-KILL", "--", &pid.to_string()])
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status()
            .await;
        let _ = std::fs::remove_dir_all(self.dir);
    }
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn cancellation_terminates_the_owned_local_cli_descendant() {
    let fixture = DescendantFixture::new(30);
    let io = fixture.io.clone();
    let (signal, mut cancelled) = tokio::sync::watch::channel(false);
    let command = tokio::spawn(async move {
        io.execute("box-1", &["/bin/true".into()], &[], &mut cancelled)
            .await
    });
    let pid = fixture.descendant().await;
    signal.send(true).unwrap();
    let result = command.await.unwrap().unwrap();
    let stopped = DescendantFixture::stopped(pid).await;
    fixture.finish(pid).await;
    assert!(result.uncertain, "remote cleanup remains unproven");
    assert!(
        stopped,
        "cancellation left the owned local CLI descendant {pid} running"
    );
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn timeout_terminates_the_owned_local_cli_descendant() {
    let fixture = DescendantFixture::new(1);
    let io = fixture.io.clone();
    let (_signal, mut cancelled) = tokio::sync::watch::channel(false);
    let command = tokio::spawn(async move {
        io.execute("box-1", &["/bin/true".into()], &[], &mut cancelled)
            .await
    });
    let pid = fixture.descendant().await;
    let result = command.await.unwrap().unwrap();
    let stopped = DescendantFixture::stopped(pid).await;
    fixture.finish(pid).await;
    assert!(result.uncertain, "remote cleanup remains unproven");
    assert!(
        stopped,
        "timeout left the owned local CLI descendant {pid} running"
    );
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn dropping_execution_terminates_the_owned_local_cli_descendant() {
    let fixture = DescendantFixture::new(30);
    let io = fixture.io.clone();
    let (_signal, mut cancelled) = tokio::sync::watch::channel(false);
    let command = tokio::spawn(async move {
        io.execute("box-1", &["/bin/true".into()], &[], &mut cancelled)
            .await
    });
    let pid = fixture.descendant().await;
    command.abort();
    let _ = command.await;
    let stopped = DescendantFixture::stopped(pid).await;
    fixture.finish(pid).await;
    assert!(
        stopped,
        "dropping execution left the owned local CLI descendant {pid} running"
    );
}

fn owned_box(id: &str, project: &str, state: &str) -> Value {
    json!({"id":id,"name":owner().name(),"projectId":project,"provider":"docker","state":state})
}
#[tokio::test]
async fn live_inspection_requests_a_provider_probe_and_preserves_stopped_state() {
    let mut record = owned_box("box-1", "project-a", "stopped");
    record["status"] = json!("running");
    let server = Server::start(StatusCode::OK, json!({"boxes":[record]})).await;
    let result = server
        .client()
        .inspect_owned_live("project-a", owner(), "box-1")
        .await;
    let seen = server.seen.lock().unwrap().clone();
    server.close().await;
    let record = result.unwrap().expect("a stopped worker still exists");
    assert_eq!(record.id, "box-1");
    assert_eq!(
        record.status, "stopped",
        "raw provider state overrides persisted status"
    );
    assert_eq!(seen.len(), 2);
    assert!(seen.iter().all(|request| request.0 == "GET"));
    assert_eq!(
        seen[0].1, "/api/v1/system",
        "qualify the running build first"
    );
    assert_eq!(
        seen[1].1, "/api/v1/boxes?live=1",
        "probe provider state rather than persisted metadata"
    );
}
#[tokio::test]
async fn live_inspection_accepts_provider_state_without_a_persisted_status() {
    let server = Server::start(
        StatusCode::OK,
        json!({"boxes":[owned_box("box-1","project-a","running")]}),
    )
    .await;
    let result = server
        .client()
        .inspect_owned_live("project-a", owner(), "box-1")
        .await;
    server.close().await;
    assert_eq!(result.unwrap().unwrap().status, "running");
}
#[tokio::test]
async fn live_inspection_distinguishes_absence_without_touching_other_workers() {
    let server = Server::start(
        StatusCode::OK,
        json!({"boxes":[owned_box("another-box","someone-else","running")]}),
    )
    .await;
    let result = server
        .client()
        .inspect_owned_live("project-a", owner(), "box-1")
        .await;
    let seen = server.seen.lock().unwrap().clone();
    server.close().await;
    assert!(result.unwrap().is_none());
    assert!(seen.iter().all(|r| r.0 == "GET"));
    assert_eq!(seen.len(), 2);
    assert_eq!(seen[0].1, "/api/v1/system");
    assert_eq!(seen[1].1, "/api/v1/boxes?live=1");
}
#[tokio::test]
async fn live_inspection_refuses_a_matching_resource_in_the_wrong_project() {
    let server = Server::start(
        StatusCode::OK,
        json!({"boxes":[owned_box("box-1","someone-else","stopped")]}),
    )
    .await;
    let result = server
        .client()
        .inspect_owned_live("project-a", owner(), "box-1")
        .await;
    server.close().await;
    assert!(
        matches!(result, Err(hearth_control::Error::Conflict(_))),
        "a matching ID/name is not sufficient ownership"
    );
}
#[tokio::test]
async fn live_inspection_refuses_a_duplicate_backend_resource_identity() {
    let server=Server::start(StatusCode::OK,json!({"boxes":[owned_box("box-1","project-a","running"),owned_box("box-1","project-a","stopped")]})).await;
    let result = server
        .client()
        .inspect_owned_live("project-a", owner(), "box-1")
        .await;
    server.close().await;
    assert!(
        matches!(result, Err(hearth_control::Error::Conflict(_))),
        "duplicate live IDs must remain ambiguous"
    );
}
#[tokio::test]
async fn guarded_start_proves_ownership_and_running_version_before_requesting_start() {
    let server = Server::start(StatusCode::OK, owned_box("box-1", "project-a", "stopped")).await;
    let result = server
        .client()
        .start_owned("project-a", owner(), "box-1")
        .await;
    let seen = server.seen.lock().unwrap().clone();
    server.close().await;
    result.unwrap();
    let posted = seen
        .iter()
        .position(|r| r.0 == "POST")
        .expect("owned stopped worker receives a start request");
    assert!(
        seen[..posted]
            .iter()
            .any(|r| r.0 == "GET" && r.1 == "/api/v1/boxes/box-1")
    );
    assert!(
        seen[..posted]
            .iter()
            .any(|r| r.0 == "GET" && r.1 == "/api/v1/system")
    );
    let mutations: Vec<_> = seen.iter().filter(|r| r.0 == "POST").collect();
    assert_eq!(mutations.len(), 1, "lifecycle mutation is never retried");
    assert_eq!(mutations[0].1, "/api/v1/boxes/box-1/start");
    assert_eq!(mutations[0].2, json!({}));
}
#[tokio::test]
async fn guarded_start_refuses_another_project_without_a_mutation() {
    let server = Server::start(
        StatusCode::OK,
        owned_box("box-1", "another-project", "stopped"),
    )
    .await;
    let result = server
        .client()
        .start_owned("project-a", owner(), "box-1")
        .await;
    let seen = server.seen.lock().unwrap().clone();
    server.close().await;
    assert!(matches!(result, Err(hearth_control::Error::Conflict(_))));
    assert!(seen.iter().all(|r| r.0 == "GET"));
}
#[tokio::test]
async fn guarded_start_reports_absence_instead_of_recreating_a_worker() {
    let server = Server::start(StatusCode::NOT_FOUND, json!({"error":{"code":"not_found"}})).await;
    let result = server
        .client()
        .start_owned("project-a", owner(), "box-1")
        .await;
    let seen = server.seen.lock().unwrap().clone();
    server.close().await;
    assert!(matches!(result, Err(hearth_control::Error::NotFound(_))));
    assert_eq!(seen.len(), 1);
    assert_eq!(seen[0].0, "GET");
}

fn failed_job_box(id: &str) -> Value {
    json!({"id":id,"name":owner().name(),"projectId":"project-a","provider":"docker","status":"error"})
}
#[tokio::test]
async fn reconciliation_finds_real_owned_workers_behind_null_and_absent_state_job_rows() {
    for state in ["stopped", "running"] {
        let mut null_state_job = failed_job_box("job:failed-null");
        null_state_job["state"] = Value::Null;
        let absent_state_job = failed_job_box("job:failed-absent");
        let mut unrelated = owned_box("other-box", "other-project", "running");
        unrelated["name"] = json!("another-attempt");
        let server = Server::start(
            StatusCode::OK,
            json!({"boxes":[null_state_job,absent_state_job,unrelated,owned_box("real-box","project-a",state)]}),
        ).await;
        let result = server.client().reconcile("project-a", owner()).await;
        let seen = server.seen.lock().unwrap().clone();
        server.close().await;
        let real = result
            .unwrap()
            .expect("partial-create ghost rows cannot hide the real owned resource");
        assert_eq!(real.id, "real-box");
        assert_eq!(real.status, state);
        assert_eq!(
            seen.len(),
            2,
            "reconciliation qualifies the build then reads inventory without a lifecycle mutation"
        );
        assert!(seen.iter().all(|request| request.0 == "GET"));
        assert_eq!(seen[0].1, "/api/v1/system");
        assert_eq!(
            seen[1].1, "/api/v1/boxes?live=1",
            "the pinned ref resolver can hide same-name resources, so match the full inventory locally"
        );
    }
}
#[tokio::test]
async fn reconciliation_retains_real_provider_state_despite_agent_error_status() {
    let mut real = owned_box("real-box", "project-a", "running");
    real["status"] = json!("error");
    // A synthetic job may already carry the real box ID. Its lack of provider
    // state, rather than its ID prefix or normalized error status, identifies it.
    let server = Server::start(
        StatusCode::OK,
        json!({"boxes":[failed_job_box("real-box"),real]}),
    )
    .await;
    let result = server.client().reconcile("project-a", owner()).await;
    server.close().await;
    let real = result
        .unwrap()
        .expect("a real worker with agent error is still owned");
    assert_eq!(real.id, "real-box");
    assert_eq!(real.status, "running");
}
#[tokio::test]
async fn live_inspection_excludes_a_synthetic_job_with_the_same_real_resource_id() {
    let mut job = failed_job_box("real-box");
    job["state"] = Value::Null;
    let mut real = owned_box("real-box", "project-a", "stopped");
    real["status"] = json!("error");
    let server = Server::start(StatusCode::OK, json!({"boxes":[job,real]})).await;
    let result = server
        .client()
        .inspect_owned_live("project-a", owner(), "real-box")
        .await;
    server.close().await;
    let real = result
        .unwrap()
        .expect("synthetic job identity is not a duplicate provider resource");
    assert_eq!(real.id, "real-box");
    assert_eq!(real.status, "stopped");
}
#[tokio::test]
async fn reconciliation_refuses_two_genuine_same_name_resources_after_excluding_job_rows() {
    let server = Server::start(
        StatusCode::OK,
        json!({"boxes":[failed_job_box("job:failed"),owned_box("real-one","project-a","stopped"),owned_box("real-two","project-a","running")]}),
    ).await;
    let result = server.client().reconcile("project-a", owner()).await;
    let seen = server.seen.lock().unwrap().clone();
    server.close().await;
    assert!(
        matches!(result, Err(hearth_control::Error::Conflict(_))),
        "filter only synthetic jobs; never pick the first of two actual owned resources"
    );
    assert!(seen.iter().all(|request| request.0 == "GET"));
}
#[tokio::test]
async fn synthetic_only_inventory_has_no_provider_resource_and_performs_no_mutation() {
    let mut null_state_job = failed_job_box("job:failed-null");
    null_state_job["state"] = Value::Null;
    let server = Server::start(
        StatusCode::OK,
        json!({"boxes":[failed_job_box("job:failed-absent"),null_state_job]}),
    )
    .await;
    let result = server.client().reconcile("project-a", owner()).await;
    let inspected = server
        .client()
        .inspect_owned_live("project-a", owner(), "job:failed-null")
        .await;
    let seen = server.seen.lock().unwrap().clone();
    server.close().await;
    assert!(
        result.unwrap().is_none(),
        "job metadata is not evidence of a provider resource"
    );
    assert!(inspected.unwrap().is_none());
    assert!(seen.iter().all(|request| request.0 == "GET"));
}

#[tokio::test]
async fn malformed_non_null_provider_state_is_rejected_instead_of_reported_absent() {
    for state in [
        json!("unknown-state"),
        json!(""),
        json!(true),
        json!(7),
        json!({}),
        json!([]),
    ] {
        let mut row = owned_box("real-box", "project-a", "running");
        row["state"] = state.clone();
        // A normalized status must never turn invalid provider evidence into a
        // usable resource or an absence observation.
        row["status"] = json!("running");
        let server = Server::start(StatusCode::OK, json!({"boxes":[row]})).await;
        let named = server.client().reconcile("project-a", owner()).await;
        let inspected = server
            .client()
            .inspect_owned_live("project-a", owner(), "real-box")
            .await;
        let seen = server.seen.lock().unwrap().clone();
        server.close().await;
        assert!(
            named.is_err(),
            "malformed provider state {state} cannot disappear from ownership reconciliation"
        );
        assert!(
            inspected.is_err(),
            "malformed provider state {state} cannot prove absence"
        );
        assert!(seen.iter().all(|request| request.0 == "GET"));
    }
}

#[tokio::test]
async fn wrong_running_hub_version_cannot_prove_absence_from_an_empty_inventory() {
    let server = Server::start(
        StatusCode::OK,
        json!({"build":{"version":"wrong"},"boxes":[]}),
    )
    .await;
    let reconciled = server.client().reconcile("project-a", owner()).await;
    let inspected = server
        .client()
        .inspect_owned_live("project-a", owner(), "real-box")
        .await;
    let seen = server.seen.lock().unwrap().clone();
    server.close().await;
    assert!(
        matches!(reconciled, Err(hearth_control::Error::Conflict(_))),
        "an unqualified Hub inventory cannot prove the owned worker absent"
    );
    assert!(
        matches!(inspected, Err(hearth_control::Error::Conflict(_))),
        "fresh-runtime cleanup cannot observe destruction before checking the running Hub build"
    );
    assert_eq!(
        seen.len(),
        2,
        "each independent observation qualifies its running Hub"
    );
    assert!(
        seen.iter()
            .all(|request| request.0 == "GET" && request.1 == "/api/v1/system"),
        "version refusal must happen before consulting inventory or making a mutation"
    );
}
