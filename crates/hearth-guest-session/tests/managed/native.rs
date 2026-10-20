//! Managed native plumbing qualification using a copied synthetic probe, never vendor code.
use super::*;

fn native_fixture() -> Fixture {
    let mut fixture = Fixture::new();
    let root = fixture.config.state_root.join("bundle");
    std::fs::create_dir(&root).unwrap();
    std::fs::create_dir(root.join("bin")).unwrap();
    let node = root.join("bin/node");
    std::fs::copy(&fixture.config.artifacts[0].executable, &node).unwrap();
    std::fs::set_permissions(&node, std::fs::Permissions::from_mode(0o555)).unwrap();
    let wrapper = root.join("hearth-acp");
    std::fs::write(&wrapper, b"#!/bin/sh\nset -eu\nroot=$(CDPATH= cd -- \"$(dirname -- \"$0\")\" && pwd)\nexec \"$root/bin/node\" \"$@\"\n").unwrap();
    std::fs::set_permissions(&wrapper, std::fs::Permissions::from_mode(0o555)).unwrap();
    let entrypoint = pin(&wrapper);
    let node_pin = pin(&node);
    let manifest = serde_json::to_vec(&json!({
        "version":2,"platform":"linux","architecture":"arm64",
        "versions":{"node":"24.21.0","acp":"1.9.0","codex":"0.163.0","claudeAgentSdk":"0.3.302"},
        "productionAvailable":false,"requirements":["Synthetic plumbing fixture only; no vendor qualification"],
        "files":[{"path":"hearth-acp","kind":"file","sha256":entrypoint.sha256},
                 {"path":"bin/node","kind":"file","sha256":node_pin.sha256}]
    })).unwrap();
    std::fs::write(root.join("manifest.json"), &manifest).unwrap();
    std::fs::set_permissions(
        root.join("manifest.json"),
        std::fs::Permissions::from_mode(0o444),
    )
    .unwrap();
    std::fs::set_permissions(root.join("bin"), std::fs::Permissions::from_mode(0o555)).unwrap();
    std::fs::set_permissions(&root, std::fs::Permissions::from_mode(0o555)).unwrap();
    fixture.config.artifacts[0] = InstalledArtifact {
        artifact: Artifact {
            name: "hearth-managed-native-plumbing-test".into(),
            sha256: format!("{:x}", Sha256::digest(&manifest)),
        },
        executable: wrapper,
        arguments: vec![],
        provider: "codex".into(),
        immutable_files: vec![],
        bundle: Some(BundleInstall {
            root,
            entrypoint_sha256: entrypoint.sha256,
        }),
    };
    std::fs::write(
        &fixture.config_path,
        serde_json::to_vec(&fixture.config).unwrap(),
    )
    .unwrap();
    fixture
}
fn native_document(fixture: &Fixture, lease: &SignedLease) -> Value {
    let mut document = fixture.document(lease);
    document["provider"] = json!("codex");
    document
}
async fn stop_request(fixture: &Fixture, handle: &Value, op: &str) -> Vec<u8> {
    let mut request = supervised_relay(fixture);
    let mut input = request.stdin.take().unwrap();
    let mut document = json!({"op":op,"handle":handle});
    if op == "stop_and_wait" {
        document["reason"] = json!("Cancelled");
    }
    let mut bytes = serde_json::to_vec(&document).unwrap();
    bytes.push(b'\n');
    input.write_all(&bytes).await.unwrap();
    drop(input);
    let mut bytes = Vec::new();
    let result = tokio::time::timeout(
        Duration::from_secs(15),
        request.stdout.take().unwrap().read_to_end(&mut bytes),
    )
    .await;
    if !matches!(result, Ok(Ok(_))) {
        let _ = request.kill().await;
        let _ = request.wait().await;
        panic!("root completion request did not finish");
    }
    wait_relay(&mut request).await;
    bytes
}

#[tokio::test]
#[ignore = "requires authorized root PID1 fixture; metadata-only synthetic bundle, no vendor qualification"]
async fn root_accepts_native_manifest_identity_separately_from_executable_pin() {
    let fixture = native_fixture();
    let identity = fixture.config.artifacts[0].identity().unwrap();
    assert_ne!(identity.signed_artifact.sha256, identity.entrypoint.sha256);
    drop(
        VerifiedBundle::open(&fixture.config.artifacts[0])
            .expect("complete readonly synthetic bundle inventory"),
    );
    let service = RootService::open(&fixture.config_path)
        .await
        .expect("root config must verify manifest identity rather than hash wrapper as manifest");
    drop(service);
    assert!(
        matches!(
            fixture.config.artifacts[0].native_execution_admission(),
            Err(LaunchError::Unqualified(_))
        ),
        "generic provider admission must remain unavailable"
    );
}

