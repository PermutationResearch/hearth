//! The code tools inside the thread loop: `lsp_rename` and `debug` called by
//! a (scripted) model, run on the machine with the configured servers
//! (`fixtures/fake_lsp.py`, `fixtures/fake_dap.py`), journaled, held for
//! approval in `ask` mode, and checked by the drift check before verify.
use crate::common;

use std::time::Duration;

use common::agent::{FIXTURES, World, world_tooled};
use common::sshd::processes;
use hearth_control::tools::sha256_hex;
use hearth_testmodel::Reply;
use serde_json::{Value, json};

const LEASE: Duration = Duration::from_secs(30);

fn rename() -> Reply {
    Reply::tool(
        "r1",
        "lsp_rename",
        json!({"path": "lib.txt", "line": 2, "symbol": "greet", "new_name": "welcome"}),
    )
}

fn sources(w: &World) {
    let work = w.sshd.work();
    std::fs::write(work.join("lib.txt"), "intro\ndef greet\n").unwrap();
    std::fs::write(work.join("main.txt"), "🙂 é greet and greet\n").unwrap();
    std::fs::create_dir_all(work.join("sub")).unwrap();
    std::fs::write(work.join("sub/other.txt"), "call greet\n").unwrap();
}

fn read(w: &World, path: &str) -> String {
    std::fs::read_to_string(w.sshd.work().join(path)).unwrap()
}

fn commit_sources(w: &World) {
    for args in [
        vec!["init", "--quiet"],
        vec!["add", "."],
        vec![
            "-c",
            "user.name=Fixture",
            "-c",
            "user.email=fixture@example.test",
            "commit",
            "--quiet",
            "-m",
            "sources",
        ],
    ] {
        assert!(
            std::process::Command::new("git")
                .current_dir(w.sshd.work())
                .args(args)
                .status()
                .unwrap()
                .success()
        );
    }
}

fn of<'a>(events: &'a [(String, Value)], kind: &str) -> Option<&'a Value> {
    events.iter().find(|(k, _)| k == kind).map(|(_, p)| p)
}

#[tokio::test]
async fn a_thread_renames_through_the_language_server_and_checks_the_renamed_tree() {
    let w = world_tooled(vec![rename(), Reply::text("renamed")], LEASE).await;
    sources(&w);
    commit_sources(&w);
    let id = w
        .start(
            "rename greet to welcome",
            json!({"mode": "auto", "verify": "grep -q welcome lib.txt"}),
        )
        .await;
    assert_eq!(w.settled(&id).await["state"], "idle");
    assert_eq!(read(&w, "lib.txt"), "intro\ndef welcome\n");
    assert_eq!(read(&w, "main.txt"), "🙂 é welcome and welcome\n");
    assert_eq!(read(&w, "sub/other.txt"), "call welcome\n");
    let events = w.events(&id).await;
    let snapshot = of(&events, "changes.snapshot").expect("the machine effect is snapshotted");
    let diff = snapshot["diff"].as_str().unwrap();
    assert!(diff.contains("-def greet\n+def welcome"), "{snapshot}");
    let result = of(&events, "tool.result").expect("journaled");
    assert_eq!(result["tool"], "lsp_rename");
    let recorded: Vec<(&str, &str)> = result["changes"]
        .as_array()
        .unwrap()
        .iter()
        .map(|c| {
            (
                c["path"].as_str().unwrap(),
                c["after_sha256"].as_str().unwrap(),
            )
        })
        .collect();
    let after = |path: &str| sha256_hex(read(&w, path).as_bytes());
    assert_eq!(
        recorded,
        vec![
            ("lib.txt", after("lib.txt").as_str()),
            ("main.txt", after("main.txt").as_str()),
            ("sub/other.txt", after("sub/other.txt").as_str()),
        ]
    );
    // The check ran on the renamed tree, and says so.
    let tree = of(&events, "verify.tree").expect("the tree is journaled");
    assert_eq!(tree["files"].as_array().unwrap().len(), 3, "{tree}");
    assert!(of(&events, "verify.passed").is_some(), "{events:?}");
    // The model was told what happened.
    let told = serde_json::to_string(&w.chat.requests()[1].body["messages"]).unwrap();
    assert!(
        told.contains("renamed `greet` to `welcome` in 3 files"),
        "{told}"
    );
}

#[tokio::test]
async fn in_ask_mode_a_rename_waits_for_approval() {
    let w = world_tooled(vec![rename(), Reply::text("renamed")], LEASE).await;
    sources(&w);
    let id = w
        .start("rename greet to welcome", json!({"mode": "ask"}))
        .await;
    assert_eq!(w.settled(&id).await["state"], "waiting_approval");
    assert_eq!(
        read(&w, "lib.txt"),
        "intro\ndef greet\n",
        "nothing changes before approval"
    );
    assert_eq!(
        w.decide(&w.alice.clone(), &id, "r1", "approve")
            .await
            .as_u16(),
        202
    );
    assert_eq!(w.settled(&id).await["state"], "idle");
    assert_eq!(read(&w, "lib.txt"), "intro\ndef welcome\n");
}

#[tokio::test]
async fn a_thread_debugs_a_program_and_the_session_ends_with_the_call() {
    let w = world_tooled(
        vec![
            Reply::tool(
                "d1",
                "debug",
                json!({"program": "prog.txt", "breakpoints": [{"path": "prog.txt", "line": 3}]}),
            ),
            Reply::text("x is 1 at line 3"),
        ],
        LEASE,
    )
    .await;
    std::fs::write(
        w.sshd.work().join("prog.txt"),
        "let x = 1\nprint hello\nlet y = 2\n",
    )
    .unwrap();
    let id = w
        .start("what is x at line 3?", json!({"mode": "ask"}))
        .await;
    assert_eq!(w.settled(&id).await["state"], "waiting_approval");
    let adapter = format!("{}/fake_dap.py", w.sshd.dir.0.join(FIXTURES).display());
    let running = |marker: &str| -> Vec<String> {
        processes(marker)
            .into_iter()
            .filter(|p| !p.contains("pgrep"))
            .collect()
    };
    assert!(running(&adapter).is_empty(), "no session before approval");
    assert_eq!(
        w.decide(&w.alice.clone(), &id, "d1", "approve")
            .await
            .as_u16(),
        202
    );
    assert_eq!(w.settled(&id).await["state"], "idle");
    let events = w.events(&id).await;
    let output = of(&events, "tool.result").expect("journaled")["output"]
        .as_str()
        .unwrap()
        .to_owned();
    assert!(
        output.starts_with("stop 1 (breakpoint): prog.txt:3 in main\n  x = 1 (int)\n"),
        "{output}"
    );
    let told = serde_json::to_string(&w.chat.requests()[1].body["messages"]).unwrap();
    assert!(
        told.contains("x = 1 (int)"),
        "the model saw the stop: {told}"
    );
    assert!(
        running(&adapter).is_empty(),
        "the session ended with the call"
    );
}
