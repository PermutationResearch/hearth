//! A03: `edit_file` is read, then replace, over separate SSH commands. Edits
//! racing on one file must refuse rather than silently overwrite each other.
//! Real sshd, real agent key and certificate; no model.
use crate::common;

use common::TempDir;
use common::sshd::TestSshd;
use hearth_control::sshca::SshCa;
use hearth_control::sshexec::{AgentKey, SshTarget};
use hearth_control::tools::{self, FileChange, sha256_hex};
use serde_json::json;
use tokio::sync::watch;

const EDITORS: usize = 8;

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn concurrent_edits_never_silently_overwrite_each_other() {
    let dir = TempDir::new();
    let ca = SshCa::ensure(&dir.0.join("ca")).unwrap();
    let key = AgentKey::ensure(&dir.0.join("agent")).unwrap();
    let sshd = TestSshd::start(&dir.0.join("ca.pub"));
    sshd.allow("machine");
    let certificate = ca
        .sign(
            &key.public_key().unwrap(),
            "edit-test",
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
    std::fs::write(work.join("shared.txt"), "value: start\n").unwrap();
    let workdir = work.to_str().unwrap().to_owned();

    let mut editors = tokio::task::JoinSet::new();
    for i in 0..EDITORS {
        let (key, target, workdir) = (key.clone(), target.clone(), workdir.clone());
        editors.spawn(async move {
            let (_keep, mut cancel) = watch::channel(false);
            let outcome = hearth_control::tools::run_machine_tool(
                &common::permit(),
                &key,
                &target,
                &workdir,
                "edit_file",
                &json!({"path": "shared.txt", "old": "start", "new": format!("editor-{i}")}),
                &mut cancel,
            )
            .await;
            (i, outcome)
        });
    }
    let mut won = Vec::new();
    while let Some(joined) = editors.join_next().await {
        let (i, outcome) = joined.unwrap();
        if outcome.is_error {
            assert!(
                outcome.text.contains("changed since it was read")
                    || outcome.text.contains("does not appear"),
                "editor {i} failed for another reason: {outcome:?}"
            );
        } else {
            won.push(i);
        }
    }
    assert_eq!(
        won.len(),
        1,
        "exactly one racing edit may report success: {won:?}"
    );
    assert_eq!(
        std::fs::read_to_string(work.join("shared.txt")).unwrap(),
        format!("value: editor-{}\n", won[0]),
        "the file holds the one edit that reported success"
    );
}

/// Every write and edit says what it did to the file: its SHA-256 before
/// (none when it did not exist) and after, read on the machine.
#[tokio::test]
async fn writes_and_edits_record_the_file_before_and_after() {
    let dir = TempDir::new();
    let ca = SshCa::ensure(&dir.0.join("ca")).unwrap();
    let key = AgentKey::ensure(&dir.0.join("agent")).unwrap();
    let sshd = TestSshd::start(&dir.0.join("ca.pub"));
    sshd.allow("machine");
    let certificate = ca
        .sign(
            &key.public_key().unwrap(),
            "edit-test",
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
    let workdir = work.to_str().unwrap().to_owned();
    let run = |tool: &'static str, args: serde_json::Value| {
        let (key, target, workdir) = (key.clone(), target.clone(), workdir.clone());
        async move {
            let (_keep, mut cancel) = watch::channel(false);
            tools::run_machine_tool(
                &common::permit(),
                &key,
                &target,
                &workdir,
                tool,
                &args,
                &mut cancel,
            )
            .await
        }
    };
    let on_disk = |name: &str| sha256_hex(&std::fs::read(work.join(name)).unwrap());

    std::fs::write(work.join("notes.txt"), "status: draft\n").unwrap();
    let edited = run(
        "edit_file",
        json!({"path": "notes.txt", "old": "draft", "new": "final"}),
    )
    .await;
    assert!(!edited.is_error, "{edited:?}");
    assert_eq!(
        edited.changes.first(),
        Some(&FileChange {
            path: "notes.txt".into(),
            before_sha256: Some(sha256_hex(b"status: draft\n")),
            after_sha256: sha256_hex(b"status: final\n"),
            by_command: false,
        })
    );
    assert_eq!(on_disk("notes.txt"), sha256_hex(b"status: final\n"));

    let created = run("write_file", json!({"path": "fresh.txt", "content": "new"})).await;
    assert!(!created.is_error, "{created:?}");
    assert_eq!(
        created.changes.first(),
        Some(&FileChange {
            path: "fresh.txt".into(),
            before_sha256: None,
            after_sha256: sha256_hex(b"new"),
            by_command: false,
        }),
        "a file that did not exist has no before"
    );

    let replaced = run(
        "write_file",
        json!({"path": "notes.txt", "content": "gone"}),
    )
    .await;
    assert_eq!(
        replaced.changes.first().map(|c| c.before_sha256.clone()),
        Some(Some(sha256_hex(b"status: final\n"))),
        "an overwrite records what it replaced: {replaced:?}"
    );
    assert_eq!(on_disk("notes.txt"), sha256_hex(b"gone"));

    let refused = run(
        "edit_file",
        json!({"path": "notes.txt", "old": "missing", "new": "x"}),
    )
    .await;
    assert!(refused.is_error);
    assert!(refused.changes.is_empty(), "a refused edit changed nothing");
}