#[tokio::test]
#[ignore = "requires authorized root PID1 fixture; metadata-only synthetic bundle, no vendor qualification"]
async fn managed_native_mounts_anchor_fresh_state_and_root_injected_runtime_admission() {
    let fixture = native_fixture();
    let gateway = fixture.gateway().await;
    let service = RootService::open_authenticated(&fixture.config_path, &fixture.receipt_key)
        .await
        .expect("managed native operator configuration");
    let lease = fixture.lease(60);
    let mut session = service
        .launch(
            fixture.uid,
            lease.clone(),
            native_document(&fixture, &lease),
        )
        .await
        .expect("signed managed-native plumbing launch");
    let mut output = BufReader::new(session.output.take().unwrap());
    let observed = line(&mut output).await;
    session.shutdown().await.unwrap();
    let report = tokio::time::timeout(Duration::from_secs(15), session.join())
        .await
        .unwrap()
        .unwrap();
    let mut tail = Vec::new();
    tokio::time::timeout(Duration::from_secs(2), output.read_to_end(&mut tail))
        .await
        .unwrap()
        .unwrap();
    gateway.abort();
    let _ = gateway.await;
    assert_eq!(report.status, Status::Stopped);
    assert!(
        report.cleanup.cgroup_empty && report.cleanup.leader_reaped && report.cleanup.ipc_closed
    );
    let private = format!(
        "/run/hearth-provider-test-credentials-{}-e1",
        fixture.run.simple()
    );
    assert_eq!(
        observed["stateDirectory"],
        format!("{private}/person-state/{}", fixture.run)
    );
    assert_eq!(
        observed["stateLeafAbsent"], true,
        "adapter must own fresh exclusive mkdir"
    );
    assert_eq!(
        observed["runtimeManifestSha256"],
        fixture.config.artifacts[0].artifact.sha256
    );
    assert_eq!(observed["bundleReadOnlyMount"], true);
    assert_eq!(observed["stateParentMounted"], true);
    let parent = std::fs::metadata(format!("/home/{}/.local/state/hearth", fixture.login)).unwrap();
    assert_eq!(observed["stateParentDevice"], parent.dev());
    assert_eq!(observed["stateParentInode"], parent.ino());
    assert_eq!(observed["uid"], fixture.uid);
    assert_eq!(observed["groups"], json!([]));
}

#[tokio::test]
#[ignore = "requires authorized root PID1 fixture and staged immutable binaries"]
async fn owner_completion_receipt_and_transport_eof_follow_root_cleanup() {
    let fixture = Fixture::new();
    let gateway = fixture.gateway().await;
    let mut daemon = supervised_daemon(&fixture).await;
    let lease = fixture.lease(40);
    let mut client = supervised_relay(&fixture);
    let mut input = client.stdin.take().unwrap();
    send_launch(&mut input, &fixture, &lease).await;
    let mut output = BufReader::new(client.stdout.take().unwrap());
    let accepted = line(&mut output).await;
    let handle = accepted["handle"].clone();
    let observed = line(&mut output).await;
    let descendant = observed["descendantPid"].as_u64().unwrap();
    // Root UID cannot claim another person's completed run, even with its public handle.
    let mut unauthorized =
        tokio::net::UnixStream::connect(fixture.config.runtime_root.join("control.sock"))
            .await
            .unwrap();
    let mut request = serde_json::to_vec(&json!({"op":"wait_stopped","handle":handle})).unwrap();
    request.push(b'\n');
    unauthorized.write_all(&request).await.unwrap();
    unauthorized.shutdown().await.unwrap();
    let mut rejected = Vec::new();
    tokio::time::timeout(
        Duration::from_secs(2),
        unauthorized.read_to_end(&mut rejected),
    )
    .await
    .unwrap()
    .unwrap();
    let receipt_bytes = stop_request(&fixture, &handle, "stop_and_wait").await;
    // Fallback also owns cleanup on the pre-fix RED path where the new operation is unknown.
    drop(input);
    let mut tail = Vec::new();
    tokio::time::timeout(Duration::from_secs(15), output.read_to_end(&mut tail))
        .await
        .unwrap()
        .unwrap();
    wait_relay(&mut client).await;
    let reaped = !Path::new(&format!("/proc/{descendant}")).exists();
    let replay = stop_request(&fixture, &handle, "wait_stopped").await;
    daemon.kill().await.unwrap();
    let _ = daemon.wait().await;
    gateway.abort();
    let _ = gateway.await;
    assert!(
        rejected.is_empty(),
        "wrong kernel UID must never receive a cleanup receipt"
    );
    let receipt: Value = serde_json::from_slice(&receipt_bytes)
        .expect("authenticated StopAndWait must return a bounded root cleanup receipt");
    assert_eq!(receipt["stopped"], true);
    assert_eq!(receipt["report"]["status"], "Stopped");
    for flag in ["cgroup_empty", "leader_reaped", "ipc_closed"] {
        assert_eq!(receipt["report"]["cleanup"][flag], true);
    }
    assert!(reaped, "relay EOF cannot precede root cgroup cleanup");
    assert!(tail.is_empty());
    let replay: Value =
        serde_json::from_slice(&replay).expect("completion remains available after transport join");
    assert_eq!(replay, receipt);
    assert!(accepted["ready"]["payload_pid"].as_u64().is_some());
    assert!(
        accepted["ready"]["payload_start_time"]
            .as_str()
            .is_some_and(|v| !v.is_empty() && v.bytes().all(|b| b.is_ascii_digit()))
    );
}

