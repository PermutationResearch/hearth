//! Hashline edits (docs/plans/hashline-edits.md): `read_file` anchors every
//! line, and `edit_file` with `anchors` lands only on lines that still have
//! the hash the agent read. Real sshd, real agent key and certificate; no
//! model.
use crate::common;

use common::{TempDir, sshd::TestSshd};
use hearth_control::{
    sshca::SshCa,
    sshexec::{AgentKey, SshTarget},
    tools::{self, FileChange, Outcome, sha256_hex},
};
use serde_json::{Value, json};
use tokio::sync::watch;

struct Machine {
    _dir: TempDir,
    sshd: TestSshd,
    key: AgentKey,
    target: SshTarget,
}

impl Machine {
    async fn start() -> Self {
        let dir = TempDir::new();
        let ca = SshCa::ensure(&dir.0.join("ca")).unwrap();
        let key = AgentKey::ensure(&dir.0.join("agent")).unwrap();
        let sshd = TestSshd::start(&dir.0.join("ca.pub"));
        sshd.allow("machine");
        let certificate = ca
            .sign(
                &key.public_key().unwrap(),
                "hashline-test",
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
        Self {
            _dir: dir,
            sshd,
            key,
            target,
        }
    }

    async fn run(&self, tool: &str, args: Value) -> Outcome {
        let (_keep, mut cancel) = watch::channel(false);
        let workdir = self.sshd.work().to_str().unwrap().to_owned();
        tools::run_machine_tool(
            &common::permit(),
            &self.key,
            &self.target,
            &workdir,
            tool,
            &args,
            &mut cancel,
        )
        .await
    }

    fn write(&self, name: &str, text: &str) {
        std::fs::write(self.sshd.work().join(name), text).unwrap();
    }

    fn read(&self, name: &str) -> String {
        std::fs::read_to_string(self.sshd.work().join(name)).unwrap()
    }
}

/// The `N:hash` anchor `read_file` showed for line `n`.
fn anchor(read: &Outcome, n: usize) -> String {
    read.text
        .split('\n')
        .find_map(|line| {
            let (anchor, _) = line.split_once(' ').unwrap_or((line, ""));
            anchor
                .strip_prefix(&format!("{n}:"))
                .map(|_| anchor.to_owned())
        })
        .unwrap_or_else(|| panic!("no anchor for line {n} in {:?}", read.text))
}

#[tokio::test]
async fn an_anchored_edit_lands_and_records_the_change() {
    let m = Machine::start().await;
    m.write("notes.txt", "title\nstatus: draft\nend\n");
    let read = m.run("read_file", json!({"path": "notes.txt"})).await;
    assert!(!read.is_error, "{read:?}");
    assert!(read.text.contains(" status: draft"), "{read:?}");

    let edited = m
        .run(
            "edit_file",
            json!({"path": "notes.txt", "anchors": [anchor(&read, 2)], "new": "status: final"}),
        )
        .await;
    assert!(!edited.is_error, "{edited:?}");
    assert_eq!(m.read("notes.txt"), "title\nstatus: final\nend\n");
    assert_eq!(
        edited.changes,
        vec![FileChange {
            path: "notes.txt".into(),
            before_sha256: Some(sha256_hex(b"title\nstatus: draft\nend\n")),
            after_sha256: sha256_hex(b"title\nstatus: final\nend\n"),
            by_command: false,
        }]
    );
    // The result anchors the edited region, so a next edit needs no re-read.
    let next = anchor(&edited, 2);
    let again = m
        .run(
            "edit_file",
            json!({"path": "notes.txt", "anchors": [next], "new": "status: shipped"}),
        )
        .await;
    assert!(!again.is_error, "{again:?}");
    assert_eq!(m.read("notes.txt"), "title\nstatus: shipped\nend\n");
}

#[tokio::test]
async fn a_stale_anchor_refuses_and_changes_nothing() {
    let m = Machine::start().await;
    m.write("plan.txt", "one\ntwo\nthree\n");
    let read = m.run("read_file", json!({"path": "plan.txt"})).await;
    let stale = anchor(&read, 2);

    // The line changes after the read.
    let changed = m
        .run(
            "write_file",
            json!({"path": "plan.txt", "content": "one\nTWO\nthree\n"}),
        )
        .await;
    assert!(!changed.is_error, "{changed:?}");
    let before = sha256_hex(m.read("plan.txt").as_bytes());

    let refused = m
        .run(
            "edit_file",
            json!({"path": "plan.txt", "anchors": [stale], "new": "2"}),
        )
        .await;
    assert!(refused.is_error, "{refused:?}");
    assert!(
        refused.text.contains("line 2 changed since it was read"),
        "{refused:?}"
    );
    assert_eq!(
        refused.friction.first().map(|f| f.kind),
        Some("edit_stale_anchor")
    );
    assert!(refused.changes.is_empty(), "a refused edit changed nothing");
    assert_eq!(sha256_hex(m.read("plan.txt").as_bytes()), before);
    // The refusal shows the line as it is now, anchored.
    let fresh = m.run("read_file", json!({"path": "plan.txt"})).await;
    assert!(
        refused.text.contains(&format!("{} TWO", anchor(&fresh, 2))),
        "{refused:?}"
    );
}

#[tokio::test]
async fn missing_anchors_refuse_and_return_current_lines() {
    let m = Machine::start().await;
    m.write("notes.txt", "first\ncurrent\n");
    for args in [
        json!({"path": "notes.txt", "new": "changed"}),
        json!({"path": "notes.txt", "anchors": [], "new": "changed"}),
    ] {
        let refused = m.run("edit_file", args).await;
        assert!(refused.is_error, "{refused:?}");
        assert!(refused.text.contains("give `anchors`"), "{refused:?}");
        assert!(refused.text.contains(" current"), "{refused:?}");
        assert!(refused.changes.is_empty(), "{refused:?}");
        assert_eq!(m.read("notes.txt"), "first\ncurrent\n");
    }
}

#[tokio::test]
async fn edit_arguments_are_checked_before_the_file_is_read() {
    let m = Machine::start().await;
    // The file does not exist: an argument error must come before the read
    // would fail with "cannot read".
    for (args, says) in [
        (
            json!({"path": "absent", "anchors": ["1:aaaaaa"], "old": "x", "new": "y"}),
            "not both",
        ),
        (
            json!({"path": "absent", "anchors": ["1:AAAAAA"], "new": "y"}),
            "is not an anchor",
        ),
        (
            json!({"path": "absent", "anchors": ["1:aaaaaa", "3:bbbbbb"], "new": "y"}),
            "consecutive",
        ),
        (
            json!({"path": "absent", "anchors": "1:aaaaaa", "new": "y"}),
            "list",
        ),
    ] {
        let out = m.run("edit_file", args.clone()).await;
        assert!(out.is_error, "{args}: {out:?}");
        assert!(out.text.contains(says), "{args}: {out:?}");
        assert!(!out.text.contains("cannot read"), "{args}: {out:?}");
    }
    let out = m
        .run("read_file", json!({"path": "absent", "start_line": 0}))
        .await;
    assert!(out.text.contains("line number from 1"), "{out:?}");
}

#[tokio::test]
async fn reads_can_name_the_lines_they_show() {
    let m = Machine::start().await;
    m.write("list.txt", "a\nb\nc\nd\n");
    let out = m
        .run(
            "read_file",
            json!({"path": "list.txt", "start_line": 2, "end_line": 3}),
        )
        .await;
    assert!(!out.is_error, "{out:?}");
    let shown: Vec<&str> = out
        .text
        .split('\n')
        .map(|l| l.split_once(' ').map_or("", |(_, rest)| rest))
        .collect();
    assert_eq!(shown, ["b", "c"], "{out:?}");
}

/// Test 9: a read over `RESULT_CHARS` is cut on whole lines. Every line it
/// shows is a valid anchor for the file, and the one gap names the lines it
/// cut, which a ranged read gives back.
#[tokio::test]
async fn long_reads_are_cut_on_whole_lines() {
    let m = Machine::start().await;
    let file: Vec<String> = (1..=3_000).map(|n| format!("line number {n}")).collect();
    m.write("long.txt", &(file.join("\n") + "\n"));
    let out = m.run("read_file", json!({"path": "long.txt"})).await;
    assert!(!out.is_error, "{out:?}");

    let mut shown = Vec::new();
    let mut gaps = Vec::new();
    for line in out.text.split('\n') {
        if line.starts_with("[lines ") {
            gaps.push(line);
            continue;
        }
        let (anchor, rest) = line.split_once(' ').unwrap_or((line, ""));
        let anchor: hearth_hashline::Anchor = anchor
            .parse()
            .unwrap_or_else(|e| panic!("{line:?} is not an anchored line: {e}"));
        let n = anchor.line.get();
        assert_eq!(rest, file[n - 1], "line {n} shows other text");
        assert_eq!(hearth_hashline::LineHash::of(rest), anchor.hash, "{line:?}");
        shown.push(n);
    }
    let [gap] = gaps[..] else {
        panic!("one gap marker expected: {gaps:?}");
    };
    let at = shown.windows(2).position(|w| w[1] != w[0] + 1).unwrap();
    let (cut_from, cut_to) = (shown[at] + 1, shown[at + 1] - 1);
    assert_eq!(
        gap,
        format!("[lines {cut_from}–{cut_to} cut; read them with start_line/end_line]")
    );
    assert_eq!((shown[0], *shown.last().unwrap()), (1, file.len()));
    assert!(out.text.chars().count() <= tools::RESULT_CHARS);

    let middle = m
        .run(
            "read_file",
            json!({"path": "long.txt", "start_line": cut_from, "end_line": cut_from + 1}),
        )
        .await;
    assert!(middle.text.ends_with(&file[cut_from]), "{middle:?}");
}

/// A03 for the anchor form: editors racing with one read's anchor for the
/// same line. Exactly one lands; the rest refuse.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn racing_anchored_edits_land_once() {
    const EDITORS: usize = 8;
    let m = std::sync::Arc::new(Machine::start().await);
    m.write("shared.txt", "value: start\n");
    let read = m.run("read_file", json!({"path": "shared.txt"})).await;
    let line = anchor(&read, 1);

    let mut editors = tokio::task::JoinSet::new();
    for i in 0..EDITORS {
        let (m, line) = (m.clone(), line.clone());
        editors.spawn(async move {
            let out = m
                .run(
                    "edit_file",
                    json!({"path": "shared.txt", "anchors": [line], "new": format!("value: editor-{i}")}),
                )
                .await;
            (i, out)
        });
    }
    let mut won = Vec::new();
    while let Some(joined) = editors.join_next().await {
        let (i, out) = joined.unwrap();
        if out.is_error {
            assert!(
                out.text.contains("changed since it was read"),
                "editor {i} failed for another reason: {out:?}"
            );
        } else {
            won.push(i);
        }
    }
    assert_eq!(won.len(), 1, "exactly one racing edit may land: {won:?}");
    assert_eq!(m.read("shared.txt"), format!("value: editor-{}\n", won[0]));
}
