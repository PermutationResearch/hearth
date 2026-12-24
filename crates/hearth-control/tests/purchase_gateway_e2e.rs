//! Real broker, PostgreSQL and SDK clients; merchants, chains and wallet are local fixtures.
use crate::common;

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;

use axum::http::StatusCode;
use common::TempDir;
use common::harness::Harness;
use hearth_control::auth::SessionKind;
use hearth_control::commerce::{PaymentService, PaymentsConfig};
use hearth_control::wallets::ProofVerifier;
use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader, Lines};
use tokio::process::{Child, ChildStdin, ChildStdout, Command};
use uuid::Uuid;

type TestResult<T> = Result<T, Box<dyn std::error::Error + Send + Sync>>;
fn failure(message: impl Into<String>) -> std::io::Error {
    std::io::Error::other(message.into())
}

struct Peer {
    child: Child,
    input: ChildStdin,
    output: Lines<BufReader<ChildStdout>>,
}
impl Peer {
    fn start(node: &Path, root: &Path) -> TestResult<Self> {
        let mut child = Command::new(node)
            .arg(root.join("adapters/payments/tests/broker-client.mjs"))
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::inherit())
            .kill_on_drop(true)
            .spawn()?;
        let input = child
            .stdin
            .take()
            .ok_or_else(|| failure("missing peer stdin"))?;
        let output = child
            .stdout
            .take()
            .ok_or_else(|| failure("missing peer stdout"))?;
        Ok(Self {
            child,
            input,
            output: BufReader::new(output).lines(),
        })
    }
    async fn read(&mut self) -> TestResult<Value> {
        let line = tokio::time::timeout(Duration::from_secs(180), self.output.next_line())
            .await??
            .ok_or_else(|| failure("SDK fixture exited before replying"))?;
        Ok(serde_json::from_str(&line)?)
    }
    async fn call(&mut self, command: Value) -> TestResult<Value> {
        self.input
            .write_all(format!("{command}\n").as_bytes())
            .await?;
        self.input.flush().await?;
        let response = self.read().await?;
        if response["ok"] != true {
            return Err(failure(format!("SDK assertion: {}", response["error"])).into());
        }
        Ok(response["value"].clone())
    }
    async fn stop(&mut self) -> TestResult<()> {
        if self.child.try_wait()?.is_none() {
            let _ = self.input.write_all(b"{\"op\":\"close\"}\n").await;
            let _ = self.input.shutdown().await;
        }
        match tokio::time::timeout(Duration::from_secs(15), self.child.wait()).await {
            Ok(status) => {
                if status?.success() {
                    Ok(())
                } else {
                    Err(failure("SDK fixture failed").into())
                }
            }
            Err(_) => {
                let stopped = self.child.kill().await;
                let joined = self.child.wait().await;
                stopped?;
                joined?;
                Err(failure("SDK fixture timed out closing; stopped and joined").into())
            }
        }
    }
}

async fn checked(
    h: &Harness,
    token: &str,
    method: &str,
    path: &str,
    body: Value,
) -> TestResult<Value> {
    let (status, value, _) = h.call(method, path, Some(token), Some(body)).await;
    if !status.is_success() {
        return Err(failure(format!("{method} {path}: {status} {value}")).into());
    }
    Ok(value)
}

