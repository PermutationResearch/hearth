//! Public-key sync is usable from any device without touching its Keychain.
use std::io::{Read, Write};
use std::net::TcpListener;
use std::os::unix::fs::PermissionsExt;
use std::path::PathBuf;
use std::process::{Command, Output};
use std::sync::atomic::{AtomicUsize, Ordering};

use serde_json::{Value, json};

static NEXT: AtomicUsize = AtomicUsize::new(0);
const PUBLIC: &str = "ecdsa-sha2-nistp256 AAAAAAAAAAAAAAAAAAAA";

struct Fixture(PathBuf);
impl Fixture {
    fn new() -> Self {
        let dir = std::env::temp_dir().join(format!(
            "hearth-warfare-cli-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        std::fs::create_dir_all(dir.join("hearth")).unwrap();
        Self(dir)
    }
    fn command(&self) -> Command {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_hearth"));
        cmd.env("XDG_CONFIG_HOME", &self.0);
        cmd
    }
    fn request(&self, args: &[&str], response: Value, github_script: Option<&str>) -> Output {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        // A bounded accept prevents a broken command from leaving an unjoined
        // test server waiting indefinitely.
        listener.set_nonblocking(true).unwrap();
        let server = format!("http://{}", listener.local_addr().unwrap());
        std::fs::write(self.0.join("hearth/session.json"), json!({"server":server,"token":"test-token","expires_at_unix":4102444800_i64,"email":"test@example.test"}).to_string()).unwrap();
        let serve = std::thread::spawn(move || {
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
            let mut socket = loop {
                match listener.accept() {
                    Ok((socket, _)) => break socket,
                    Err(err)
                        if err.kind() == std::io::ErrorKind::WouldBlock
                            && std::time::Instant::now() < deadline =>
                    {
                        std::thread::sleep(std::time::Duration::from_millis(10))
                    }
                    other => panic!("CLI never requested registry: {other:?}"),
                }
            };
            socket
                .set_read_timeout(Some(std::time::Duration::from_secs(5)))
                .unwrap();
            let mut request = Vec::new();
            loop {
                let mut bytes = [0; 1024];
                let n = socket.read(&mut bytes).unwrap();
                if n == 0 {
                    break;
                }
                request.extend_from_slice(&bytes[..n]);
                if request.windows(4).any(|w| w == b"\r\n\r\n") {
                    break;
                }
            }
            let request = String::from_utf8(request).unwrap();
            assert!(
                request.starts_with("GET /api/v1/me/warfare/keys HTTP/1.1"),
                "{request}"
            );
            assert!(
                request
                    .to_lowercase()
                    .contains("authorization: bearer test-token")
            );
            let body = response.to_string();
            write!(socket,"HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len()).unwrap();
        });
        let mut command = self.command();
        command.args(args);
        if let Some(script) = github_script {
            let bin = self.0.join("bin");
            std::fs::create_dir(&bin).unwrap();
            let gh = bin.join("gh");
            std::fs::write(&gh, script).unwrap();
            std::fs::set_permissions(&gh, std::fs::Permissions::from_mode(0o700)).unwrap();
            command.env(
                "PATH",
                format!(
                    "{}:{}",
                    bin.display(),
                    std::env::var("PATH").unwrap_or_default()
                ),
            );
            command.env("WARFARE_TEST_CALLS", self.0.join("calls"));
        }
        let out = command.output().unwrap();
        serve.join().unwrap();
        out
    }
}
impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

#[test]
fn sync_caches_only_active_public_keys_without_enabling_a_foreign_identity() {
    let f = Fixture::new();
    let out = f.request(&["warfare","sync"], json!([
        {"id":"active","public_key": PUBLIC,"revoked_at_unix":null},
        {"id":"revoked","public_key":"ecdsa-sha2-nistp256 BBBBBBBBBBBBBBBBBBBB","revoked_at_unix":123}
    ]), None);
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert_eq!(
        std::fs::read_to_string(f.0.join("hearth/warfare/public_keys")).unwrap(),
        format!("{PUBLIC}\n")
    );
    let keys: Value =
        serde_json::from_slice(&std::fs::read(f.0.join("hearth/warfare/keys.json")).unwrap())
            .unwrap();
    assert_eq!(keys.as_array().unwrap().len(), 2);
    assert!(
        !f.0.join("hearth/warfare/local.json").exists(),
        "sync must not adopt another Mac's identity"
    );
    assert!(
        !f.0.join("hearth/id_ed25519").exists(),
        "sync must not create private disk keys"
    );
}

#[test]
fn invalid_registry_reply_does_not_replace_a_good_cache() {
    let f = Fixture::new();
    std::fs::create_dir(f.0.join("hearth/warfare")).unwrap();
    std::fs::write(f.0.join("hearth/warfare/public_keys"), "previous\n").unwrap();
    let out = f.request(
        &["warfare", "sync"],
        json!([{"public_key":"-----BEGIN PRIVATE KEY-----"}]),
        None,
    );
    assert!(!out.status.success());
    assert_eq!(
        std::fs::read_to_string(f.0.join("hearth/warfare/public_keys")).unwrap(),
        "previous\n"
    );
}

#[test]
fn github_sync_adds_active_keys_and_removes_only_owned_revoked_keys() {
    let f = Fixture::new();
    let script = r##"#!/bin/sh
echo "$*" >> "$WARFARE_TEST_CALLS"
case "$3" in
GET) printf '%s' '[{"id":42,"title":"Hearth Warfare revoked","key":"ecdsa-sha2-nistp256 BBBBBBBBBBBBBBBBBBBB"},{"id":43,"title":"personal","key":"ecdsa-sha2-nistp256 BBBBBBBBBBBBBBBBBBBB"}]' ;;
POST) cat >> "$WARFARE_TEST_CALLS"; printf '{}' ;;
DELETE) ;;
*) exit 7 ;;
esac
"##;
    let out = f.request(&["warfare","sync","--github"], json!([
        {"id":"active","public_key":PUBLIC,"revoked_at_unix":null},
        {"id":"revoked","public_key":"ecdsa-sha2-nistp256 BBBBBBBBBBBBBBBBBBBB","revoked_at_unix":123}
    ]), Some(script));
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let calls = std::fs::read_to_string(f.0.join("calls")).unwrap();
    assert!(
        calls.contains("api --method POST user/keys --input -"),
        "{calls}"
    );
    assert!(calls.contains("Hearth Warfare active"), "{calls}");
    assert!(
        calls.contains("api --method DELETE user/keys/42"),
        "{calls}"
    );
    assert!(
        !calls.contains("DELETE user/keys/43"),
        "independently registered keys must survive: {calls}"
    );
}

