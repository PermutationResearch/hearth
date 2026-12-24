//! What a `bash` call wrote, as its `tool.result` records it: each file under
//! the working directory modified during the call, with its SHA-256, and
//! nothing else. Real sshd, real agent key and certificate; no model.
use crate::common;

use std::path::{Path, PathBuf};
use std::process::Command;

use common::TempDir;
use common::sshd::TestSshd;
use hearth_control::sshca::SshCa;
use hearth_control::sshexec::{AgentKey, SshTarget};
use hearth_control::tools::{self, FileChange, MAX_COMMAND_CHANGES, Outcome, sha256_hex};
use serde_json::json;
use tokio::sync::watch;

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
                "command-test",
                "machine.alice",
                1,
                // As every agent certificate: the call runs with no_new_privs.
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
        Machine {
            _dir: dir,
            _sshd: sshd,
            key,
            target,
            work,
        }
    }

    async fn bash(&self, command: &str, timeout_secs: u64) -> Outcome {
        let (_keep, mut cancel) = watch::channel(false);
        tools::run_machine_tool(
            &common::permit(),
            &self.key,
            &self.target,
            self.work.to_str().unwrap(),
            "bash",
            &json!({"command": command, "timeout_secs": timeout_secs}),
            &mut cancel,
        )
        .await
    }
}

fn wrote(path: &str, content: &[u8]) -> FileChange {
    FileChange {
        path: path.into(),
        before_sha256: None,
        after_sha256: sha256_hex(content),
        by_command: true,
    }
}

fn git(work: &Path, args: &[&str]) {
    let status = Command::new("git")
        .args(["-c", "user.name=t", "-c", "user.email=t@example.test"])
        .args(args)
        .current_dir(work)
        .env_remove("GIT_DIR")
        .env_remove("GIT_WORK_TREE")
        .env_remove("GIT_INDEX_FILE")
        .status()
        .unwrap();
    assert!(status.success(), "git {args:?}");
}

#[tokio::test]
async fn a_command_s_files_are_recorded_and_nothing_else() {
    let m = Machine::new().await;
    std::fs::write(m.work.join("old.txt"), "untouched").unwrap();
    let ran = m
        .bash(
            "printf 'x\\n' > out.txt; mkdir -p sub && printf y > sub/two.txt; cat old.txt",
            30,
        )
        .await;
    assert!(!ran.is_error, "{ran:?}");
    assert_eq!(
        ran.changes,
        vec![wrote("out.txt", b"x\n"), wrote("sub/two.txt", b"y")]
    );
    assert_eq!(ran.changes_unlisted, None);
    let quiet = m.bash("cat old.txt", 30).await;
    assert!(
        quiet.changes.is_empty(),
        "a command that wrote nothing records nothing: {quiet:?}"
    );
}

#[tokio::test]
async fn in_a_repository_only_what_git_tracks_or_would_add_is_recorded() {
    let m = Machine::new().await;
    std::fs::write(m.work.join(".gitignore"), "target/\n").unwrap();
    std::fs::write(m.work.join("tracked.txt"), "one\n").unwrap();
    git(&m.work, &["init", "-q"]);
    git(&m.work, &["add", ".gitignore", "tracked.txt"]);
    git(&m.work, &["commit", "-q", "-m", "start"]);
    // Changed before the call, and not by it.
    std::fs::write(m.work.join("dirty.txt"), "earlier").unwrap();
    std::thread::sleep(std::time::Duration::from_millis(20));
    let ran = m
        .bash(
            "mkdir -p target && printf b > target/out.bin; printf 'two\\n' > tracked.txt; printf s > src.txt",
            30,
        )
        .await;
    assert!(!ran.is_error, "{ran:?}");
    assert_eq!(
        ran.changes,
        vec![wrote("src.txt", b"s"), wrote("tracked.txt", b"two\n")]
    );
    assert_eq!(ran.changes_unlisted, None);
}

#[tokio::test]
async fn a_command_that_writes_too_many_files_says_so() {
    let m = Machine::new().await;
    let ran = m
        .bash("for i in $(seq 1 205); do echo $i > f$i; done", 60)
        .await;
    assert!(!ran.is_error, "{ran:?}");
    assert_eq!(ran.changes.len(), MAX_COMMAND_CHANGES);
    let why = ran.changes_unlisted.clone().unwrap_or_default();
    assert!(why.contains("more than 200 files"), "{why}");
}

#[tokio::test]
async fn a_command_cut_off_by_its_time_limit_still_records_what_it_wrote() {
    let m = Machine::new().await;
    let ran = m.bash("printf a > early.txt; sleep 30", 1).await;
    assert!(ran.text.contains("timed out"), "{}", ran.text);
    assert_eq!(ran.changes, vec![wrote("early.txt", b"a")]);
}

#[tokio::test]
async fn a_cancel_at_any_moment_leaves_nothing_running() {
    // A cancel can come before the command's group has reported itself;
    // it must still end the command, not leave it running on the machine.
    let m = Machine::new().await;
    let mut leaked = Vec::new();
    for (i, delay) in (0..=150).step_by(10).enumerate() {
        let command = format!("sleep 47{i:02}");
        let (tx, mut rx) = watch::channel(false);
        let (key, target, workdir) = (
            m.key.clone(),
            m.target.clone(),
            m.work.to_str().unwrap().to_owned(),
        );
        let run = command.clone();
        let call = tokio::spawn(async move {
            tools::run_machine_tool(
                &common::permit(),
                &key,
                &target,
                &workdir,
                "bash",
                &json!({"command": run}),
                &mut rx,
            )
            .await
        });
        tokio::time::sleep(std::time::Duration::from_millis(delay)).await;
        tx.send(true).unwrap();
        let outcome = call.await.unwrap();
        assert!(outcome.cancelled, "{outcome:?}");
        // A command that started after the cancel would show by now.
        tokio::time::sleep(std::time::Duration::from_millis(300)).await;
        let left: Vec<String> = common::sshd::processes(&command)
            .into_iter()
            .filter(|p| !p.contains("pgrep"))
            .collect();
        if !left.is_empty() {
            leaked.push((delay, left));
            let _ = Command::new("pkill")
                .args(["-KILL", "-f", &command])
                .status();
        }
    }
    assert!(
        leaked.is_empty(),
        "cancelled commands left running: {leaked:?}"
    );
}