async fn exercise(
    h: &Harness,
    peer: &mut Peer,
    ready: &Value,
    services: &[PaymentService],
) -> TestResult<Value> {
    let admin = h.login("root-admin").await;
    let alice = h.login("alice").await;
    checked(
        h,
        &admin,
        "POST",
        "/api/v1/teams",
        json!({"slug":"acme","name":"Acme"}),
    )
    .await?;
    checked(
        h,
        &admin,
        "POST",
        "/api/v1/teams/acme/members",
        json!({"email":"alice@example.test","role":"member"}),
    )
    .await?;
    let machine = checked(
        h,
        &alice,
        "POST",
        "/api/v1/teams/acme/machines",
        json!({"name":"dev","image":"ubuntu"}),
    )
    .await?;
    let machine_id: Uuid = serde_json::from_value(machine["id"].clone())?;
    let team_id: Uuid = serde_json::from_value(machine["team_id"].clone())?;
    let person = h
        .app
        .auth
        .authenticate(&alice, SessionKind::Cli)
        .await?
        .user_id()
        .ok_or_else(|| failure("fixture login has no person"))?;
    let thread = Uuid::new_v4();
    // Provider execution is outside this paid-tool test; use a normal idle thread fixture.
    h.db.connect().await.execute("INSERT INTO threads(id,team_id,machine_id,started_by,title,model,profile_digest,workdir) VALUES($1,$2,$3,$4,'Paid tool integration','fixture','fixture','/home/alice')", &[&thread,&team_id,&machine_id,&person]).await?;
    let mut wallets = BTreeMap::new();
    let chains: BTreeSet<_> = services
        .iter()
        .map(PaymentService::chain_id)
        .collect::<Result<_, _>>()?;
    for chain in chains {
        let challenge = checked(
            h,
            &alice,
            "POST",
            "/api/v1/wallets/challenges",
            json!({"address":ready["address"],"chain_id":chain}),
        )
        .await?;
        let signed = peer
            .call(json!({"op":"ownership_proof","message":challenge["message"]}))
            .await?;
        let linked = checked(
            h,
            &alice,
            "POST",
            "/api/v1/wallets/links",
            json!({"challenge_id":challenge["id"],"signature":signed["signature"]}),
        )
        .await?;
        wallets.insert(chain.to_string(), linked["id"].clone());
    }
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let address = listener.local_addr()?;
    let (stop, stopped) = tokio::sync::oneshot::channel();
    let router = h.router.clone();
    let mut server = tokio::spawn(async move {
        axum::serve(listener, router)
            .with_graceful_shutdown(async {
                let _ = stopped.await;
            })
            .await
    });
    let result=async {
        // Approving a purchase is the person's decision: control takes it only
        // from their browser session, whose headers the peer sends to approve.
        let browser_headers=h.browser_headers(&alice).expect("alice signed in");
        let context=json!({"control_url":format!("http://{address}"),"token":alice,"browser_headers":browser_headers,"thread":thread,"wallets":wallets});
        let mut browser=context.clone(); browser["op"]=json!("browser");
        let browser=peer.call(browser).await?;
        let mut mcp=context; mcp["op"]=json!("mcp");
        let mcp=peer.call(mcp).await?;
        if browser["completed"].as_array().map(Vec::len)!=Some(4) || mcp["completed"].as_array().map(Vec::len)!=Some(4) {
            return Err(failure("all four protocol/mode combinations must complete through both public seams").into());
        }
        let (status,_,_)=h.call("POST",&format!("/mcp/{thread}"),None,Some(json!({"jsonrpc":"2.0","id":1,"method":"tools/list","params":{}}))).await;
        if status!=StatusCode::UNAUTHORIZED { return Err(failure("MCP requires an account session").into()); }
        Ok::<_,Box<dyn std::error::Error+Send+Sync>>(json!({"browser":browser,"mcp":mcp}))
    }.await;
    let _ = stop.send(());
    let server_result = match tokio::time::timeout(Duration::from_secs(80), &mut server).await {
        Ok(joined) => joined
            .map_err(|e| failure(e.to_string()))?
            .map_err(|e| failure(e.to_string())),
        Err(_) => {
            server.abort();
            let _ = server.await;
            Err(failure("test HTTP server shutdown timed out"))
        }
    };
    let value = result?;
    server_result?;
    Ok(value)
}

async fn run(peer: &mut Peer, node: &Path, root: &Path) -> TestResult<Value> {
    let ready = peer.read().await?;
    if ready["ready"] != true {
        return Err(failure("fixture did not announce readiness").into());
    }
    let services: Vec<PaymentService> = serde_json::from_value(ready["services"].clone())?;
    let combinations: BTreeSet<_> = services
        .iter()
        .map(|s| (s.mode.as_str(), s.protocol.as_str()))
        .collect();
    if combinations
        != BTreeSet::from([
            ("direct", "x402"),
            ("retail", "x402"),
            ("direct", "mpp"),
            ("retail", "mpp"),
        ])
        || services.len() != 4
    {
        return Err(failure("fixture must supply all four protocol/mode combinations").into());
    }
    let temporary = TempDir::new();
    let environment = ready["environment"]
        .as_object()
        .ok_or_else(|| failure("fixture environment is absent"))?;
    let mut contents = String::new();
    for (key, value) in environment {
        let value = value
            .as_str()
            .ok_or_else(|| failure("fixture environment is not text"))?;
        if key.is_empty()
            || !key
                .bytes()
                .all(|b| b.is_ascii_uppercase() || b.is_ascii_digit() || b == b'_')
            || value.contains(['\n', '\r', '\''])
        {
            return Err(failure("invalid test-only environment entry").into());
        }
        contents.push_str(&format!("{key}='{value}'\n"));
    }
    let environment_path = temporary.0.join("sdk.env");
    std::fs::write(&environment_path, contents)?;
    let mut payments = PaymentsConfig::new(
        node.to_owned(),
        vec![
            format!("--env-file={}", environment_path.display()),
            root.join("adapters/payments/src/helper-cli.ts")
                .to_string_lossy()
                .into_owned(),
        ],
        services.clone(),
    );
    payments.allow_loopback = true;
    let proof = ProofVerifier::new(
        node.to_owned(),
        vec![
            root.join("adapters/payments/src/wallet-proof-cli.ts")
                .to_string_lossy()
                .into_owned(),
        ],
    );
    let h = Harness::with_payments_and_wallet_proof(payments.clone(), proof.clone()).await;
    let result = exercise(&h, peer, &ready, &services).await;
    let payment_shutdown = payments.shutdown().await;
    let proof_shutdown = proof.shutdown().await;
    h.db.drop_db().await;
    let value = result?;
    payment_shutdown?;
    proof_shutdown?;
    Ok(value)
}

#[tokio::test]
async fn direct_and_retail_payments_cross_real_broker_sdk_wallet_and_paid_mcp_boundaries() {
    let node=PathBuf::from(std::env::var("HEARTH_TEST_NODE").expect("set HEARTH_TEST_NODE to an absolute Node24+ executable and install adapters/payments production dependencies"));
    let root = Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .unwrap()
        .parent()
        .unwrap();
    let mut peer = Peer::start(&node, root).expect("start local SDK fixture peer");
    let result = run(&mut peer, &node, root).await;
    let joined = peer.stop().await;
    assert!(
        result.is_ok(),
        "cross-language paid-tool journey: {result:?}"
    );
    assert!(joined.is_ok(), "test peer shutdown: {joined:?}");
}
