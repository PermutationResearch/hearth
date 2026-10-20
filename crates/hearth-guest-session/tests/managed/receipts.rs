//! Explicit disposable root-key and actual PID1 lifecycle qualification.
use super::*;
fn key(fixture: &Fixture) -> PathBuf {
    let path = fixture.config.state_root.join("root-receipt.key");
    std::fs::write(&path, [71; 32]).unwrap();
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600)).unwrap();
    path
}
fn challenge() -> RootChallenge {
    let issued = now();
    RootChallenge {
        nonce: format!("{}{}", Uuid::new_v4().simple(), Uuid::new_v4().simple()),
        issued_at: issued,
        expires_at: issued + 30,
    }
}
#[tokio::test]
#[ignore = "requires authorized root PID1 fixture, temporary distinct receipt key, staged immutable binaries"]
async fn root_signed_admission_and_cleanup_remain_retrievable_after_daemon_restart() {
    let fixture = Fixture::new();
    let gateway = fixture.gateway().await;
    let receipt_key = key(&fixture);
    let service = RootService::open_authenticated(&fixture.config_path, &receipt_key)
        .await
        .expect("explicit protected root receipt identity");
    let lease = fixture.lease(30);
    let mut session = service
        .launch(fixture.uid, lease.clone(), fixture.document(&lease))
        .await
        .expect("root managed launch");
    let handle = session.ready.handle.clone();
    let mut output = BufReader::new(session.output.take().unwrap());
    let observed = line(&mut output).await;
    let descendant = observed["descendantPid"].as_u64().unwrap();
    let admitted = service
        .admission_receipt(fixture.uid, &handle, challenge())
        .await
        .expect("fresh root-signed launch acknowledgment");
    admitted
        .verify_signature(&SigningKey::from_bytes(&[71; 32]).verifying_key())
        .unwrap();
    assert_eq!(admitted.claims.binding, lease.claims.binding);
    assert!(matches!(
        admitted.claims.payload,
        RootReceiptPayload::Admission { .. }
    ));
    assert!(
        service
            .admission_receipt(fixture.uid + 1, &handle, challenge())
            .await
            .is_err()
    );
    session.shutdown().await.unwrap();
    let report = session.join().await.unwrap();
    assert_eq!(report.status, Status::Stopped);
    let first = service
        .stopped_receipt(fixture.uid, &handle, challenge())
        .await
        .expect("durable stopped receipt");
    assert!(matches!(
        first.claims.payload,
        RootReceiptPayload::Stopped { .. }
    ));
    drop(service);
    let restarted = RootService::open_authenticated(&fixture.config_path, &receipt_key)
        .await
        .expect("root restart loads immutable completed report");
    let fresh_challenge = challenge();
    let retained = restarted
        .stopped_receipt(fixture.uid, &handle, fresh_challenge.clone())
        .await
        .expect("stopped report survives daemon restart");
    retained
        .verify_signature(&SigningKey::from_bytes(&[71; 32]).verifying_key())
        .unwrap();
    assert_eq!(retained.claims.binding, lease.claims.binding);
    assert_eq!(retained.claims.challenge, fresh_challenge);
    let RootReceiptPayload::Stopped { report } = retained.claims.payload else {
        panic!("expected stopped evidence")
    };
    assert!(
        report.cleanup.cgroup_empty && report.cleanup.leader_reaped && report.cleanup.ipc_closed
    );
    assert!(!Path::new(&format!("/proc/{descendant}")).exists());
    assert!(
        restarted
            .stopped_receipt(fixture.uid + 1, &handle, challenge())
            .await
            .is_err()
    );
    assert!(
        restarted
            .launch(fixture.uid, lease.clone(), fixture.document(&lease))
            .await
            .is_err(),
        "old session cannot revive"
    );
    drop(restarted);
    gateway.abort();
    let _ = gateway.await;
}
#[tokio::test]
#[ignore = "requires authorized root PID1 fixture and temporary explicitly scoped receipt keys"]
async fn root_receipt_identity_requires_separate_private_key_and_never_falls_back() {
    let fixture = Fixture::new();
    let receipt_key = key(&fixture);
    let service = RootService::open_authenticated(&fixture.config_path, &receipt_key)
        .await
        .expect("valid separate root signing identity");
    drop(service);
    std::fs::set_permissions(&receipt_key, std::fs::Permissions::from_mode(0o644)).unwrap();
    assert!(
        RootService::open_authenticated(&fixture.config_path, &receipt_key)
            .await
            .is_err(),
        "public seed cannot sign root receipts"
    );
    std::fs::set_permissions(&receipt_key, std::fs::Permissions::from_mode(0o600)).unwrap();
    std::fs::write(&receipt_key, [42; 32]).unwrap();
    assert!(
        RootService::open_authenticated(&fixture.config_path, &receipt_key)
            .await
            .is_err(),
        "lease issuer and root observer roles must be distinct"
    );
    std::fs::remove_file(&receipt_key).unwrap();
    assert!(
        RootService::open_authenticated(&fixture.config_path, &receipt_key)
            .await
            .is_err(),
        "missing explicit root key never discovers ambient credentials"
    );
}

