#![cfg(target_os = "linux")]
use ed25519_dalek::SigningKey;
use hearth_guest_session::*;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::io::Read;
use std::os::unix::fs::{MetadataExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::UnixListener;
use tokio::process::Command;
use uuid::Uuid;
fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_secs()
}
fn pin(path: &Path) -> FilePin {
    let path = std::fs::canonicalize(path).unwrap();
    let mut file = std::fs::File::open(&path).unwrap();
    let mut hash = Sha256::new();
    let mut bytes = [0u8; 8192];
    loop {
        let n = file.read(&mut bytes).unwrap();
        if n == 0 {
            break;
        }
        hash.update(&bytes[..n]);
    }
    FilePin {
        path,
        sha256: format!("{:x}", hash.finalize()),
    }
}
struct OwnedProcess(tokio::process::Child);
impl std::ops::Deref for OwnedProcess {
    type Target = tokio::process::Child;
    fn deref(&self) -> &Self::Target {
        &self.0
    }
}
impl std::ops::DerefMut for OwnedProcess {
    fn deref_mut(&mut self) -> &mut Self::Target {
        &mut self.0
    }
}
impl Drop for OwnedProcess {
    fn drop(&mut self) {
        let _ = self.0.start_kill();
        for _ in 0..100 {
            if self.0.try_wait().ok().flatten().is_some() {
                break;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
    }
}
fn owned(child: tokio::process::Child) -> OwnedProcess {
    OwnedProcess(child)
}
struct Fixture {
    config: RootConfig,
    config_path: PathBuf,
    receipt_key: PathBuf,
    workspace: PathBuf,
    uid: u32,
    login: String,
    run: Uuid,
    machine: Uuid,
}
impl Fixture {
    fn new() -> Self {
        assert!(
            std::fs::read_to_string("/proc/self/status")
                .unwrap()
                .lines()
                .any(|s| s.starts_with("Uid:\t0\t0\t")),
            "requires explicitly authorized root fixture"
        );
        let uid = std::env::var("HEARTH_TEST_UID")
            .expect("provisioned fixture UID")
            .parse::<u32>()
            .unwrap();
        let login = "hthprovider20261018".to_owned();
        let suffix = Uuid::new_v4().simple().to_string();
        let run = Uuid::new_v4();
        let machine = Uuid::new_v4();
        // Per-run gateway sockets nest beneath this root; keep their pathname
        // under Linux SUN_LEN while preserving paired, unique test roots.
        let root_suffix = &suffix[..16];
        let state_root = PathBuf::from(format!("/var/lib/hearth-provider-test-{root_suffix}"));
        let runtime_root = PathBuf::from(format!("/run/hearth-provider-test-{root_suffix}"));
        std::fs::create_dir(&state_root).unwrap();
        std::fs::create_dir(&runtime_root).unwrap();
        std::fs::set_permissions(&state_root, std::fs::Permissions::from_mode(0o700)).unwrap();
        std::fs::set_permissions(&runtime_root, std::fs::Permissions::from_mode(0o755)).unwrap();
        let receipt_key = state_root.join("fixture-root-receipt.key");
        std::fs::write(&receipt_key, [71; 32]).unwrap();
        std::fs::set_permissions(&receipt_key, std::fs::Permissions::from_mode(0o600)).unwrap();
        let workspace = PathBuf::from(format!("/home/{login}/project-{suffix}"));
        std::fs::create_dir(&workspace).unwrap();
        std::os::unix::fs::chown(&workspace, Some(uid), Some(uid)).unwrap();
        std::fs::set_permissions(&workspace, std::fs::Permissions::from_mode(0o700)).unwrap();
        let bootstrap = pin(Path::new(
            &std::env::var("HEARTH_ROOT_LAUNCHER_BIN").expect("root-owned staged launcher"),
        ));
        let executable = pin(Path::new(
            &std::env::var("HEARTH_ROOT_FIXTURE_BIN").expect("root-owned staged fixture"),
        ));
        let config = RootConfig {
            machine,
            issuer_public_key: SigningKey::from_bytes(&[42; 32])
                .verifying_key()
                .to_bytes()
                .to_vec(),
            bootstrap,
            systemd_run: pin(Path::new("/usr/bin/systemd-run")),
            systemctl: pin(Path::new("/usr/bin/systemctl")),
            setpriv: pin(Path::new("/usr/bin/setpriv")),
            state_root: state_root.clone(),
            runtime_root: runtime_root.clone(),
            gateway_socket: runtime_root.join("gateway.sock"),
            artifacts: vec![InstalledArtifact {
                artifact: Artifact {
                    name: "hearth-provider-test-fixture".into(),
                    sha256: executable.sha256.clone(),
                },
                executable: executable.path,
                arguments: vec![],
                provider: "synthetic".into(),
                immutable_files: vec![],
                bundle: None,
            }],
        };
        let config_path = state_root.join("config.json");
        std::fs::write(&config_path, serde_json::to_vec(&config).unwrap()).unwrap();
        std::fs::set_permissions(&config_path, std::fs::Permissions::from_mode(0o600)).unwrap();
        Self {
            config,
            config_path,
            receipt_key,
            workspace,
            uid,
            login,
            run,
            machine,
        }
    }
    fn lease(&self, seconds: u64) -> SignedLease {
        let issued = now();
        SignedLease::sign(
            LeaseClaims {
                version: 1,
                issued_at: issued,
                expires_at: issued + seconds,
                sequence: 1,
                binding: LaunchBinding {
                    team: Uuid::new_v4(),
                    person: Uuid::new_v4(),
                    machine: self.machine,
                    thread: Uuid::new_v4(),
                    run: self.run,
                    epoch: 1,
                    uid: GuestUid::new(self.uid).unwrap(),
                    login: self.login.clone(),
                    workspace: self.workspace.to_string_lossy().into_owned(),
                    state_directory: format!(
                        "/home/{}/.local/state/hearth/{}",
                        self.login, self.run
                    ),
                    artifact: self.config.artifacts[0].artifact.clone(),
                    policy_sha256: "cd".repeat(32),
                    model_route: "synthetic-route".into(),
                },
            },
            &SigningKey::from_bytes(&[42; 32]),
        )
        .unwrap()
    }
    fn document(&self, lease: &SignedLease) -> Value {
        let b = &lease.claims.binding;
        json!({"version":1,"provider":"synthetic","binding":{"person":b.person,"machine":b.machine,"thread":b.thread,"run":b.run,"epoch":b.epoch,"policyDigest":format!("sha256:{}",b.policy_sha256),"modelRoute":b.model_route},"workspace":b.workspace,"stateDirectory":b.state_directory,"model":"native-fixture-model","gateway":{"url":"http://127.0.0.1:1","token":"synthetic-scoped-grant"}})
    }
    async fn gateway(&self) -> tokio::task::JoinHandle<()> {
        let listener = UnixListener::bind(&self.config.gateway_socket).unwrap();
        tokio::spawn(async move {
            loop {
                let Ok((mut socket, _)) = listener.accept().await else {
                    break;
                };
                // The root gateway half-closes after one signed request. Drain
                // its receipt header too, so closing cannot reset unread bytes.
                let mut bytes = Vec::new();
                tokio::time::timeout(
                    Duration::from_secs(5),
                    (&mut socket).take(128 * 1024 + 1).read_to_end(&mut bytes),
                )
                .await
                .expect("bounded synthetic gateway request")
                .unwrap();
                assert!(bytes.len() <= 128 * 1024);
                socket.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 14\r\nConnection: close\r\n\r\nroot-bridge-ok").await.unwrap();
            }
        })
    }
}
impl Drop for Fixture {
    fn drop(&mut self) {
        let name = format!("hearth-provider-test-{}-e1.service", self.run.simple());
        if let Ok(mut child) = std::process::Command::new(&self.config.systemctl.path)
            .args(["kill", "--kill-whom=all", "--signal=SIGKILL", &name])
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn()
        {
            let mut done = false;
            for _ in 0..100 {
                if child.try_wait().ok().flatten().is_some() {
                    done = true;
                    break;
                }
                std::thread::sleep(Duration::from_millis(10));
            }
            if !done {
                let _ = child.kill();
                let _ = child.wait();
            }
        }
        let _ = std::fs::remove_dir_all(&self.workspace);
        let _ = std::fs::remove_dir_all(format!(
            "/home/{}/.local/state/hearth/{}",
            self.login, self.run
        ));
        let _ = std::fs::remove_dir_all(&self.config.runtime_root);
        let _ = std::fs::remove_dir_all(&self.config.state_root);
    }
}
async fn line<R: tokio::io::AsyncRead + Unpin>(reader: &mut BufReader<R>) -> Value {
    let mut line = String::new();
    tokio::time::timeout(Duration::from_secs(8), reader.read_line(&mut line))
        .await
        .unwrap()
        .unwrap();
    serde_json::from_str(&line).expect("bounded fixture JSON")
}

#[tokio::test]
#[ignore = "requires authorized root PID1 fixture account and staged immutable binaries"]
async fn root_service_runs_person_and_reaps_setsid_descendants() {
    let fixture = Fixture::new();
    let gateway = fixture.gateway().await;
    let service = RootService::open_authenticated(&fixture.config_path, &fixture.receipt_key)
        .await
        .expect("root service must actually open");
    let lease = fixture.lease(20);
    let mut session = service
        .launch(fixture.uid, lease.clone(), fixture.document(&lease))
        .await
        .expect("PID1-managed synthetic payload launch");
    let mut output = BufReader::new(session.output.take().unwrap());
    let observed = line(&mut output).await;
    assert_eq!(observed["uid"], fixture.uid);
    assert_eq!(observed["gid"], fixture.uid);
    assert_eq!(observed["groups"], json!([]));
    assert_eq!(
        observed["cwdInode"],
        std::fs::metadata(&fixture.workspace).unwrap().ino()
    );
    assert_eq!(observed["cwdDevice"], session.ready.workspace_device);
    assert_eq!(observed["externalDenied"], true);
    assert_eq!(observed["gatewayOk"], true);
    assert_eq!(observed["noNewPrivileges"], 1);
    let credential_read_only = observed["credentialReadOnly"].clone();
    assert_eq!(observed["cgroupReadOnly"], true);
    assert_ne!(
        observed["netns"].as_str().unwrap(),
        std::fs::read_link("/proc/self/ns/net")
            .unwrap()
            .to_string_lossy()
    );
    let descendant = observed["descendantPid"].as_u64().unwrap();
    assert!(Path::new(&format!("/proc/{descendant}")).exists());
    session.shutdown().await.unwrap();
    let report = tokio::time::timeout(Duration::from_secs(10), session.join())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(report.status, Status::Stopped);
    assert!(
        report.cleanup.cgroup_empty && report.cleanup.leader_reaped && report.cleanup.ipc_closed
    );
    assert!(
        !Path::new(&format!("/proc/{descendant}")).exists(),
        "setsid descendant survived"
    );
    let mut tail = Vec::new();
    output.read_to_end(&mut tail).await.unwrap();
    assert!(tail.is_empty());
    gateway.abort();
    let _ = gateway.await;
    assert_eq!(
        credential_read_only, true,
        "payload launch credential must have no write bits"
    );
}

#[tokio::test]
#[ignore = "requires authorized root PID1 fixture account and staged immutable binaries"]
async fn pid1_expiry_survives_root_daemon_death() {
    let fixture = Fixture::new();
    let gateway = fixture.gateway().await;
    let mut daemon = owned(
        Command::new(&fixture.config.bootstrap.path)
            .args(["serve", "--config"])
            .arg(&fixture.config_path)
            .arg("--receipt-key")
            .arg(&fixture.receipt_key)
            .kill_on_drop(true)
            .spawn()
            .unwrap(),
    );
    let socket = fixture.config.runtime_root.join("control.sock");
    for _ in 0..50 {
        if socket.exists() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    assert!(
        socket.exists(),
        "root daemon did not bind actual service socket"
    );
    let mut client = owned(
        Command::new(&fixture.config.setpriv.path)
            .args([
                "--reuid",
                &fixture.uid.to_string(),
                "--regid",
                &fixture.uid.to_string(),
                "--clear-groups",
                "--",
            ])
            .arg(&fixture.config.bootstrap.path)
            .args(["relay", "--socket"])
            .arg(&socket)
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .kill_on_drop(true)
            .spawn()
            .unwrap(),
    );
    let lease = fixture.lease(9);
    let mut wire = serde_json::to_vec(&ServiceRequest::Launch {
        lease: lease.clone(),
        launch_document: fixture.document(&lease),
    })
    .unwrap();
    wire.push(b'\n');
    let mut input = client.stdin.take().unwrap();
    input.write_all(&wire).await.unwrap();
    let mut output = BufReader::new(client.stdout.take().unwrap());
    assert_eq!(line(&mut output).await["accepted"], true);
    let observed = line(&mut output).await;
    let descendant = observed["descendantPid"].as_u64().unwrap();
    daemon.kill().await.unwrap();
    let _ = daemon.wait().await;
    // Disable the bootstrap watchdog: only PID1 can now enforce the finite lease.
    let unit = format!("hearth-provider-test-{}-e1.service", fixture.run.simple());
    let mut freeze = owned(
        Command::new(&fixture.config.systemctl.path)
            .args(["kill", "--kill-whom=main", "--signal=SIGSTOP", &unit])
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .kill_on_drop(true)
            .spawn()
            .unwrap(),
    );
    let frozen = tokio::time::timeout(Duration::from_secs(2), freeze.wait()).await;
    match frozen {
        Ok(status) => assert!(status.unwrap().success(), "could not isolate PID1 timer"),
        Err(_) => {
            let _ = freeze.kill().await;
            let _ = freeze.wait().await;
            panic!("bootstrap isolation timed out");
        }
    }
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert!(
        Path::new(&format!("/proc/{descendant}")).exists(),
        "fixture ended before PID1 expiry could be tested"
    );
    let until = tokio::time::Instant::now() + Duration::from_secs(13);
    while Path::new(&format!("/proc/{descendant}")).exists() && tokio::time::Instant::now() < until
    {
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    assert!(
        !Path::new(&format!("/proc/{descendant}")).exists(),
        "PID1 failed to reap escaped descendant after daemon death"
    );
    drop(input);
    if tokio::time::timeout(Duration::from_secs(2), client.wait())
        .await
        .is_err()
    {
        let _ = client.kill().await;
        let _ = client.wait().await;
    }
    let _restored = RootService::open_authenticated(&fixture.config_path, &fixture.receipt_key)
        .await
        .expect("reconcile dead unit without resume");
    gateway.abort();
    let _ = gateway.await;
}

#[tokio::test]
#[ignore = "requires authorized root PID1 fixture account and staged immutable binaries"]
async fn root_daemon_rejects_wrong_kernel_uid_and_json_uid_shortcut() {
    let fixture = Fixture::new();
    let mut daemon = owned(
        Command::new(&fixture.config.bootstrap.path)
            .args(["serve", "--config"])
            .arg(&fixture.config_path)
            .args(["--receipt-key"])
            .arg(&fixture.receipt_key)
            .kill_on_drop(true)
            .spawn()
            .unwrap(),
    );
    let socket = fixture.config.runtime_root.join("control.sock");
    for _ in 0..50 {
        if socket.exists() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    assert!(socket.exists(), "actual root service socket absent");
    let lease = fixture.lease(20);
    let request = serde_json::to_value(ServiceRequest::Launch {
        lease: lease.clone(),
        launch_document: fixture.document(&lease),
    })
    .unwrap();
    for shortcut in [false, true] {
        let mut request = request.clone();
        if shortcut {
            request["observed_peer_uid"] = json!(fixture.uid);
        }
        let mut stream = tokio::net::UnixStream::connect(&socket).await.unwrap();
        assert_eq!(stream.peer_cred().unwrap().uid(), 0);
        let mut bytes = serde_json::to_vec(&request).unwrap();
        bytes.push(b'\n');
        stream.write_all(&bytes).await.unwrap();
        let mut response = Vec::new();
        tokio::time::timeout(Duration::from_secs(2), stream.read_to_end(&mut response))
            .await
            .unwrap()
            .unwrap();
        assert!(
            response.is_empty(),
            "wrong UID received an admission or payload"
        );
    }
    let unit = format!("hearth-provider-test-{}-e1.service", fixture.run.simple());
    let mut probe = owned(
        Command::new(&fixture.config.systemctl.path)
            .args(["show", "--property=LoadState", "--value", &unit])
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::null())
            .kill_on_drop(true)
            .spawn()
            .unwrap(),
    );
    let mut output = probe.stdout.take().unwrap();
    let mut bytes = Vec::new();
    let checked = tokio::time::timeout(Duration::from_secs(3), async {
        let (read, status) = tokio::join!(output.read_to_end(&mut bytes), probe.wait());
        read.unwrap();
        status.unwrap();
    })
    .await;
    if checked.is_err() {
        let _ = probe.kill().await;
        let _ = probe.wait().await;
        panic!("unit rejection probe timed out");
    }
    assert_eq!(String::from_utf8(bytes).unwrap().trim(), "not-found");
    assert!(
        !fixture
            .config
            .runtime_root
            .join(format!("request-{}-e1", fixture.run.simple()))
            .exists()
    );
    daemon.kill().await.unwrap();
    let _ = daemon.wait().await;
}

#[tokio::test]
#[ignore = "requires authorized root PID1 fixture account and staged immutable binaries"]
async fn signed_renewal_extends_pid1_and_bootstrap_deadlines() {
    let fixture = Fixture::new();
    let gateway = fixture.gateway().await;
    let service = RootService::open_authenticated(&fixture.config_path, &fixture.receipt_key)
        .await
        .expect("root service must actually open");
    let initial = fixture.lease(9);
    let initial_expiry = initial.claims.expires_at;
    let mut session = service
        .launch(fixture.uid, initial.clone(), fixture.document(&initial))
        .await
        .expect("renewal fixture launch");
    let mut output = BufReader::new(session.output.take().unwrap());
    let observed = line(&mut output).await;
    let descendant = observed["descendantPid"].as_u64().unwrap();
    tokio::time::sleep(Duration::from_secs(2)).await;
    let mut renewed = initial.claims.clone();
    renewed.sequence += 1;
    renewed.issued_at = now();
    renewed.expires_at = renewed.issued_at + 20;
    let renewed = SignedLease::sign(renewed, &SigningKey::from_bytes(&[42; 32])).unwrap();
    service
        .renew(fixture.uid, &session.ready.handle, renewed)
        .await
        .expect("signed renewal must update both runtime deadlines");
    let until = tokio::time::Instant::now() + Duration::from_secs(12);
    while now() < initial_expiry + 2 && tokio::time::Instant::now() < until {
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    assert!(now() >= initial_expiry + 2, "renewal observation timed out");
    assert!(
        Path::new(&format!("/proc/{}", session.ready.payload_pid)).exists(),
        "payload died at original PID1 or bootstrap deadline despite renewal"
    );
    assert!(
        Path::new(&format!("/proc/{descendant}")).exists(),
        "contained descendant died before renewed shutdown"
    );
    session.shutdown().await.unwrap();
    let report = tokio::time::timeout(Duration::from_secs(10), session.join())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(report.status, Status::Stopped);
    assert!(
        report.cleanup.cgroup_empty && report.cleanup.leader_reaped && report.cleanup.ipc_closed
    );
    assert!(
        !Path::new(&format!("/proc/{descendant}")).exists(),
        "renewed session leaked a setsid descendant"
    );
    let mut tail = Vec::new();
    output.read_to_end(&mut tail).await.unwrap();
    assert!(tail.is_empty());
    gateway.abort();
    let _ = gateway.await;
}
async fn supervised_daemon(fixture: &Fixture) -> OwnedProcess {
    let daemon = owned(
        Command::new(&fixture.config.bootstrap.path)
            .args(["serve", "--config"])
            .arg(&fixture.config_path)
            .args(["--receipt-key"])
            .arg(&fixture.receipt_key)
            .kill_on_drop(true)
            .spawn()
            .unwrap(),
    );
    let socket = fixture.config.runtime_root.join("control.sock");
    for _ in 0..70 {
        if let Ok(peer) = tokio::net::UnixStream::connect(&socket).await {
            assert_eq!(peer.peer_cred().unwrap().uid(), 0);
            drop(peer);
            return daemon;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    panic!("root daemon failed to expose its kernel-authenticated socket");
}
fn supervised_relay(fixture: &Fixture) -> OwnedProcess {
    owned(
        Command::new(&fixture.config.setpriv.path)
            .args([
                "--reuid",
                &fixture.uid.to_string(),
                "--regid",
                &fixture.uid.to_string(),
                "--clear-groups",
                "--",
            ])
            .arg(&fixture.config.bootstrap.path)
            .args(["relay", "--socket"])
            .arg(fixture.config.runtime_root.join("control.sock"))
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .kill_on_drop(true)
            .spawn()
            .unwrap(),
    )
}
async fn send_launch(
    input: &mut tokio::process::ChildStdin,
    fixture: &Fixture,
    lease: &SignedLease,
) {
    let mut bytes = serde_json::to_vec(&ServiceRequest::Launch {
        lease: lease.clone(),
        launch_document: fixture.document(lease),
    })
    .unwrap();
    bytes.push(b'\n');
    input.write_all(&bytes).await.unwrap();
}
async fn unit_load_state(fixture: &Fixture) -> String {
    let unit = format!("hearth-provider-test-{}-e1.service", fixture.run.simple());
    let mut probe = owned(
        Command::new(&fixture.config.systemctl.path)
            .args(["show", "--property=LoadState", "--value", &unit])
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::null())
            .kill_on_drop(true)
            .spawn()
            .unwrap(),
    );
    let mut output = probe.stdout.take().unwrap();
    let mut bytes = Vec::new();
    let result = tokio::time::timeout(Duration::from_secs(2), async {
        let (read, status) = tokio::join!(output.read_to_end(&mut bytes), probe.wait());
        read.unwrap();
        status.unwrap();
    })
    .await;
    if result.is_err() {
        let _ = probe.kill().await;
        let _ = probe.wait().await;
        panic!("root unit state probe timed out");
    }
    assert!(bytes.len() < 512, "unit status bound");
    String::from_utf8(bytes).unwrap().trim().to_owned()
}
async fn await_reaped(fixture: &Fixture, descendant: u64) {
    let until = tokio::time::Instant::now() + Duration::from_secs(8);
    loop {
        if !Path::new(&format!("/proc/{descendant}")).exists()
            && unit_load_state(fixture).await == "not-found"
        {
            return;
        }
        assert!(
            tokio::time::Instant::now() < until,
            "owned unit/setsid descendant not reaped within bound"
        );
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
}
async fn wait_relay(client: &mut OwnedProcess) {
    if tokio::time::timeout(Duration::from_secs(2), client.wait())
        .await
        .is_err()
    {
        let _ = client.kill().await;
        let _ = client.wait().await;
        panic!("owned relay did not join");
    }
}

#[tokio::test]
#[ignore = "requires authorized root PID1 fixture account and staged immutable binaries"]
async fn root_restart_reconciles_active_unit_and_refuses_stale_launch() {
    let fixture = Fixture::new();
    let gateway = fixture.gateway().await;
    let mut first = supervised_daemon(&fixture).await;
    let lease = fixture.lease(30);
    let mut client = supervised_relay(&fixture);
    let mut input = client.stdin.take().unwrap();
    send_launch(&mut input, &fixture, &lease).await;
    let mut output = BufReader::new(client.stdout.take().unwrap());
    assert_eq!(line(&mut output).await["accepted"], true);
    let descendant = line(&mut output).await["descendantPid"].as_u64().unwrap();
    first.kill().await.unwrap();
    let _ = first.wait().await;
    assert!(
        Path::new(&format!("/proc/{descendant}")).exists(),
        "active fixture disappeared before recovery"
    );
    drop(input);
    wait_relay(&mut client).await;
    let mut restarted = supervised_daemon(&fixture).await;
    await_reaped(&fixture, descendant).await;
    assert!(
        now() < lease.claims.expires_at,
        "stale replay proof must precede expiry"
    );
    let mut replay = supervised_relay(&fixture);
    let mut input = replay.stdin.take().unwrap();
    send_launch(&mut input, &fixture, &lease).await;
    let mut rejected = Vec::new();
    let mut output = replay.stdout.take().unwrap();
    tokio::time::timeout(Duration::from_secs(2), output.read_to_end(&mut rejected))
        .await
        .unwrap()
        .unwrap();
    assert!(
        rejected.is_empty(),
        "stale lease received an admission or payload"
    );
    drop(input);
    wait_relay(&mut replay).await;
    assert_eq!(unit_load_state(&fixture).await, "not-found");
    assert!(!fixture.workspace.join("artifact.txt").exists());
    restarted.kill().await.unwrap();
    let _ = restarted.wait().await;
    gateway.abort();
    let _ = gateway.await;
}

#[tokio::test]
#[ignore = "requires authorized root PID1 fixture account and staged immutable binaries"]
async fn accepted_unix_disconnect_stops_and_reaps_complete_unit() {
    let fixture = Fixture::new();
    let gateway = fixture.gateway().await;
    let mut daemon = supervised_daemon(&fixture).await;
    let lease = fixture.lease(30);
    let mut client = supervised_relay(&fixture);
    let mut input = client.stdin.take().unwrap();
    send_launch(&mut input, &fixture, &lease).await;
    let mut output = BufReader::new(client.stdout.take().unwrap());
    assert_eq!(line(&mut output).await["accepted"], true);
    let descendant = line(&mut output).await["descendantPid"].as_u64().unwrap();
    assert!(Path::new(&format!("/proc/{descendant}")).exists());
    client.kill().await.unwrap();
    let _ = client.wait().await;
    drop(input);
    drop(output);
    await_reaped(&fixture, descendant).await;
    assert!(!fixture.workspace.join("artifact.txt").exists());
    daemon.kill().await.unwrap();
    let _ = daemon.wait().await;
    gateway.abort();
    let _ = gateway.await;
}

#[path = "managed/native.rs"]
mod native;

#[path = "managed/receipts.rs"]
mod receipts;

#[path = "managed/http.rs"]
mod http;
