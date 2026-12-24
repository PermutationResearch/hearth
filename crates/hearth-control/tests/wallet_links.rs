//! Ownership-only wallet links through the served API and a mock offline verifier.
use crate::common;

use std::time::Duration;

use axum::http::StatusCode;
use common::harness::{Harness, ORIGIN};
use hearth_control::auth::SessionKind;
use hearth_control::wallets::{self, ChallengeRequest, LinkRequest, ProofVerifier};
use serde_json::{Value, json};

const ADDRESS: &str = "0x1111111111111111111111111111111111111111";

fn verifier(script: &str) -> ProofVerifier {
    ProofVerifier::new("/usr/bin/python3".into(), vec!["-c".into(), script.into()])
}

fn accepted_proof() -> ProofVerifier {
    // Genuine EOA recovery is tested by the payment SDK suite. This is the external seam.
    verifier(
        "import json,sys; p=json.load(sys.stdin); print(json.dumps({'valid':p['signature']=='fixture:'+p['message']}))",
    )
}

async fn enabled() -> Harness {
    Harness::with_wallet_proof(accepted_proof()).await
}

async fn issue(h: &Harness, token: &str) -> Value {
    let (status, issued, _) = h
        .call(
            "POST",
            "/api/v1/wallets/challenges",
            Some(token),
            Some(json!({"address":ADDRESS,"chain_id":8453})),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{issued}");
    issued
}

fn proof(issued: &Value) -> Value {
    json!({"challenge_id":issued["id"],"signature":format!("fixture:{}",issued["message"].as_str().unwrap())})
}

#[tokio::test]
async fn configured_wallet_link_is_personal_one_use_and_grants_no_spending() {
    let h = enabled().await;
    let alice = h.login("alice").await;
    let bob = h.login("bob").await;
    let issued = issue(&h, &alice).await;
    let message = issued["message"].as_str().unwrap();
    let who = h
        .app
        .auth
        .authenticate(&alice, SessionKind::Cli)
        .await
        .unwrap();
    assert!(message.contains(ORIGIN));
    assert!(message.contains(&who.user_id().unwrap().to_string()));
    assert!(message.contains(ADDRESS) && message.contains("eip155:8453"));
    assert!(message.contains("does not authorize spending"));
    let another = issue(&h, &alice).await;
    assert_ne!(
        issued["message"], another["message"],
        "each ownership proof gets a fresh nonce"
    );
    let (status, _, _) = h
        .call(
            "POST",
            "/api/v1/wallets/links",
            Some(&bob),
            Some(proof(&issued)),
        )
        .await;
    assert_eq!(
        status,
        StatusCode::FORBIDDEN,
        "another person cannot consume the challenge"
    );
    let (status, linked, _) = h
        .call(
            "POST",
            "/api/v1/wallets/links",
            Some(&alice),
            Some(proof(&issued)),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{linked}");
    let (_, own, _) = h.call("GET", "/api/v1/wallets", Some(&alice), None).await;
    assert_eq!(own, json!({"available":true,"wallets":[linked.clone()]}));
    let (_, other, _) = h.call("GET", "/api/v1/wallets", Some(&bob), None).await;
    assert_eq!(other["wallets"], json!([]));
    let (status, _, _) = h
        .call(
            "POST",
            "/api/v1/wallets/links",
            Some(&alice),
            Some(proof(&issued)),
        )
        .await;
    assert_eq!(
        status,
        StatusCode::FORBIDDEN,
        "a signature cannot consume the nonce again"
    );
    let path = format!("/api/v1/wallets/{}", linked["id"].as_str().unwrap());
    assert_eq!(
        h.call("DELETE", &path, Some(&bob), None).await.0,
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        h.call("DELETE", &path, Some(&alice), None).await.0,
        StatusCode::OK
    );
    assert_eq!(
        h.call("GET", "/api/v1/wallets", Some(&alice), None).await.1["wallets"],
        json!([])
    );
    let db = h.db.connect().await;
    let count: i64 = db
        .query_one("SELECT count(*) FROM commerce_allowances", &[])
        .await
        .unwrap()
        .get(0);
    assert_eq!(count, 0, "ownership alone grants no payment allowance");
    drop(db);
    h.db.drop_db().await;
}

#[tokio::test]
async fn invalid_or_expired_proofs_do_not_link_an_account() {
    let h = enabled().await;
    let alice = h.login("alice").await;
    let issued = issue(&h, &alice).await;
    let (status, _, _) = h
        .call(
            "POST",
            "/api/v1/wallets/links",
            Some(&alice),
            Some(json!({"challenge_id":issued["id"],"signature":"wrong message"})),
        )
        .await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    let db = h.db.connect().await;
    db.execute(
        "UPDATE wallet_link_challenges SET expires_at=1 WHERE id=$1::text::uuid",
        &[&issued["id"].as_str().unwrap()],
    )
    .await
    .unwrap();
    drop(db);
    assert_eq!(
        h.call(
            "POST",
            "/api/v1/wallets/links",
            Some(&alice),
            Some(proof(&issued))
        )
        .await
        .0,
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        h.call("GET", "/api/v1/wallets", Some(&alice), None).await.1["wallets"],
        json!([])
    );
    h.db.drop_db().await;
}

#[tokio::test]
async fn unconfigured_wallet_linking_and_browser_mutations_remain_closed() {
    let h = Harness::new().await;
    let alice = h.login("alice").await;
    assert_eq!(
        h.call("GET", "/api/v1/wallets", None, None).await.0,
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(
        h.call("GET", "/api/v1/wallets", Some(&alice), None).await.1["available"],
        false
    );
    assert_eq!(
        h.call(
            "POST",
            "/api/v1/wallets/challenges",
            Some(&alice),
            Some(json!({"address":ADDRESS,"chain_id":8453}))
        )
        .await
        .0,
        StatusCode::FORBIDDEN
    );
    let (_, cookie, _) = h.web_login("alice", "/chat").await;
    let cookie = cookie.split(';').next().unwrap();
    assert_eq!(
        h.send(
            "POST",
            "/api/v1/wallets/challenges",
            &[("cookie", cookie), ("origin", ORIGIN)],
            Some(json!({"address":ADDRESS,"chain_id":8453}))
        )
        .await
        .0,
        StatusCode::FORBIDDEN
    );
    h.db.drop_db().await;
}

#[tokio::test]
async fn malformed_accounts_and_server_side_message_substitution_are_rejected() {
    let h = enabled().await;
    let alice = h.login("alice").await;
    assert_eq!(
        h.call(
            "POST",
            "/api/v1/wallets/challenges",
            Some(&alice),
            Some(json!({"address":"not an account","chain_id":8453}))
        )
        .await
        .0,
        StatusCode::BAD_REQUEST
    );
    let issued = issue(&h, &alice).await;
    let mut substituted = proof(&issued);
    substituted["message"] = json!("client-provided ownership text");
    assert_eq!(
        h.call(
            "POST",
            "/api/v1/wallets/links",
            Some(&alice),
            Some(substituted)
        )
        .await
        .0,
        StatusCode::UNPROCESSABLE_ENTITY
    );
    h.db.drop_db().await;
}

#[tokio::test]
async fn verifier_errors_and_malformed_output_are_infrastructure_failures() {
    for script in [
        "import sys;sys.stdin.read();sys.exit(7)",
        "import sys;sys.stdin.read();print('not json')",
        "import sys;sys.stdin.read();print('x'*2048)",
    ] {
        assert!(
            verifier(script)
                .verify(ADDRESS, "ownership", "signature")
                .await
                .is_err(),
            "helper errors cannot become verified ownership"
        );
    }
    assert!(
        !accepted_proof()
            .verify(ADDRESS, "ownership", "wrong")
            .await
            .unwrap()
    );
}

#[tokio::test]
async fn timeout_terminates_and_joins_the_owned_verifier() {
    let dir = common::TempDir::new();
    let pid_file = dir.0.join("pid");
    let script = format!(
        "import os,pathlib,sys,time;pathlib.Path({}).write_text(str(os.getpid()));sys.stdin.read();time.sleep(60)",
        serde_json::to_string(&pid_file.to_str().unwrap()).unwrap()
    );
    let result = tokio::time::timeout(
        Duration::from_secs(15),
        verifier(&script).verify(ADDRESS, "ownership", "signature"),
    )
    .await
    .expect("bounded verification must complete");
    assert!(result.is_err());
    let pid = std::fs::read_to_string(pid_file).unwrap();
    let exists = tokio::process::Command::new("/bin/kill")
        .arg("-0")
        .arg(pid)
        .stderr(std::process::Stdio::null())
        .status()
        .await
        .unwrap();
    assert!(
        !exists.success(),
        "the verification child must be gone before the API returns"
    );
}

#[tokio::test]
async fn cancelled_request_stops_its_child_and_verifier_shutdown_joins_the_job() {
    let dir = common::TempDir::new();
    let pid_file = dir.0.join("cancelled-pid");
    let script = format!(
        "import os,pathlib,sys,time;pathlib.Path({}).write_text(str(os.getpid()));sys.stdin.read();time.sleep(60)",
        serde_json::to_string(&pid_file.to_str().unwrap()).unwrap()
    );
    let verifier = verifier(&script);
    let request_verifier = verifier.clone();
    let request = tokio::spawn(async move {
        request_verifier
            .verify(ADDRESS, "ownership", "signature")
            .await
    });
    let pid = tokio::time::timeout(Duration::from_secs(3), async {
        loop {
            if let Ok(pid) = std::fs::read_to_string(&pid_file) {
                break pid;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("helper must start before aborting the request");
    request.abort();
    assert!(request.await.unwrap_err().is_cancelled());
    // Cancellation itself must stop the helper, even while the service remains available.
    tokio::time::timeout(Duration::from_secs(3), async {
        loop {
            let exists = tokio::process::Command::new("/bin/kill")
                .args(["-0", &pid])
                .stderr(std::process::Stdio::null())
                .status()
                .await
                .unwrap();
            if !exists.success() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("dropping the request must cancel and reap its child");
    verifier.shutdown().await.unwrap();
    assert!(
        verifier
            .verify(ADDRESS, "ownership", "signature")
            .await
            .is_err()
    );
    let exists = tokio::process::Command::new("/bin/kill")
        .args(["-0", &pid])
        .stderr(std::process::Stdio::null())
        .status()
        .await
        .unwrap();
    assert!(
        !exists.success(),
        "shutdown must finish joining verifier work"
    );
}

#[tokio::test]
async fn proof_verification_does_not_hold_a_database_pool_connection() {
    let h = enabled().await;
    let alice = h.login("alice").await;
    let who = h
        .app
        .auth
        .authenticate(&alice, SessionKind::Cli)
        .await
        .unwrap();
    let pool = hearth_control::db::pool(&h.db.url, 1).unwrap();
    let issued = wallets::challenge(
        &pool,
        &who,
        ORIGIN,
        ChallengeRequest {
            address: ADDRESS.into(),
            chain_id: 8453,
        },
    )
    .await
    .unwrap();
    let signature = format!("fixture:{}", issued.message);
    let result = tokio::time::timeout(
        Duration::from_secs(3),
        wallets::link(
            &pool,
            &who,
            &accepted_proof(),
            LinkRequest {
                challenge_id: issued.id,
                signature,
            },
        ),
    )
    .await
    .expect("one-connection pools must not deadlock");
    assert!(result.is_ok());
    drop(pool);
    h.db.drop_db().await;
}

#[tokio::test]
async fn wallet_verifiers_are_bounded_and_queued_requests_resume() {
    let dir = common::TempDir::new();
    let script = r#"import json,os,sys,time
p=sys.argv[1]
with open(os.path.join(p,str(os.getpid())), 'w') as f: f.write('started')
while not os.path.exists(os.path.join(p,'release')): time.sleep(0.01)
print(json.dumps({'valid':True}))"#;
    let verifier = ProofVerifier::new(
        "/usr/bin/python3".into(),
        vec!["-c".into(), script.into(), dir.0.display().to_string()],
    );
    let mut requests = tokio::task::JoinSet::new();
    for _ in 0..32 {
        let v = verifier.clone();
        requests.spawn(async move { v.verify(ADDRESS, "ownership", "signature").await });
    }
    let starts = || {
        std::fs::read_dir(&dir.0)
            .unwrap()
            .filter_map(Result::ok)
            .filter(|entry| entry.file_name() != "release")
            .count()
    };
    let reached = tokio::time::timeout(Duration::from_secs(8), async {
        while starts() < 32 {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .is_ok();
    let v = verifier.clone();
    requests.spawn(async move { v.verify(ADDRESS, "ownership", "signature").await });
    let cancelled_verifier = verifier.clone();
    let cancelled = tokio::spawn(async move {
        cancelled_verifier
            .verify(ADDRESS, "ownership", "signature")
            .await
    });
    tokio::time::sleep(Duration::from_millis(100)).await;
    cancelled.abort();
    assert!(cancelled.await.unwrap_err().is_cancelled());
    tokio::time::sleep(Duration::from_secs(1)).await;
    let active_before_release = starts();
    std::fs::write(dir.0.join("release"), "go").unwrap();
    let mut completed = 0;
    let mut failures = Vec::new();
    while let Some(result) = requests.join_next().await {
        match result {
            Ok(Ok(true)) => completed += 1,
            other => failures.push(format!("{other:?}")),
        }
    }
    verifier.shutdown().await.unwrap();
    assert_eq!(
        starts(),
        33,
        "the cancelled queued request must not start a verifier"
    );
    assert!(reached, "the first 32 verifiers did not start in time");
    assert_eq!(
        active_before_release, 32,
        "an additional verifier started while all slots were occupied"
    );
    assert_eq!(
        completed, 33,
        "all queued requests must complete: {failures:?}"
    );
}
