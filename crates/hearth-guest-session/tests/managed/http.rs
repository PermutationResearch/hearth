//! Actual root-supervised, fixed synthetic HTTP traffic; no vendor qualification.
use super::*;
use std::sync::{
    Arc,
    atomic::{AtomicUsize, Ordering},
};
use tokio::{
    net::UnixStream,
    sync::{mpsc, watch},
};
const BODY: &[u8] = b"{\"model\":\"fixture\",\"messages\":[]}";
struct Captured {
    method: String,
    path: String,
    headers: Vec<(String, Vec<u8>)>,
    body: Vec<u8>,
}
async fn read_request(stream: &mut UnixStream) -> Captured {
    let mut bytes = Vec::new();
    let mut chunk = [0u8; 1024];
    let end = loop {
        let n = stream.read(&mut chunk).await.unwrap();
        assert!(n > 0, "HTTP request ended before headers");
        bytes.extend_from_slice(&chunk[..n]);
        assert!(bytes.len() <= 64 * 1024, "bounded upstream fixture headers");
        if let Some(at) = bytes.windows(4).position(|p| p == b"\r\n\r\n") {
            break at + 4;
        }
    };
    let text = std::str::from_utf8(&bytes[..end - 4]).unwrap();
    let mut lines = text.split("\r\n");
    let mut request = lines.next().unwrap().split(' ');
    let method = request.next().unwrap().to_owned();
    let path = request.next().unwrap().to_owned();
    assert_eq!(request.next(), Some("HTTP/1.1"));
    let headers: Vec<_> = lines
        .map(|line| {
            let (name, value) = line.split_once(':').expect("fixture field syntax");
            (
                name.to_ascii_lowercase(),
                value.trim_matches([' ', '\t']).as_bytes().to_vec(),
            )
        })
        .collect();
    let length = headers
        .iter()
        .find(|(name, _)| name == "content-length")
        .map(|(_, value)| {
            std::str::from_utf8(value)
                .unwrap()
                .parse::<usize>()
                .unwrap()
        })
        .unwrap_or(0);
    assert!(length <= 64 * 1024);
    while bytes.len() < end + length {
        let n = stream.read(&mut chunk).await.unwrap();
        assert!(n > 0);
        bytes.extend_from_slice(&chunk[..n]);
        assert!(bytes.len() <= 128 * 1024);
    }
    Captured {
        method,
        path,
        headers,
        body: bytes[end..end + length].to_vec(),
    }
}
struct Upstream {
    requests: mpsc::Receiver<Captured>,
    held: mpsc::Receiver<UnixStream>,
    count: Arc<AtomicUsize>,
    stop: watch::Sender<bool>,
    task: tokio::task::JoinHandle<()>,
}
impl Upstream {
    fn start(fixture: &Fixture, hold: bool) -> Self {
        let listener = UnixListener::bind(&fixture.config.gateway_socket).unwrap();
        let (request_tx, requests) = mpsc::channel(8);
        let (held_tx, held) = mpsc::channel(8);
        let (stop, mut stop_rx) = watch::channel(false);
        let count = Arc::new(AtomicUsize::new(0));
        let observed = count.clone();
        let task = tokio::spawn(async move {
            let mut transfers = tokio::task::JoinSet::new();
            loop {
                tokio::select! {
                    _=stop_rx.changed()=>break,
                    accepted=listener.accept()=>{let(mut stream,_)=accepted.unwrap();observed.fetch_add(1,Ordering::SeqCst);let requests=request_tx.clone();let held=held_tx.clone();transfers.spawn(async move {
                        let request=tokio::time::timeout(Duration::from_secs(5),read_request(&mut stream)).await.expect("bounded upstream capture");requests.send(request).await.unwrap();
                        if hold {let _=held.send(stream).await;}else{stream.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 12\r\nConnection: close\r\n\r\nroot-http-ok").await.unwrap();stream.shutdown().await.unwrap();}
                    });},
                    _=transfers.join_next(),if !transfers.is_empty()=>{},
                }
            }
            transfers.abort_all();
            while transfers.join_next().await.is_some() {}
        });
        Self {
            requests,
            held,
            count,
            stop,
            task,
        }
    }
    async fn next(&mut self) -> Result<Captured, &'static str> {
        tokio::time::timeout(Duration::from_secs(10), self.requests.recv())
            .await
            .map_err(|_| "timed out waiting for upstream request")?
            .ok_or("upstream fixture stopped")
    }
    async fn stop(self) {
        let _ = self.stop.send(true);
        tokio::time::timeout(Duration::from_secs(3), self.task)
            .await
            .unwrap()
            .unwrap();
    }
}
fn fixture(case: &str) -> Fixture {
    let mut fixture = Fixture::new();
    fixture.config.artifacts[0].arguments = vec!["--gateway-http-probe".into(), case.into()];
    std::fs::write(
        &fixture.config_path,
        serde_json::to_vec(&fixture.config).unwrap(),
    )
    .unwrap();
    fixture
}
fn key(fixture: &Fixture) -> PathBuf {
    let path = fixture.config.state_root.join("http-root.key");
    std::fs::write(&path, [71; 32]).unwrap();
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600)).unwrap();
    path
}
fn root_receipt(request: &Captured) -> SignedRootReceipt {
    let values: Vec<_> = request
        .headers
        .iter()
        .filter(|(name, _)| name == "x-hearth-root-receipt")
        .collect();
    assert_eq!(
        values.len(),
        1,
        "upstream request must carry one root-generated receipt"
    );
    let value = &values[0].1;
    assert!(value.len() <= 2 * ROOT_RECEIPT_MAX_BYTES && value.len() % 2 == 0);
    fn digit(byte: u8) -> u8 {
        match byte {
            b'0'..=b'9' => byte - b'0',
            b'a'..=b'f' => byte - b'a' + 10,
            _ => panic!("receipt header must be canonical ASCII hex"),
        }
    }
    let bytes: Vec<_> = value
        .as_chunks::<2>()
        .0
        .iter()
        .map(|pair| digit(pair[0]) * 16 + digit(pair[1]))
        .collect();
    SignedRootReceipt::from_json(&bytes).expect("strict root receipt wire")
}
#[tokio::test]
#[ignore = "requires authorized root PID1 fixture, temporary root key and staged fixed HTTP probe"]
async fn root_http_attests_exact_body_both_credentials_and_root_only_socket_mapping() {
    let fixture = fixture("valid");
    let mut upstream = Upstream::start(&fixture, false);
    let receipt_key = key(&fixture);
    let service = RootService::open_authenticated(&fixture.config_path, &receipt_key)
        .await
        .unwrap();
    let lease = fixture.lease(45);
    let mut document = fixture.document(&lease);
    document["gateway"]["url"] = json!("http://untrusted.invalid:9");
    document["gateway_socket_override"] = json!("/home/hthprovider20261018/untrusted.sock");
    let mut session = service
        .launch(fixture.uid, lease.clone(), document)
        .await
        .expect("actual root-supervised synthetic HTTP payload");
    let ready = session.ready.clone();
    let mut output = BufReader::new(session.output.take().unwrap());
    let observed = line(&mut output).await;
    let request = upstream.next().await.unwrap_or_else(|error| {
        panic!("actual root-supervised synthetic HTTP request: {error}; payload={observed}")
    });
    assert_eq!(observed["httpCase"], "valid");
    assert_eq!(observed["status"], 200);
    assert_eq!(request.body, BODY);
    let signed = root_receipt(&request);
    signed
        .verify_signature(&SigningKey::from_bytes(&[71; 32]).verifying_key())
        .expect("root-owned per-machine signer");
    assert_eq!(signed.claims.binding, lease.claims.binding);
    assert!(signed.claims.challenge.expires_at - signed.claims.challenge.issued_at <= 15);
    let headers: Vec<_> = request
        .headers
        .into_iter()
        .filter(|(name, _)| name != "x-hearth-root-receipt")
        .collect();
    let expected =
        RootGatewayRequest::from_http(&request.method, &request.path, &headers, &request.body)
            .unwrap();
    let RootReceiptPayload::GatewayRequest {
        request: signed_request,
    } = signed.claims.payload
    else {
        panic!("gateway signature family")
    };
    assert_eq!(signed_request, expected);
    let expected = fixture
        .config
        .runtime_root
        .join(format!(
            "request-{}-e{}",
            ready.handle.run().simple(),
            ready.handle.epoch()
        ))
        .join("gateway.sock");
    let mut envelope = AdmissionEnvelope {
        observed_peer_uid: fixture.uid,
        lease,
        workspace_device: ready.workspace_device,
        workspace_inode: ready.workspace_inode,
        native_admission: None,
        gateway_socket_override: Some(expected.clone()),
    };
    assert_eq!(
        envelope.resolved_gateway_socket(&fixture.config).unwrap(),
        expected
    );
    envelope.gateway_socket_override =
        Some(PathBuf::from("/home/hthprovider20261018/untrusted.sock"));
    assert!(
        envelope.resolved_gateway_socket(&fixture.config).is_err(),
        "untrusted socket path cannot enter protected mapping"
    );
    session.shutdown().await.unwrap();
    let report = session.join().await.unwrap();
    upstream.stop().await;
    assert_eq!(report.status, Status::Stopped);
}
#[tokio::test]
#[ignore = "requires authorized root PID1 fixture, temporary root key and staged fixed HTTP probe"]
async fn root_http_refuses_workload_receipts_duplicate_credentials_and_ambiguous_framing() {
    for case in ["spoof", "duplicate_auth", "transfer_encoding"] {
        let fixture = fixture(case);
        let upstream = Upstream::start(&fixture, false);
        let receipt_key = key(&fixture);
        let service = RootService::open_authenticated(&fixture.config_path, &receipt_key)
            .await
            .unwrap();
        let lease = fixture.lease(45);
        let mut session = service
            .launch(fixture.uid, lease.clone(), fixture.document(&lease))
            .await
            .unwrap();
        let mut output = BufReader::new(session.output.take().unwrap());
        let observed = line(&mut output).await;
        session.shutdown().await.unwrap();
        let report = session.join().await.unwrap();
        let calls = upstream.count.load(Ordering::SeqCst);
        upstream.stop().await;
        assert_eq!(report.status, Status::Stopped);
        assert_eq!(observed["httpCase"], case);
        assert_eq!(calls, 0, "{case} reached upstream before root validation");
        assert!(
            matches!(observed["status"].as_u64(), Some(0 | 400 | 403)),
            "explicit refusal or closed connection, never upstream success"
        );
    }
}
#[tokio::test]
#[ignore = "requires authorized root PID1 fixture, temporary root key and staged fixed HTTP probe"]
async fn root_http_stop_joins_inflight_upstream_and_cannot_reuse_prior_epoch_socket() {
    let fixture = fixture("hold");
    let mut upstream = Upstream::start(&fixture, true);
    let receipt_key = key(&fixture);
    let service = RootService::open_authenticated(&fixture.config_path, &receipt_key)
        .await
        .unwrap();
    let lease = fixture.lease(45);
    let session = service
        .launch(fixture.uid, lease.clone(), fixture.document(&lease))
        .await
        .unwrap();
    let ready = session.ready.clone();
    let request = upstream
        .next()
        .await
        .expect("actual upstream request before gateway shutdown");
    let held = tokio::time::timeout(Duration::from_secs(3), upstream.held.recv())
        .await
        .unwrap()
        .expect("owned upstream socket handoff");
    session.shutdown().await.unwrap();
    let report = tokio::time::timeout(Duration::from_secs(12), session.join())
        .await
        .unwrap()
        .unwrap();
    // into_std bypasses Tokio readiness-cache scheduling: these observations query the kernel now.
    let mut held = held.into_std().unwrap();
    let mut byte = [0u8; 1];
    let read_closed = matches!(std::io::Read::read(&mut held, &mut byte), Ok(0));
    let write_closed =
        std::io::Write::write(&mut held, b"HTTP/1.1 200 OK\r\n\r\n").is_err_and(|error| {
            matches!(
                error.kind(),
                std::io::ErrorKind::BrokenPipe
                    | std::io::ErrorKind::ConnectionReset
                    | std::io::ErrorKind::NotConnected
            )
        });
    drop(held);
    upstream.stop().await;
    assert_eq!(report.status, Status::Stopped);
    assert!(
        report.cleanup.cgroup_empty && report.cleanup.leader_reaped && report.cleanup.ipc_closed
    );
    assert!(
        read_closed && write_closed,
        "root cleanup returned before the kernel upstream peer was fully closed"
    );
    let signed = root_receipt(&request);
    signed
        .verify_signature(&SigningKey::from_bytes(&[71; 32]).verifying_key())
        .unwrap();
    assert_eq!(signed.claims.binding, lease.claims.binding);
    let previous = fixture
        .config
        .runtime_root
        .join(format!(
            "request-{}-e{}",
            ready.handle.run().simple(),
            ready.handle.epoch()
        ))
        .join("gateway.sock");
    assert!(
        !previous.exists(),
        "stopped per-session listener remains reachable"
    );
    let mut next = lease;
    next.claims.binding.run = Uuid::new_v4();
    next.claims.binding.epoch += 1;
    next.claims.binding.state_directory = format!(
        "/home/{}/.local/state/hearth/{}",
        fixture.login, next.claims.binding.run
    );
    let envelope = AdmissionEnvelope {
        observed_peer_uid: fixture.uid,
        lease: next,
        workspace_device: ready.workspace_device,
        workspace_inode: ready.workspace_inode,
        native_admission: None,
        gateway_socket_override: Some(previous),
    };
    assert!(
        envelope.resolved_gateway_socket(&fixture.config).is_err(),
        "prior epoch socket is not authority for a new run"
    );
}
