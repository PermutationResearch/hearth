//! A03: `edit_file` is read, then replace, over separate SSH commands. Edits
//! racing on one file must refuse rather than silently overwrite each other.
//! Real sshd, real agent key and certificate; no model.
mod common;

use common::{TempDir, sshd::TestSshd};
use hearth_control::{
    sshca::SshCa,
    sshexec::{AgentKey, SshTarget},
};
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
        .sign(&key.public_key().unwrap(), "edit-test", "machine.alice", 1)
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
