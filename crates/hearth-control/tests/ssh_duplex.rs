//! Actual certificate-authenticated OpenSSH transport with a test-owned relay surrogate.
//! ForceCommand belongs only to this sshd fixture; production has no custom-command seam.
use crate::common;

use common::TempDir;
use common::sshd::Served;
use hearth_control::sshca::SshCa;
use hearth_control::sshexec::{AgentKey, GUEST_RELAY_COMMAND, RELAY_STDERR_BYTES, SshTarget};
use std::process::Command;
use std::time::Duration;
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};

struct Fixture {
    _dir: TempDir,
    _server: Served,
    key: AgentKey,
    target: SshTarget,
}

impl Fixture {
    async fn new(stream: bool, principal: &str) -> Self {
        let dir = TempDir::new();
        let ca = SshCa::ensure(&dir.0.join("ca")).unwrap();
        let key = AgentKey::ensure(&dir.0.join("agent")).unwrap();
        let certificate = ca
            .sign(
                &key.public_key().unwrap(),
                "duplex-test",
                principal,
                1,
                None,
            )
            .await
            .unwrap()
            .certificate;
        let host = AgentKey::ensure(&dir.0.join("host")).unwrap();
        std::fs::write(dir.0.join("principals"), "machine.alice\n").unwrap();
        let script = dir.0.join("surrogate.sh");
        let behavior = if stream {
            // Larger than the old run() collector's 4 MiB ceiling, with stderr
            // exceeding a pipe buffer before reading input: the drain must run concurrently.
            "head -c 131072 /dev/zero >&2\ncat\nexit 23\n"
        } else {
            "exec cat\n"
        };
        std::fs::write(
            &script,
            format!("printf '%s\\n' \"$SSH_ORIGINAL_COMMAND\"\n{behavior}"),
        )
        .unwrap();
        let config = dir.0.join("sshd_config");
        std::fs::write(
            &config,
            format!(
                "HostKey {}/host\n\
                 TrustedUserCAKeys {}/ca.pub\nAuthorizedPrincipalsFile {}/principals\n\
                 AuthorizedKeysFile none\nPubkeyAuthentication yes\nPasswordAuthentication no\n\
                 KbdInteractiveAuthentication no\nUsePAM no\nStrictModes no\nLogLevel ERROR\n\
                 ForceCommand /bin/sh {}\n",
                dir.0.display(),
                dir.0.display(),
                dir.0.display(),
                script.display(),
            ),
        )
        .unwrap();
        // A port this fixture holds, so no test alongside can take it.
        let server = Served::start(&config, &dir.0.join("sshd.log"));
        let addr = server.addr;
        let user = String::from_utf8(Command::new("id").arg("-un").output().unwrap().stdout)
            .unwrap()
            .trim()
            .to_owned();
        Self {
            target: SshTarget {
                addr,
                user,
                host_key: host.public_key().unwrap(),
                certificate,
            },
            _dir: dir,
            _server: server,
            key,
        }
    }
}

async fn ready(output: tokio::process::ChildStdout) -> BufReader<tokio::process::ChildStdout> {
    let mut output = BufReader::new(output);
    let mut line = String::new();
    tokio::time::timeout(Duration::from_secs(10), output.read_line(&mut line))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        GUEST_RELAY_COMMAND,
        "/usr/local/libexec/hearth-guest-launcher relay --socket /run/hearth-provider/control.sock"
    );
    assert_eq!(
        line.trim_end(),
        GUEST_RELAY_COMMAND,
        "only the fixed root-managed helper and socket may be selected"
    );
    output
}