async fn signed_daemon(fixture: &Fixture, key: &Path) -> OwnedProcess {
    let mut daemon = owned(
        Command::new(&fixture.config.bootstrap.path)
            .args(["serve", "--config"])
            .arg(&fixture.config_path)
            .arg("--receipt-key")
            .arg(key)
            .kill_on_drop(true)
            .spawn()
            .unwrap(),
    );
    let socket = fixture.config.runtime_root.join("control.sock");
    for _ in 0..50 {
        if socket.exists() && tokio::net::UnixStream::connect(&socket).await.is_ok() {
            return daemon;
        }
        assert!(
            daemon.try_wait().unwrap().is_none(),
            "explicitly keyed daemon exited before readiness"
        );
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    panic!("explicitly keyed root daemon did not expose its actual Unix service");
}
async fn signed_request(fixture: &Fixture, request: &ServiceRequest) -> Vec<u8> {
    let mut client = supervised_relay(fixture);
    let mut input = client.stdin.take().unwrap();
    let mut wire = serde_json::to_vec(request).unwrap();
    wire.push(b'\n');
    input.write_all(&wire).await.unwrap();
    drop(input);
    let mut bytes = Vec::new();
    let mut output = client.stdout.take().unwrap();
    let result =
        tokio::time::timeout(Duration::from_secs(30), output.read_to_end(&mut bytes)).await;
    if !matches!(result, Ok(Ok(_))) {
        let _ = client.kill().await;
        let _ = client.wait().await;
        panic!("owned signed management relay did not finish");
    }
    wait_relay(&mut client).await;
    bytes
}
#[tokio::test]
#[ignore = "requires authorized root PID1 fixture and staged launcher; run against old launcher for wire counterfactual RED"]
async fn authenticated_wire_checks_nonce_before_execution_and_retains_signed_cleanup() {
    let fixture = Fixture::new();
    let gateway = fixture.gateway().await;
    let receipt_key = key(&fixture);
    let mut daemon = signed_daemon(&fixture, &receipt_key).await;
    let lease = fixture.lease(45);
    let mut expired = challenge();
    expired.issued_at = now() - 2;
    expired.expires_at = now() - 1;
    let rejected = signed_request(
        &fixture,
        &ServiceRequest::LaunchAuthenticated {
            lease: lease.clone(),
            launch_document: fixture.document(&lease),
            challenge: expired,
        },
    )
    .await;
    assert!(
        rejected.is_empty(),
        "expired controller challenge must produce neither ACK nor payload"
    );
    assert_eq!(
        unit_load_state(&fixture).await,
        "not-found",
        "bad nonce must precede process authority"
    );
    let fresh = challenge();
    let mut client = supervised_relay(&fixture);
    let mut input = client.stdin.take().unwrap();
    let mut wire = serde_json::to_vec(&ServiceRequest::LaunchAuthenticated {
        lease: lease.clone(),
        launch_document: fixture.document(&lease),
        challenge: fresh.clone(),
    })
    .unwrap();
    wire.push(b'\n');
    input.write_all(&wire).await.unwrap();
    let mut output = BufReader::new(client.stdout.take().unwrap());
    let mut first = Vec::new();
    tokio::time::timeout(
        Duration::from_secs(10),
        output.read_until(b'\n', &mut first),
    )
    .await
    .unwrap()
    .unwrap();
    let admitted = SignedRootReceipt::from_json(&first)
        .expect("wire is directly one signed receipt, never an unsigned accepted envelope");
    let public = SigningKey::from_bytes(&[71; 32]).verifying_key();
    admitted.verify_signature(&public).unwrap();
    assert_eq!(admitted.claims.binding, lease.claims.binding);
    assert_eq!(admitted.claims.challenge, fresh);
    let RootReceiptPayload::Admission { ready } = admitted.claims.payload else {
        panic!("admission signature family")
    };
    let observed = line(&mut output).await;
    let descendant = observed["descendantPid"].as_u64().unwrap();
    let stop_challenge = challenge();
    let stopped = signed_request(
        &fixture,
        &ServiceRequest::StopAndWaitAuthenticated {
            handle: ready.handle.clone(),
            reason: StopReason::Cancelled,
            challenge: stop_challenge.clone(),
        },
    )
    .await;
    let stopped = SignedRootReceipt::from_json(&stopped)
        .expect("root cleanup receipt follows both cgroup and IPC completion");
    stopped.verify_signature(&public).unwrap();
    assert_eq!(stopped.claims.challenge, stop_challenge);
    let RootReceiptPayload::Stopped { report } = stopped.claims.payload else {
        panic!("stopped signature family")
    };
    assert!(
        report.cleanup.cgroup_empty && report.cleanup.leader_reaped && report.cleanup.ipc_closed
    );
    assert!(!Path::new(&format!("/proc/{descendant}")).exists());
    drop(input);
    let mut tail = Vec::new();
    tokio::time::timeout(Duration::from_secs(3), output.read_to_end(&mut tail))
        .await
        .unwrap()
        .unwrap();
    wait_relay(&mut client).await;
    daemon.kill().await.unwrap();
    let _ = daemon.wait().await;
    let mut restarted = signed_daemon(&fixture, &receipt_key).await;
    let next = challenge();
    let retained = signed_request(
        &fixture,
        &ServiceRequest::WaitStoppedAuthenticated {
            handle: ready.handle,
            challenge: next.clone(),
        },
    )
    .await;
    let retained = SignedRootReceipt::from_json(&retained)
        .expect("new challenge can recover durably completed native cleanup");
    retained.verify_signature(&public).unwrap();
    assert_eq!(retained.claims.challenge, next);
    assert_eq!(retained.claims.binding, lease.claims.binding);
    restarted.kill().await.unwrap();
    let _ = restarted.wait().await;
    gateway.abort();
    let _ = gateway.await;
}