#[tokio::test]
#[ignore = "requires authorized root PID1 fixture; owns only its unique harmless User25000 unit"]
async fn refused_preexisting_unit_is_not_stopped_or_claimed_by_failed_launch() {
    let fixture = Fixture::new();
    let service = RootService::open(&fixture.config_path).await.unwrap();
    let name = format!("hearth-provider-test-{}-e1.service", fixture.run.simple());
    let uid = fixture.uid.to_string();
    let mut unit = owned(
        Command::new(&fixture.config.systemd_run.path)
            .args(["--quiet", "--collect", "--service-type=exec"])
            .arg(format!("--unit={name}"))
            .arg(format!("--property=User={uid}"))
            .arg(format!("--property=Group={uid}"))
            .args([
                "--property=NoNewPrivileges=yes",
                "--property=PrivateNetwork=yes",
                "--property=RuntimeMaxSec=20s",
                "--property=TimeoutStopSec=3s",
                "--property=KillMode=control-group",
                "--property=MemoryMax=16777216",
                "--property=CPUQuota=10%",
                "--property=TasksMax=4",
                "--",
                "/usr/bin/sleep",
                "20",
            ])
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .kill_on_drop(true)
            .spawn()
            .unwrap(),
    );
    let created = tokio::time::timeout(Duration::from_secs(5), unit.wait()).await;
    if !matches!(created,Ok(Ok(status)) if status.success()) {
        let _ = unit.kill().await;
        let _ = unit.wait().await;
        panic!("owned harmless fixture unit did not start");
    }
    let lease = fixture.lease(15);
    let rejected = service
        .launch(fixture.uid, lease.clone(), fixture.document(&lease))
        .await
        .is_err();
    let mut query = owned(
        Command::new(&fixture.config.systemctl.path)
            .args(["show", "--property=ActiveState", "--value", &name])
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::null())
            .kill_on_drop(true)
            .spawn()
            .unwrap(),
    );
    let mut state = String::new();
    let mut stdout = BufReader::new(query.stdout.take().unwrap());
    let queried = tokio::time::timeout(Duration::from_secs(5), async {
        stdout.read_line(&mut state).await?;
        query.wait().await
    })
    .await;
    if !matches!(queried, Ok(Ok(_))) {
        let _ = query.kill().await;
        let _ = query.wait().await;
    }
    // The test created this unit and always performs its own explicit cleanup before assertions.
    let mut cleanup = owned(
        Command::new(&fixture.config.systemctl.path)
            .args(["stop", &name])
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .kill_on_drop(true)
            .spawn()
            .unwrap(),
    );
    if tokio::time::timeout(Duration::from_secs(5), cleanup.wait())
        .await
        .is_err()
    {
        let _ = cleanup.kill().await;
        let _ = cleanup.wait().await;
    }
    assert!(rejected, "launch must refuse an existing unit");
    assert_eq!(
        state.trim(),
        "active",
        "refusing another owner's unit must not stop or claim it"
    );
}