#[tokio::test]
async fn duplex_streams_uncapped_stdout_while_draining_bounded_stderr() {
    let f = Fixture::new(true, "machine.alice").await;
    let mut relay = f.key.open_guest_relay(&f.target).await.unwrap();
    let mut output = ready(relay.take_stdout().unwrap()).await;
    let mut input = relay.take_stdin().unwrap();
    // Interleave writes and reads without spawning an unowned writer task.
    let expected = vec![b'x'; 4 * 1024 * 1024 + 513];
    let mut actual = Vec::new();
    tokio::time::timeout(Duration::from_secs(15), async {
        let expected_input = &expected;
        let write = async move {
            input.write_all(expected_input).await.unwrap();
            input.shutdown().await.unwrap();
            // ChildStdin shutdown need not close its descriptor. The remote
            // surrogate finishes only after actual pipe EOF, as a relay would.
            drop(input);
        };
        let read = async {
            output.read_to_end(&mut actual).await.unwrap();
        };
        tokio::join!(write, read);
    })
    .await
    .unwrap();
    assert_eq!(
        actual, expected,
        "stdout is the live protocol, never a capped collector"
    );
    let exit = tokio::time::timeout(Duration::from_secs(5), relay.wait())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(exit.status, Some(23));
    assert!(!exit.stop_requested);
    assert_eq!(exit.stderr.len(), RELAY_STDERR_BYTES);
    assert_eq!(exit.dropped, 131072 - RELAY_STDERR_BYTES);
    assert!(!exit.stderr_incomplete);
}

#[tokio::test]
async fn shutdown_joins_local_transport_even_with_caller_owned_pipes() {
    let f = Fixture::new(false, "machine.alice").await;
    let mut relay = f.key.open_guest_relay(&f.target).await.unwrap();
    let mut output = ready(relay.take_stdout().unwrap()).await;
    let _input = relay.take_stdin().unwrap();
    let completion = relay.completion();
    let exit = tokio::time::timeout(Duration::from_secs(5), relay.shutdown())
        .await
        .unwrap()
        .unwrap();
    assert!(exit.stop_requested);
    assert!(exit.status.is_none() || exit.status != Some(0));
    assert!(
        completion.wait().await.unwrap().stop_requested,
        "completion remains observable"
    );
    assert_eq!(
        tokio::time::timeout(Duration::from_secs(5), output.read_u8())
            .await
            .unwrap()
            .unwrap_err()
            .kind(),
        std::io::ErrorKind::UnexpectedEof
    );
}

#[tokio::test]
async fn drop_requests_local_stop_with_an_awaitable_reaping_seam() {
    let f = Fixture::new(false, "machine.alice").await;
    let mut relay = f.key.open_guest_relay(&f.target).await.unwrap();
    let _output = ready(relay.take_stdout().unwrap()).await;
    let _input = relay.take_stdin().unwrap();
    assert!(relay.process_id() > 0);
    let completion = relay.completion();
    drop(relay);
    let exit = tokio::time::timeout(Duration::from_secs(5), completion.wait())
        .await
        .unwrap()
        .unwrap();
    assert!(
        exit.stop_requested,
        "drop must request stop even while extracted pipes exist"
    );
}

#[tokio::test]
async fn an_unpinned_host_never_receives_relay_input() {
    let mut f = Fixture::new(false, "machine.alice").await;
    let other = AgentKey::ensure(&f._dir.0.join("untrusted-host")).unwrap();
    f.target.host_key = other.public_key().unwrap();
    let mut relay = f.key.open_guest_relay(&f.target).await.unwrap();
    let mut output = Vec::new();
    tokio::time::timeout(
        Duration::from_secs(10),
        relay.take_stdout().unwrap().read_to_end(&mut output),
    )
    .await
    .unwrap()
    .unwrap();
    let exit = relay.wait().await.unwrap();
    assert_eq!(exit.status, Some(255));
    assert!(
        output.is_empty(),
        "host mismatch must prevent the remote helper from starting"
    );
}

#[tokio::test]
async fn another_persons_certificate_principal_cannot_open_the_relay() {
    let f = Fixture::new(false, "other.bob").await;
    let mut relay = f.key.open_guest_relay(&f.target).await.unwrap();
    let mut output = Vec::new();
    tokio::time::timeout(
        Duration::from_secs(10),
        relay.take_stdout().unwrap().read_to_end(&mut output),
    )
    .await
    .unwrap()
    .unwrap();
    let exit = relay.wait().await.unwrap();
    assert_eq!(exit.status, Some(255));
    assert!(
        output.is_empty(),
        "wrong principal cannot reach the fixture helper"
    );
}
