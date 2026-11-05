//! Real SSH transport with a test-owned guest runner surrogate.
mod common;

use common::{TempDir, sshd::Served};
use hearth_control::{
    sshca::SshCa,
    sshexec::{AgentKey, SshTarget},
};
use std::{process::Command, time::Duration};
use tokio::sync::watch;

struct Fixture {
    _dir: TempDir,
    _server: Served,
    key: AgentKey,
    target: SshTarget,
}
impl Fixture {
    async fn new(behavior: &str) -> Self {
        let dir = TempDir::new();
        let ca = SshCa::ensure(&dir.0.join("ca")).unwrap();
        let key = AgentKey::ensure(&dir.0.join("agent")).unwrap();
        let host = AgentKey::ensure(&dir.0.join("host")).unwrap();
        let certificate = ca
            .sign(
                &key.public_key().unwrap(),
                "script-test",
                "machine.alice",
                1,
                None,
            )
            .await
            .unwrap()
            .certificate;
        std::fs::write(dir.0.join("principals"), "machine.alice\n").unwrap();
        let script = dir.0.join("surrogate.sh");
        std::fs::write(&script, format!("#!/bin/sh\n{behavior}\n")).unwrap();
        let config = dir.0.join("sshd_config");
        std::fs::write(&config, format!("HostKey {0}/host\nTrustedUserCAKeys {0}/ca.pub\nAuthorizedPrincipalsFile {0}/principals\nAuthorizedKeysFile none\nPubkeyAuthentication yes\nPasswordAuthentication no\nKbdInteractiveAuthentication no\nUsePAM no\nStrictModes no\nLogLevel ERROR\nForceCommand /bin/sh {1}\n", dir.0.display(), script.display())).unwrap();
        let server = Served::start(&config, &dir.0.join("sshd.log"));
        let user = String::from_utf8(Command::new("id").arg("-un").output().unwrap().stdout)
            .unwrap()
            .trim()
            .to_owned();
        let target = SshTarget {
            addr: server.addr,
            user,
            host_key: host.public_key().unwrap(),
            certificate,
        };
        Self {
            _dir: dir,
            _server: server,
            key,
            target,
        }
    }
}

#[tokio::test]
async fn runner_transport_uses_the_fixed_guest_entrypoint_and_delivers_the_request() {
    let f = Fixture::new("case \"$SSH_ORIGINAL_COMMAND\" in *'/usr/local/libexec/hearth-script 134217728'*) cat ;; *) exit 8 ;; esac").await;
    let (_cancel, mut cancelled) = watch::channel(false);
    let request = br#"{"op":"start","cell_id":42}"#.to_vec();
    let response = f
        .key
        .run_script_runner(&f.target, request, Duration::from_secs(20), &mut cancelled)
        .await
        .unwrap();
    assert_eq!(response, serde_json::json!({"op": "start", "cell_id": 42}));
}

#[tokio::test]
async fn runner_transport_keeps_a_response_larger_than_the_normal_ssh_limit() {
    let f = Fixture::new("cat >/dev/null; printf '{\"data\":\"'; head -c 5242880 /dev/zero | tr '\\000' x; printf '\"}'").await;
    let (_cancel, mut cancelled) = watch::channel(false);
    let response = f
        .key
        .run_script_runner(
            &f.target,
            b"{}".to_vec(),
            Duration::from_secs(20),
            &mut cancelled,
        )
        .await
        .unwrap();
    assert_eq!(response["data"].as_str().unwrap().len(), 5 * 1024 * 1024);
}

#[tokio::test]
async fn runner_transport_carries_a_large_request_and_response() {
    let f = Fixture::new("cat").await;
    let (_cancel, mut cancelled) = watch::channel(false);
    let request =
        serde_json::to_vec(&serde_json::json!({"data":"x".repeat(13 * 1024 * 1024)})).unwrap();
    let response = f
        .key
        .run_script_runner(&f.target, request, Duration::from_secs(30), &mut cancelled)
        .await
        .unwrap();
    assert_eq!(response["data"].as_str().unwrap().len(), 13 * 1024 * 1024);
}

