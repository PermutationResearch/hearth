use crate::common;

use common::{TempDir, sshd::TestSshd};
use hearth_control::{
    sshca::SshCa,
    sshexec::{AgentKey, SshTarget, group_script},
};
use std::time::Duration;
use tokio::sync::watch;

struct Fixture {
    dir: TempDir,
    sshd: TestSshd,
    key: AgentKey,
    target: SshTarget,
}
impl Fixture {
    async fn new(short: bool) -> Self {
        let dir = TempDir::new();
        let ca = SshCa::ensure(&dir.0.join("ca")).unwrap();
        let key = AgentKey::ensure(&dir.0.join("agent")).unwrap();
        let sshd = TestSshd::start(&dir.0.join("ca.pub"));
        sshd.allow("machine");
        let certificate = if short {
            let path = dir.0.join("short.pub");
            std::fs::write(&path, key.public_key().unwrap()).unwrap();
            let status = std::process::Command::new("ssh-keygen")
                .args(["-q", "-s"])
                .arg(dir.0.join("ca"))
                .args(["-I", "expiry-test", "-n", "machine.alice", "-V", "-1m:+4s"])
                .arg(&path)
                .status()
                .unwrap();
            assert!(status.success());
            std::fs::read_to_string(dir.0.join("short-cert.pub")).unwrap()
        } else {
            ca.sign(
                &key.public_key().unwrap(),
                "limit-test",
                "machine.alice",
                1,
                None,
            )
            .await
            .unwrap()
            .certificate
        };
        let target = SshTarget {
            addr: sshd.addr,
            user: sshd.user.clone(),
            host_key: sshd.host_key.clone(),
            certificate,
        };
        Self {
            dir,
            sshd,
            key,
            target,
        }
    }
}

#[tokio::test]
async fn stderr_without_a_marker_is_capped_across_first_line_and_remaining_bytes() {
    let f = Fixture::new(false).await;
    let (_cancel, mut cancelled) = watch::channel(false);
    let n = 4 * 1024 * 1024 + 1234;
    let out = f
        .key
        .run(
            &f.target,
            &format!("head -c {n} /dev/zero >&2; printf '\\nextra' >&2"),
            None,
            Duration::from_secs(10),
            &mut cancelled,
        )
        .await
        .unwrap();
    assert_eq!(out.status, Some(0));
    assert_eq!(
        out.stderr.len(),
        4 * 1024 * 1024,
        "the marker probe shares the total output cap"
    );
    assert_eq!(out.dropped, 1240);
    assert!(!out.group_started);
}

#[tokio::test]
async fn invalid_process_group_markers_are_retained_as_stderr() {
    let f = Fixture::new(false).await;
    let (_cancel, mut cancelled) = watch::channel(false);
    let out = f
        .key
        .run(
            &f.target,
            "printf 'hearth-pgid=-1\\n' >&2",
            None,
            Duration::from_secs(10),
            &mut cancelled,
        )
        .await
        .unwrap();
    assert_eq!(out.status, Some(0));
    assert!(
        !out.group_started,
        "only positive non-system group IDs are accepted"
    );
    assert_eq!(out.stderr, b"hearth-pgid=-1\n");
}

#[tokio::test]
async fn cancellation_keeps_cleanup_authority_after_the_certificate_expires() {
    let f = Fixture::new(true).await;
    let pidfile = f.dir.0.join("owned-pgid");
    let command = format!(
        "printf '%s' $$ > {}; exec sleep 30",
        hearth_control::sshexec::quote(pidfile.to_str().unwrap())
    );
    let (cancel, mut cancelled) = watch::channel(false);
    let cancel_task = tokio::spawn(async move {
        tokio::time::sleep(Duration::from_secs(6)).await;
        cancel.send(true).unwrap();
    });
    let output = f
        .key
        .run(
            &f.target,
            &group_script(f.sshd.work().to_str().unwrap(), &command),
            None,
            Duration::from_secs(20),
            &mut cancelled,
        )
        .await
        .unwrap();
    cancel_task.await.unwrap();
    assert!(
        output.cancelled && output.group_started,
        "fixture must start before certificate expiry: {output:?}"
    );
    let pgid = std::fs::read_to_string(&pidfile).unwrap();
    let alive = std::process::Command::new("kill")
        .args(["-0", "--", &format!("-{pgid}")])
        .output()
        .unwrap()
        .status
        .success();
    // Always clean the owned process group, including on the deliberately RED run.
    let _ = std::process::Command::new("kill")
        .args(["-KILL", "--", &format!("-{pgid}")])
        .output();
    assert!(
        !alive,
        "cleanup must not need a fresh login with the expired certificate"
    );
}

#[tokio::test]
async fn cancelled_file_tools_preserve_the_typed_cancel_outcome() {
    let f = Fixture::new(false).await;
    let (_cancel, mut cancelled) = watch::channel(true);
    let output = hearth_control::tools::run_machine_tool(
        &common::permit(),
        &f.key,
        &f.target,
        f.sshd.work().to_str().unwrap(),
        "read_file",
        &serde_json::json!({"path":"not-read"}),
        &mut cancelled,
    )
    .await;
    assert!(
        output.cancelled,
        "a canceled read must not become an ordinary error: {output:?}"
    );
}

#[tokio::test]
async fn read_file_refuses_a_pipe_instead_of_taking_its_data() {
    let f = Fixture::new(false).await;
    let made = std::process::Command::new("mkfifo")
        .arg(f.sshd.work().join("pipe"))
        .status()
        .unwrap();
    assert!(made.success());
    let (_cancel, mut cancelled) = watch::channel(false);
    let output = tokio::time::timeout(
        Duration::from_secs(20),
        hearth_control::tools::run_machine_tool(
            &common::permit(),
            &f.key,
            &f.target,
            f.sshd.work().to_str().unwrap(),
            "read_file",
            &serde_json::json!({"path": "pipe"}),
            &mut cancelled,
        ),
    )
    .await
    .expect("reading a pipe must not wait for a writer");
    assert!(
        output.is_error && output.text.contains("not a regular file"),
        "{output:?}"
    );
}

#[tokio::test]
async fn timed_out_mutations_require_reconciliation_even_after_group_cleanup() {
    let f = Fixture::new(false).await;
    let (_cancel, mut cancelled) = watch::channel(false);
    let output = hearth_control::tools::run_machine_tool(
        &common::permit(),
        &f.key,
        &f.target,
        f.sshd.work().to_str().unwrap(),
        "bash",
        &serde_json::json!({"command":"exec sleep 30", "timeout_secs":1}),
        &mut cancelled,
    )
    .await;
    assert!(
        output.is_error,
        "the timed-out mutation must fail: {output:?}"
    );
    assert!(
        output.text.contains("reconciliation required:"),
        "stopping the process group cannot prove which effects already happened: {output:?}"
    );
}