#[test]
fn github_sync_deduplicates_by_key_material_despite_comment_changes() {
    let f = Fixture::new();
    let script = r##"#!/bin/sh
echo "$*" >> "$WARFARE_TEST_CALLS"
[ "$3" = GET ] || exit 7
printf '%s' '[{"id":42,"title":"personal","key":"ecdsa-sha2-nistp256 AAAAAAAAAAAAAAAAAAAA old-comment"}]'
"##;
    let out = f.request(
        &["warfare", "sync", "--github"],
        json!([
            {"id":"active","public_key":PUBLIC,"revoked_at_unix":null}
        ]),
        Some(script),
    );
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let calls = std::fs::read_to_string(f.0.join("calls")).unwrap();
    assert_eq!(
        calls.lines().count(),
        1,
        "existing key must not be uploaded again"
    );
}

#[test]
fn github_failure_is_reported_without_claiming_sync_success() {
    let f = Fixture::new();
    let out = f.request(
        &["warfare", "sync", "--github"],
        json!([]),
        Some("#!/bin/sh\necho 'permission denied' >&2\nexit 1\n"),
    );
    assert!(!out.status.success());
    assert!(String::from_utf8_lossy(&out.stderr).contains("permission denied"));
    assert!(!String::from_utf8_lossy(&out.stdout).contains("Synced"));
}

#[test]
fn opted_in_identity_never_falls_back_to_a_disk_private_key() {
    let f = Fixture::new();
    std::fs::create_dir(f.0.join("hearth/warfare")).unwrap();
    std::fs::write(
        f.0.join("hearth/warfare/local.json"),
        json!({"public_key":PUBLIC}).to_string(),
    )
    .unwrap();
    // No native helper/enclave in this fixture: fail before network access.
    let out = f
        .command()
        .args(["cert", "dev.acme.hearth"])
        .output()
        .unwrap();
    assert!(!out.status.success());
    assert!(String::from_utf8_lossy(&out.stderr).contains("Warfare"));
    assert!(
        !f.0.join("hearth/id_ed25519").exists(),
        "Warfare must not create a software substitute"
    );
}
