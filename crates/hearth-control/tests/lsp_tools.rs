//! `lsp_find` and `lsp_rename` against a real sshd and a scripted language
//! server (`fixtures/fake_lsp.py`: real LSP framing, UTF-16 positions).
//! A rename changes every file or none: a file changed meanwhile, or a write
//! that fails, leaves every file as it was. No real rust-analyzer or other
//! server runs here.
mod common;

use std::collections::BTreeMap;
use std::os::unix::fs::PermissionsExt;
use std::path::PathBuf;

use common::TempDir;
use common::sshd::TestSshd;
use hearth_control::sshca::SshCa;
use hearth_control::sshexec::{AgentKey, SshTarget};
use hearth_control::tools::{self, Outcome, ToolSetup, sha256_hex};
use serde_json::{Value, json};
use tokio::sync::watch;

const SERVER: &str = include_str!("fixtures/fake_lsp.py");

struct Machine {
    _dir: TempDir,
    _sshd: TestSshd,
    key: AgentKey,
    target: SshTarget,
    work: PathBuf,
}

impl Machine {
    async fn new() -> Machine {
        let dir = TempDir::new();
        let ca = SshCa::ensure(&dir.0.join("ca")).unwrap();
        let key = AgentKey::ensure(&dir.0.join("agent")).unwrap();
        let sshd = TestSshd::start(&dir.0.join("ca.pub"));
        sshd.allow("machine");
        let certificate = ca
            .sign(
                &key.public_key().unwrap(),
                "lsp-test",
                "machine.alice",
                1,
                Some(hearth_control::sshca::AGENT_FORCE_COMMAND),
            )
            .await
            .unwrap()
            .certificate;
        let target = SshTarget {
            addr: sshd.addr,
            user: sshd.user.clone(),
            host_key: sshd.host_key.clone(),
            certificate,
        };
        let work = sshd.work();
        std::fs::write(work.join("fake_lsp.py"), SERVER).unwrap();
        std::fs::write(work.join("lib.txt"), "intro\ndef greet\n").unwrap();
        std::fs::write(work.join("main.txt"), "🙂 é greet and greet\n").unwrap();
        std::fs::create_dir(work.join("sub")).unwrap();
        std::fs::write(work.join("sub/other.txt"), "call greet\n").unwrap();
        Machine {
            _dir: dir,
            _sshd: sshd,
            key,
            target,
            work,
        }
    }

    async fn run(&self, server: &str, tool: &str, args: Value) -> Outcome {
        let setup = ToolSetup {
            lsp: BTreeMap::from([("txt".to_owned(), server.to_owned())]),
            ..ToolSetup::default()
        };
        let (_keep, mut cancel) = watch::channel(false);
        let workdir = self.work.to_str().unwrap();
        tools::run_machine_tool_with(
            &setup,
            &self.key,
            &self.target,
            workdir,
            tool,
            &args,
            &mut cancel,
        )
        .await
    }

    fn read(&self, name: &str) -> String {
        std::fs::read_to_string(self.work.join(name)).unwrap()
    }
}

const FAKE: &str = "python3 fake_lsp.py";

#[tokio::test]
async fn find_reports_definitions_and_references_in_characters() {
    let m = Machine::new().await;
    let found = m
        .run(
            FAKE,
            "lsp_find",
            json!({"path": "main.txt", "line": 1, "symbol": "greet", "kind": "definition"}),
        )
        .await;
    assert!(!found.is_error, "{found:?}");
    assert_eq!(found.text, "lib.txt:2:5  def greet");
    let used = m
        .run(
            FAKE,
            "lsp_find",
            json!({"path": "lib.txt", "line": 2, "symbol": "greet", "kind": "references"}),
        )
        .await;
    assert!(!used.is_error, "{used:?}");
    // UTF-16 positions from the server, columns in characters: the emoji
    // is two UTF-16 units and four bytes, but one character.
    assert_eq!(
        used.text,
        "lib.txt:2:5  def greet\nmain.txt:1:5  🙂 é greet and greet\nmain.txt:1:15  🙂 é greet and greet\nsub/other.txt:1:6  call greet"
    );
}

#[tokio::test]
async fn a_rename_changes_every_file_and_records_each() {
    let m = Machine::new().await;
    let before: Vec<String> = ["lib.txt", "main.txt", "sub/other.txt"]
        .iter()
        .map(|f| sha256_hex(m.read(f).as_bytes()))
        .collect();
    let renamed = m
        .run(
            FAKE,
            "lsp_rename",
            json!({"path": "lib.txt", "line": 2, "symbol": "greet", "new_name": "welcome"}),
        )
        .await;
    assert!(!renamed.is_error, "{renamed:?}");
    assert_eq!(m.read("lib.txt"), "intro\ndef welcome\n");
    assert_eq!(m.read("main.txt"), "🙂 é welcome and welcome\n");
    assert_eq!(m.read("sub/other.txt"), "call welcome\n");
    let recorded: Vec<(String, Option<String>, String)> = renamed
        .changes
        .iter()
        .map(|c| {
            (
                c.path.clone(),
                c.before_sha256.clone(),
                c.after_sha256.clone(),
            )
        })
        .collect();
    assert_eq!(
        recorded,
        vec![
            (
                "lib.txt".into(),
                Some(before[0].clone()),
                sha256_hex(b"intro\ndef welcome\n")
            ),
            (
                "main.txt".into(),
                Some(before[1].clone()),
                sha256_hex("🙂 é welcome and welcome\n".as_bytes())
            ),
            (
                "sub/other.txt".into(),
                Some(before[2].clone()),
                sha256_hex(b"call welcome\n")
            ),
        ]
    );
}