#[tokio::test]
async fn runner_transport_rejects_requests_above_its_limit() {
    let f = Fixture::new("cat").await;
    let (_cancel, mut cancelled) = watch::channel(false);
    let result = f
        .key
        .run_script_runner(
            &f.target,
            vec![b'x'; 24 * 1024 * 1024 + 1],
            Duration::from_secs(20),
            &mut cancelled,
        )
        .await;
    assert!(matches!(result, Err(hearth_control::Error::Invalid(_))));
}

#[tokio::test]
async fn runner_transport_keeps_a_response_above_sixteen_mib() {
    let f = Fixture::new("cat >/dev/null; printf '{\"data\":\"'; head -c 18874368 /dev/zero | tr '\\000' x; printf '\"}'").await;
    let (_cancel, mut cancelled) = watch::channel(false);
    let response = f
        .key
        .run_script_runner(
            &f.target,
            b"{}".to_vec(),
            Duration::from_secs(30),
            &mut cancelled,
        )
        .await
        .unwrap();
    assert_eq!(response["data"].as_str().unwrap().len(), 18 * 1024 * 1024);
}

#[tokio::test]
async fn runner_transport_rejects_a_truncated_response_even_if_its_prefix_is_json() {
    let f =
        Fixture::new("cat >/dev/null; printf '{}'; head -c 33554432 /dev/zero | tr '\\000' ' '")
            .await;
    let (_cancel, mut cancelled) = watch::channel(false);
    assert!(
        f.key
            .run_script_runner(
                &f.target,
                b"{}".to_vec(),
                Duration::from_secs(20),
                &mut cancelled
            )
            .await
            .is_err()
    );
}

#[tokio::test]
async fn runner_transport_rejects_a_failed_process_with_valid_json() {
    let f = Fixture::new("cat >/dev/null; printf '{}'; exit 7").await;
    let (_cancel, mut cancelled) = watch::channel(false);
    assert!(
        f.key
            .run_script_runner(
                &f.target,
                b"{}".to_vec(),
                Duration::from_secs(20),
                &mut cancelled
            )
            .await
            .is_err()
    );
}

#[tokio::test]
async fn runner_transport_rejects_a_response_when_input_was_not_delivered() {
    let f = Fixture::new("exec 0<&-; printf '{}'").await;
    let (_cancel, mut cancelled) = watch::channel(false);
    let request = vec![b'x'; 24 * 1024 * 1024];
    assert!(
        f.key
            .run_script_runner(&f.target, request, Duration::from_secs(20), &mut cancelled)
            .await
            .is_err()
    );
}

#[cfg(feature = "script-exec")]
#[tokio::test]
async fn verified_runner_rejects_a_proposal_with_a_mismatched_event() {
    use hearth_script_experiment::protocol::{ValidatedResponse, execute};
    let request =
        br#"{"op":"start","cell_id":42,"fuel":100,"source":"call search {}\nreturn"}"#.to_vec();
    let mut reply: serde_json::Value = serde_json::from_slice(&execute(&request).unwrap()).unwrap();
    let serve = |value: &serde_json::Value| {
        format!(
            "cat >/dev/null; printf %s {}",
            hearth_control::sshexec::quote(&value.to_string())
        )
    };
    let f = Fixture::new(&serve(&reply)).await;
    let (_cancel, mut cancelled) = watch::channel(false);
    let verified = f
        .key
        .run_verified_script_runner(
            &f.target,
            request.clone(),
            42,
            Duration::from_secs(20),
            &mut cancelled,
        )
        .await
        .unwrap();
    assert!(matches!(verified, ValidatedResponse::Call { .. }));
    reply["event"]["name"] = serde_json::json!("archive");
    let f = Fixture::new(&serve(&reply)).await;
    assert!(
        f.key
            .run_verified_script_runner(
                &f.target,
                request.clone(),
                42,
                Duration::from_secs(20),
                &mut cancelled
            )
            .await
            .is_err()
    );
    assert!(
        f.key
            .run_verified_script_runner(
                &f.target,
                request,
                43,
                Duration::from_secs(20),
                &mut cancelled
            )
            .await
            .is_err()
    );
}