#[tokio::test]
async fn a_rename_that_fails_partway_restores_every_file() {
    let m = Machine::new().await;
    let original: Vec<String> = ["lib.txt", "main.txt", "sub/other.txt"]
        .iter()
        .map(|f| m.read(f))
        .collect();
    // The last file's directory takes no writes: lib.txt and main.txt are
    // renamed first, then sub/other.txt fails.
    std::fs::set_permissions(m.work.join("sub"), std::fs::Permissions::from_mode(0o555)).unwrap();
    let renamed = m
        .run(
            FAKE,
            "lsp_rename",
            json!({"path": "lib.txt", "line": 2, "symbol": "greet", "new_name": "welcome"}),
        )
        .await;
    std::fs::set_permissions(m.work.join("sub"), std::fs::Permissions::from_mode(0o755)).unwrap();
    assert!(renamed.is_error, "{renamed:?}");
    assert!(
        !renamed.reconciliation_required,
        "every file was restored: {renamed:?}"
    );
    assert!(renamed.text.contains("restored"), "{}", renamed.text);
    let now: Vec<String> = ["lib.txt", "main.txt", "sub/other.txt"]
        .iter()
        .map(|f| m.read(f))
        .collect();
    assert_eq!(
        now, original,
        "a failed rename must leave every file as it was"
    );
    assert!(renamed.changes.is_empty(), "nothing is recorded as changed");
}

#[tokio::test]
async fn a_rename_over_a_file_changed_meanwhile_changes_nothing() {
    let m = Machine::new().await;
    let renamed = m
        .run(
            "python3 fake_lsp.py --touch main.txt",
            "lsp_rename",
            json!({"path": "lib.txt", "line": 2, "symbol": "greet", "new_name": "welcome"}),
        )
        .await;
    assert!(renamed.is_error, "{renamed:?}");
    assert!(
        renamed
            .text
            .contains("main.txt changed since the language server read it"),
        "{}",
        renamed.text
    );
    assert_eq!(
        m.read("lib.txt"),
        "intro\ndef greet\n",
        "no file was written"
    );
    assert_eq!(m.read("sub/other.txt"), "call greet\n");
}

/// A server asked while it still loads the project finds nothing (as
/// rust-analyzer does), so the request waits until the server says it has
/// loaded: by rust-analyzer's status notification, or by its work-done
/// progress ending.
#[tokio::test]
async fn a_server_still_loading_the_project_is_waited_for() {
    let m = Machine::new().await;
    let by_status = m
        .run(
            "python3 fake_lsp.py --status 1.5",
            "lsp_find",
            json!({"path": "main.txt", "line": 1, "symbol": "greet", "kind": "definition"}),
        )
        .await;
    assert!(!by_status.is_error, "{by_status:?}");
    assert_eq!(by_status.text, "lib.txt:2:5  def greet");
    let by_progress = m
        .run(
            "python3 fake_lsp.py --progress 1.5",
            "lsp_find",
            json!({"path": "lib.txt", "line": 2, "symbol": "greet", "kind": "references"}),
        )
        .await;
    assert!(!by_progress.is_error, "{by_progress:?}");
    assert_eq!(by_progress.text.lines().count(), 4, "{}", by_progress.text);
}

#[tokio::test]
async fn rust_analyzer_waits_for_a_delayed_first_status() {
    let m = Machine::new().await;
    let found = m
        .run(
            "python3 fake_lsp.py --delayed-status",
            "lsp_find",
            json!({"path": "main.txt", "line": 1, "symbol": "greet", "kind": "definition"}),
        )
        .await;
    assert!(!found.is_error, "{found:?}");
    assert_eq!(found.text, "lib.txt:2:5  def greet");
}

#[tokio::test]
async fn a_missing_server_or_a_bad_place_is_said_plainly() {
    let m = Machine::new().await;
    let missing = m
        .run(
            "no-such-language-server",
            "lsp_find",
            json!({"path": "lib.txt", "line": 2, "symbol": "greet", "kind": "definition"}),
        )
        .await;
    assert!(missing.is_error);
    assert!(
        missing
            .text
            .contains("`no-such-language-server` is not installed"),
        "{}",
        missing.text
    );
    let absent = m
        .run(
            FAKE,
            "lsp_find",
            json!({"path": "lib.txt", "line": 1, "symbol": "greet", "kind": "definition"}),
        )
        .await;
    assert!(
        absent.text.contains("`greet` is not on line 1 of lib.txt"),
        "{}",
        absent.text
    );
    let unconfigured = m
        .run(
            FAKE,
            "lsp_find",
            json!({"path": "notes.md", "line": 1, "symbol": "x", "kind": "definition"}),
        )
        .await;
    assert!(
        unconfigured
            .text
            .contains("no language server is configured for .md files"),
        "{}",
        unconfigured.text
    );
    // A directory, or any path without an extension, names no server.
    let directory = m
        .run(
            FAKE,
            "lsp_find",
            json!({"path": "sub", "line": 1, "symbol": "x", "kind": "definition"}),
        )
        .await;
    assert!(directory.is_error, "{directory:?}");
    assert_eq!(
        directory.text,
        "sub has no file extension, so no language server applies; give a source file (servers are configured for .txt)"
    );
}
