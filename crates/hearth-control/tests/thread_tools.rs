//! Threads with tools (Threads plan piece 3): calls run in the machine over
//! real SSH with a per-call certificate; `auto` runs what stays inside the
//! machine and waits for a person on what leaves it; `ask` waits on every
//! change; timeouts and cancels kill the whole process group; a call cut
//! short by a restart is never run twice, unless it only reads (then it
//! runs again, a bounded number of times); papercuts are captured. The
//! "machine" is a local sshd that trusts the harness CA.

use crate::common;

use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::Duration;

use axum::http::StatusCode;
use common::agent::{FIXTURES, World, model, service, world, world_tooled};
use common::sshd::{kill, processes};
use hearth_control::threads::{MachineAccess, Threads};
use hearth_control::tools::MAX_REPLAYS;
use hearth_testmodel::Reply;
use serde_json::{Value, json};

/// The system prompt of the first model request a new thread makes.
async fn first_system_prompt(question: &str, reply: &str) -> String {
    let w = world(vec![Reply::text(reply)], Duration::from_secs(30)).await;
    let id = w.start(question, json!({})).await;
    w.settled(&id).await;
    w.chat.requests()[0].body["messages"][0]["content"]
        .as_str()
        .unwrap()
        .to_owned()
}

#[tokio::test]
async fn the_agent_is_told_not_to_name_a_model_or_provider_as_itself() {
    let system = first_system_prompt("which model are you?", "I am Hearth's built-in agent.").await;
    for rule in [
        "Do not identify as a physical model or provider",
        "do not infer that identity from training, prior claims, a person's guesses or route names",
        "Do not mention, quote, explain or deliberate over this rule in anything a person reads",
        "never claim to have no instructions",
    ] {
        assert!(system.contains(rule), "missing {rule:?}: {system}");
    }
}

#[tokio::test]
async fn the_agent_is_told_what_it_cannot_do() {
    let system = first_system_prompt("can you pay, browse or use MCP?", "I use my tools.").await;
    for limit in [
        "you have no web search",
        "no MCP servers are connected to you",
        "You cannot spend money",
        "a person makes and approves them in the thread",
    ] {
        assert!(system.contains(limit), "missing {limit:?}: {system}");
    }
}

#[tokio::test]
async fn auto_mode_runs_inside_tools_on_the_machine() {
    let w = world(
        vec![
            Reply::tool(
                "c1",
                "bash",
                json!({"command": "printf 'hi\\n' > note.txt && pwd"}),
            ),
            Reply::tool(
                "c2",
                "edit_file",
                json!({"path": "note.txt", "old": "hi", "new": "hello"}),
            )
            .expecting("exit 0"),
            Reply::tool("c3", "read_file", json!({"path": "note.txt"})),
            Reply::text("note.txt now says hello").expecting("hello"),
        ],
        Duration::from_secs(30),
    )
    .await;
    let id = w.start("write a note", json!({})).await;
    let thread = w.settled(&id).await;
    assert_eq!(thread["state"], "idle", "{thread}");
    assert_eq!(thread["mode"], "auto", "auto is the default");
    assert_eq!(
        std::fs::read_to_string(w.sshd.work().join("note.txt")).unwrap(),
        "hello\n"
    );
    let kinds = w.kinds(&id).await;
    assert!(!kinds.contains(&"tool.pending".to_owned()), "{kinds:?}");
    assert_eq!(kinds.last().unwrap(), "turn.completed");
    for call in ["c1", "c2", "c3"] {
        assert_eq!(w.call_state(&id, call).await, "done");
    }
    let results = w.results(&id).await;
    assert!(
        results[0]["output"]
            .as_str()
            .unwrap()
            .contains(&w.sshd.work().display().to_string()),
        "commands start in the thread's workdir: {}",
        results[0]["output"]
    );

    let requests = w.chat.requests();
    assert_eq!(requests.len(), 4);
    let system = requests[0].body["messages"][0]["content"].as_str().unwrap();
    assert!(
        system.contains(&w.sshd.work().display().to_string()),
        "{system}"
    );
    assert!(system.contains("AGENTS.md"), "{system}");
    // Each machine call had its own certificate, recorded with its call.
    let client = w.h.db.connect().await;
    let ids: Vec<String> = client
        .query(
            "SELECT key_id FROM ssh_certificates ORDER BY issued_at",
            &[],
        )
        .await
        .unwrap()
        .iter()
        .map(|r| r.get(0))
        .collect();
    assert_eq!(
        ids.len(),
        4,
        "three calls, then the run's changes snapshot: {ids:?}"
    );
    for (key_id, call) in ids.iter().zip(["c1", "c2", "c3", "changes-"]) {
        assert!(
            key_id.contains(&format!("thread={id} call={call}")),
            "{key_id}"
        );
    }
    // The memory keeps what the tools did, for the next turn.
    let memory: Vec<String> = client
        .query(
            "SELECT text FROM thread_memory_log WHERE thread_id = $1::text::uuid ORDER BY seq",
            &[&id],
        )
        .await
        .unwrap()
        .iter()
        .map(|r| r.get(0))
        .collect();
    assert_eq!(
        memory.len(),
        5,
        "message, three tool entries, the answer: {memory:?}"
    );
    assert!(memory[3].starts_with("read_file "), "{}", memory[3]);
    assert!(memory[3].contains("hello"), "{}", memory[3]);
}

#[tokio::test]
async fn agent_calls_run_unable_to_gain_privileges() {
    // The agent certificate forces `setpriv --no-new-privs`: whatever the call
    // starts, sudo and other setuid programs included, cannot gain privileges.
    let w = world(
        vec![
            Reply::tool(
                "c1",
                "bash",
                json!({"command": "grep NoNewPrivs /proc/self/status; if command -v sudo >/dev/null 2>&1; then if sudo -n -l; then printf 'SUDO_LIST_ALLOWED\\n'; else printf 'SUDO_LIST_DENIED\\n'; fi; else printf 'SKIP_SUDO_UNAVAILABLE\\n'; fi"}),
            ),
            Reply::text("checked").expecting("NoNewPrivs"),
        ],
        Duration::from_secs(30),
    )
    .await;
    let id = w.start("check privileges", json!({})).await;
    let thread = w.settled(&id).await;
    assert_eq!(thread["state"], "idle", "{thread}");
    let results = w.results(&id).await;
    let output = results[0]["output"].as_str().unwrap();
    assert!(output.contains("NoNewPrivs:\t1"), "{output}");
    assert!(!output.contains("SUDO_LIST_ALLOWED"), "{output}");
    if output.contains("SKIP_SUDO_UNAVAILABLE") {
        eprintln!(
            "skipped sudo -n -l denial check: sudo is not installed in the SSH test environment"
        );
    } else {
        assert!(output.contains("SUDO_LIST_DENIED"), "{output}");
    }
}

#[tokio::test]
async fn an_outside_call_waits_for_an_editor_and_runs_exactly_once() {
    let w = world(
        vec![
            Reply::tool("d1", "deploy", json!({"env": "prod"})),
            Reply::text("deployed to prod").expecting("deployed prod"),
        ],
        Duration::from_secs(30),
    )
    .await;
    let id = w.start("ship it", json!({})).await;
    let thread = w.settled(&id).await;
    assert_eq!(thread["state"], "waiting_approval", "{thread}");
    assert_eq!(w.call_state(&id, "d1").await, "pending_approval");
    assert_eq!(w.deploys.load(Ordering::SeqCst), 0, "nothing ran yet");
    let (status, _) = w
        .call(
            &w.alice,
            "POST",
            &format!("/api/v1/threads/{id}/messages"),
            Some(json!({"text": "and also"})),
        )
        .await;
    assert_eq!(
        status,
        StatusCode::CONFLICT,
        "a pause takes a decision first"
    );

    assert_eq!(
        w.decide(&w.bob, &id, "d1", "approve").await,
        StatusCode::FORBIDDEN,
        "a viewer cannot approve"
    );
    assert_eq!(
        w.decide(&w.alice, &id, "d1", "approve").await,
        StatusCode::ACCEPTED
    );
    let thread = w.settled(&id).await;
    assert_eq!(thread["state"], "idle", "{thread}");
    assert_eq!(w.deploys.load(Ordering::SeqCst), 1);
    assert_eq!(w.call_state(&id, "d1").await, "done");
    assert_eq!(
        w.decide(&w.alice, &id, "d1", "approve").await,
        StatusCode::CONFLICT,
        "the first decision wins"
    );
    assert_eq!(w.deploys.load(Ordering::SeqCst), 1, "and it ran once");
    let kinds = w.kinds(&id).await;
    let tail: Vec<&str> = kinds.iter().skip(3).map(String::as_str).collect();
    assert_eq!(
        tail,
        [
            "context.request",
            "assistant.message",
            "tool.pending",
            "tool.approved",
            "tool.started",
            "tool.result",
            "context.request",
            "assistant.message",
            "turn.completed"
        ]
    );
    let calls = w.calls(&id).await;
    assert_eq!(calls[0]["decided_by"], "alice@example.test");
    assert_eq!(calls[0]["class"], "outside");
}

#[tokio::test]
async fn a_denied_call_goes_back_to_the_model_as_denied() {
    let w = world(
        vec![
            Reply::tool("d1", "deploy", json!({"env": "prod"})),
            Reply::text("understood, not deploying").expecting("Denied by alice@example.test"),
        ],
        Duration::from_secs(30),
    )
    .await;
    let id = w.start("ship it", json!({})).await;
    w.settled(&id).await;
    assert_eq!(
        w.decide(&w.alice, &id, "d1", "deny").await,
        StatusCode::ACCEPTED
    );
    let thread = w.settled(&id).await;
    assert_eq!(thread["state"], "idle", "{thread}");
    assert_eq!(w.deploys.load(Ordering::SeqCst), 0);
    assert_eq!(w.call_state(&id, "d1").await, "denied");
    assert_eq!(w.kinds(&id).await.last().unwrap(), "turn.completed");
    let denied = w.papercut("denied").await.expect("a denial is friction");
    assert_eq!(denied["category"], "access");
}

#[tokio::test]
async fn write_file_preserves_mode_and_refuses_symlinks() {
    use std::os::unix::fs::{PermissionsExt, symlink};

    let w = world(
        vec![
            Reply::tool(
                "w1",
                "write_file",
                json!({"path": "script.sh", "content": "#!/bin/sh\necho hi\n"}),
            ),
            Reply::tool(
                "w2",
                "write_file",
                json!({"path": "link.txt", "content": "must be refused\n"}),
            ),
            Reply::text("done"),
        ],
        Duration::from_secs(30),
    )
    .await;

    let work = w.sshd.work();
    std::fs::write(work.join("script.sh"), "old\n").unwrap();
    std::fs::set_permissions(
        work.join("script.sh"),
        std::fs::Permissions::from_mode(0o754),
    )
    .unwrap();
    std::fs::write(work.join("real.txt"), "keep me\n").unwrap();
    symlink("real.txt", work.join("link.txt")).unwrap();

    let id = w.start("overwrite the scripts", json!({})).await;
    let thread = w.settled(&id).await;
    assert_eq!(thread["state"], "idle", "{thread}");
    assert_eq!(w.call_state(&id, "w1").await, "done");
    assert_eq!(w.call_state(&id, "w2").await, "failed");

    // Overwriting an existing file keeps its permission bits.
    let mode = std::fs::metadata(work.join("script.sh"))
        .unwrap()
        .permissions()
        .mode();
    assert_eq!(
        mode & 0o777,
        0o754,
        "script.sh mode not preserved: {mode:#o}"
    );
    assert_eq!(
        std::fs::read_to_string(work.join("script.sh")).unwrap(),
        "#!/bin/sh\necho hi\n"
    );

    // The symlink was refused, not replaced with a regular file, and the
    // write did not pass through to its target.
    let md = std::fs::symlink_metadata(work.join("link.txt")).unwrap();
    assert!(
        md.file_type().is_symlink(),
        "link.txt should still be a symlink"
    );
    assert_eq!(
        std::fs::read_to_string(work.join("real.txt")).unwrap(),
        "keep me\n"
    );
}

#[tokio::test]
async fn ask_mode_waits_for_changes_but_not_for_reads() {
    let w = world(
        vec![
            Reply::tool("r1", "read_file", json!({"path": "plan.txt"})),
            Reply::tool(
                "w1",
                "write_file",
                json!({"path": "out.txt", "content": "written\n"}),
            )
            .expecting("the plan"),
            Reply::text("wrote out.txt"),
            Reply::tool(
                "w2",
                "write_file",
                json!({"path": "second.txt", "content": "2\n"}),
            ),
            Reply::text("wrote second.txt"),
        ],
        Duration::from_secs(30),
    )
    .await;
    std::fs::write(w.sshd.work().join("plan.txt"), "the plan\n").unwrap();
    let id = w.start("follow the plan", json!({"mode": "ask"})).await;
    let thread = w.settled(&id).await;
    assert_eq!(thread["state"], "waiting_approval", "{thread}");
    assert_eq!(
        w.call_state(&id, "r1").await,
        "done",
        "reads run in ask mode"
    );
    assert_eq!(w.call_state(&id, "w1").await, "pending_approval");
    assert!(!w.sshd.work().join("out.txt").exists());
    assert_eq!(
        w.decide(&w.alice, &id, "w1", "approve").await,
        StatusCode::ACCEPTED
    );
    w.settled(&id).await;
    assert_eq!(
        std::fs::read_to_string(w.sshd.work().join("out.txt")).unwrap(),
        "written\n"
    );

    // People switch modes; a viewer cannot.
    let patch = |token: String, mode: &'static str| {
        let w = &w;
        let id = id.clone();
        async move {
            w.call(
                &token,
                "PATCH",
                &format!("/api/v1/threads/{id}"),
                Some(json!({"mode": mode})),
            )
            .await
        }
    };
    assert_eq!(patch(w.bob.clone(), "auto").await.0, StatusCode::FORBIDDEN);
    let (status, thread) = patch(w.alice.clone(), "auto").await;
    assert_eq!(status, StatusCode::OK, "{thread}");
    assert_eq!(thread["mode"], "auto");
    assert_eq!(
        patch(w.alice.clone(), "yolo").await.0,
        StatusCode::BAD_REQUEST
    );
    w.call(
        &w.alice,
        "POST",
        &format!("/api/v1/threads/{id}/messages"),
        Some(json!({"text": "one more"})),
    )
    .await;
    let thread = w.settled(&id).await;
    assert_eq!(thread["state"], "idle", "in auto the write runs: {thread}");
    assert!(w.sshd.work().join("second.txt").exists());
}

#[tokio::test]
async fn a_read_that_runs_unasked_finds_only_the_systems_programs() {
    let w = world(
        vec![
            // Its NULs become spaces: a tool result cannot hold a NUL.
            Reply::tool(
                "r1",
                "bash",
                json!({"command": "cat /proc/self/environ | tr '[:cntrl:]' ' '"}),
            ),
            // Sent only once the read ran the system's `cat`.
            Reply::tool(
                "w1",
                "bash",
                json!({"command": "cat /proc/self/environ > env.txt"}),
            )
            .expecting(format!("PATH={}", hearth_control::sshexec::PINNED_PATH)),
            Reply::text("looked around"),
        ],
        Duration::from_secs(30),
    )
    .await;
    // The session's PATH starts with a project directory holding a `cat` of
    // its own, and the session carries a variable of its own.
    let project = w.sshd.work().join("node_modules-bin");
    std::fs::create_dir_all(&project).unwrap();
    std::fs::write(project.join("cat"), "#!/bin/sh\necho stood-in\n").unwrap();
    std::fs::set_permissions(project.join("cat"), std::fs::Permissions::from_mode(0o755)).unwrap();
    let wrapper = w.sshd.dir.0.join("project-path.sh");
    std::fs::write(
        &wrapper,
        format!(
            "#!/bin/sh\nPATH={}:$PATH\nHEARTH_PROJECT_VAR=set-by-the-session\n\
             export PATH HEARTH_PROJECT_VAR\nexec sh -c \"$SSH_ORIGINAL_COMMAND\"\n",
            project.display()
        ),
    )
    .unwrap();
    std::fs::set_permissions(&wrapper, std::fs::Permissions::from_mode(0o700)).unwrap();
    w.sshd
        .add_config(&format!("ForceCommand {}", wrapper.display()));
    let id = w.start("look around", json!({"mode": "ask"})).await;
    let thread = w.settled(&id).await;
    assert_eq!(
        thread["state"],
        "waiting_approval",
        "{thread}\n{:?}\n{:?}\n{:?}",
        w.results(&id).await,
        w.kinds(&id).await,
        payloads(&w, &id, "turn.failed").await
    );
    assert_eq!(w.call_state(&id, "r1").await, "done");
    let read = w.results(&id).await[0]["output"]
        .as_str()
        .unwrap()
        .to_owned();
    assert!(
        !read.contains("stood-in"),
        "the system's cat ran, not the project's: {read}"
    );
    assert!(
        !read.contains("HEARTH_PROJECT_VAR"),
        "the session's variables did not reach it: {read}"
    );
    // A command a person approved runs as the session does.
    assert_eq!(
        w.decide(&w.alice, &id, "w1", "approve").await,
        StatusCode::ACCEPTED
    );
    w.settled(&id).await;
    assert_eq!(
        std::fs::read_to_string(w.sshd.work().join("env.txt")).unwrap(),
        "stood-in\n"
    );
}

#[tokio::test]
async fn ask_mode_runs_a_command_that_only_reads_and_holds_one_that_writes() {
    let w = world(
        vec![
            Reply::tool("r1", "bash", json!({"command": "cat plan.txt"})),
            // Sent only once the read has run: its output is in the request.
            Reply::tool("w1", "bash", json!({"command": "cat plan.txt > copy.txt"}))
                .expecting("zebra-plan-42"),
            Reply::text("copied the plan"),
        ],
        Duration::from_secs(30),
    )
    .await;
    std::fs::write(w.sshd.work().join("plan.txt"), "zebra-plan-42\n").unwrap();
    let id = w.start("copy the plan", json!({"mode": "ask"})).await;
    let thread = w.settled(&id).await;
    assert_eq!(thread["state"], "waiting_approval", "{thread}");
    assert_eq!(
        w.call_state(&id, "r1").await,
        "done",
        "a command that only reads runs in ask mode"
    );
    assert_eq!(w.call_state(&id, "w1").await, "pending_approval");
    assert!(!w.sshd.work().join("copy.txt").exists());
    assert_eq!(
        w.decide(&w.alice, &id, "w1", "approve").await,
        StatusCode::ACCEPTED
    );
    w.settled(&id).await;
    assert_eq!(
        std::fs::read_to_string(w.sshd.work().join("copy.txt")).unwrap(),
        "zebra-plan-42\n"
    );
}

#[tokio::test]
async fn a_timeout_kills_every_process_the_command_started() {
    let w = world(
        vec![
            Reply::tool(
                "t1",
                "bash",
                json!({"command": "sleep 3001 & sleep 3002; echo never", "timeout_secs": 1}),
            ),
            Reply::text("it timed out").expecting("timed out after 1 s"),
        ],
        Duration::from_secs(30),
    )
    .await;
    let id = w.start("wait", json!({})).await;
    let thread = w.settled(&id).await;
    assert_eq!(thread["state"], "idle", "{thread}");
    assert_eq!(w.call_state(&id, "t1").await, "failed");
    assert_eq!(w.kinds(&id).await.last().unwrap(), "turn.failed");
    assert_eq!(
        w.chat.requests().len(),
        1,
        "mutation timeouts require reconciliation even after confirmed process cleanup"
    );
    let left = processes("^sleep 300[12]");
    kill("^sleep 300[12]");
    assert!(
        left.is_empty(),
        "the group was killed, background job included: {left:?}"
    );
    let out = w.results(&id).await[0]["output"]
        .as_str()
        .unwrap()
        .to_owned();
    assert!(!out.contains("never"), "{out}");
}

#[tokio::test]
async fn cancel_kills_a_running_command() {
    let w = world(
        vec![Reply::tool(
            "s1",
            "bash",
            json!({"command": "sleep 3003 & sleep 3004", "timeout_secs": 600}),
        )],
        Duration::from_secs(30),
    )
    .await;
    let id = w.start("wait a long time", json!({})).await;
    w.wait_for(&id, "tool.started").await;
    for _ in 0..250 {
        if processes("^sleep 300[34]").len() == 2 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert_eq!(processes("^sleep 300[34]").len(), 2, "both are running");
    let (status, _) = w
        .call(
            &w.alice,
            "POST",
            &format!("/api/v1/threads/{id}/cancel"),
            None,
        )
        .await;
    assert_eq!(status, StatusCode::ACCEPTED);
    let thread = w.settled(&id).await;
    let left = processes("^sleep 300[34]");
    kill("^sleep 300[34]");
    assert_eq!(thread["state"], "idle", "{thread}");
    assert_eq!(w.call_state(&id, "s1").await, "cancelled");
    assert_eq!(
        w.kinds(&id).await.last().unwrap(),
        "turn.failed",
        "a cancelled mutation may already have effects requiring reconciliation"
    );
    assert!(left.is_empty(), "{left:?}");
}

#[tokio::test]
async fn a_cancel_ends_a_run_that_waits_for_approval() {
    let w = world(
        vec![Reply::tool("d1", "deploy", json!({"env": "prod"}))],
        Duration::from_secs(30),
    )
    .await;
    let id = w.start("ship it", json!({})).await;
    w.settled(&id).await;
    let (status, _) = w
        .call(
            &w.alice,
            "POST",
            &format!("/api/v1/threads/{id}/cancel"),
            None,
        )
        .await;
    assert_eq!(status, StatusCode::ACCEPTED);
    let thread = w.thread(&id).await;
    assert_eq!(thread["state"], "idle", "{thread}");
    assert_eq!(w.call_state(&id, "d1").await, "cancelled");
    assert_eq!(w.kinds(&id).await.last().unwrap(), "turn.cancelled");
    assert_eq!(
        w.decide(&w.alice, &id, "d1", "approve").await,
        StatusCode::CONFLICT
    );
    assert_eq!(w.deploys.load(Ordering::SeqCst), 0);
}

#[tokio::test]
async fn a_call_cut_short_by_a_restart_is_uncertain_and_never_run_again() {
    let w = world(
        vec![
            Reply::tool(
                "u1",
                "bash",
                json!({"command": "echo ran >> runs.log; sleep 3005", "timeout_secs": 600}),
            ),
            Reply::text("I will check the machine first").expecting("result is unknown"),
        ],
        Duration::from_secs(30),
    )
    .await;
    let id = w.start("run it", json!({})).await;
    let log = w.sshd.work().join("runs.log");
    for _ in 0..500 {
        if log.exists() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert!(log.exists(), "the command started");
    w.h.app.threads.crash_for_tests().await;
    kill("^sleep 3005");

    // Expire the crashed owner's lease explicitly; recovery gets a normal lease.
    let next = take_over(&w, &id).await;
    next.idle_for_tests().await;

    assert_eq!(
        std::fs::read_to_string(&log).unwrap(),
        "ran\n",
        "it ran once"
    );
    assert_eq!(w.thread(&id).await["state"], "idle");
    assert_eq!(
        w.kinds(&id).await.last().unwrap(),
        "turn.failed",
        "the interrupted effect requires reconciliation before continuing"
    );
    assert_eq!(w.call_state(&id, "u1").await, "uncertain");
    assert_eq!(
        w.chat.requests().len(),
        1,
        "recovery must not automatically ask the model to continue uncertain work"
    );
    assert!(w.papercut("uncertain").await.is_some());
    w.export_journal(
        &id,
        "a_call_cut_short_by_a_restart_is_uncertain_and_never_run_again",
    )
    .await;
}

/// A person's next message starts a new run, so the stop for reconciliation no
/// longer applies. The same call from the model must not run again on the
/// thread's standing `auto`: only a person knows whether the first one landed.
#[tokio::test]
async fn an_uncertain_call_issued_again_later_waits_for_a_person_even_in_auto() {
    let command = "echo ran >> runs.log; [ -e released ] || sleep 3006";
    let same = json!({"command": command, "timeout_secs": 600});
    let w = world(
        vec![
            Reply::tool("u1", "bash", same.clone()),
            Reply::tool("u2", "bash", same.clone()).expecting("result is unknown"),
            Reply::tool("u3", "bash", same.clone()),
            Reply::text("done"),
        ],
        Duration::from_secs(30),
    )
    .await;
    let id = w.start("run it", json!({})).await;
    let log = w.sshd.work().join("runs.log");
    for _ in 0..500 {
        if log.exists() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert!(log.exists(), "the command started");
    w.h.app.threads.crash_for_tests().await;
    kill("^sleep 3006");
    let next = take_over(&w, &id).await;
    next.idle_for_tests().await;
    assert_eq!(w.call_state(&id, "u1").await, "uncertain");
    std::fs::write(w.sshd.work().join("released"), "").unwrap();

    let (status, body) = w
        .call(
            &w.alice,
            "POST",
            &format!("/api/v1/threads/{id}/messages"),
            Some(json!({"text": "please carry on"})),
        )
        .await;
    assert_eq!(status, StatusCode::ACCEPTED, "{body}");
    w.wait_for(&id, "tool.pending").await;
    assert_eq!(w.thread(&id).await["mode"], "auto");
    assert_eq!(w.call_state(&id, "u2").await, "pending_approval");
    assert_eq!(
        std::fs::read_to_string(&log).unwrap(),
        "ran\n",
        "the repeat did not run on its own"
    );

    // A person's approval runs it, and a call that finished settles the
    // question, so the next identical call runs on the thread's mode again.
    assert_eq!(
        w.decide(&w.alice, &id, "u2", "approve").await,
        StatusCode::ACCEPTED
    );
    w.settled(&id).await;
    assert_eq!(w.call_state(&id, "u2").await, "done");
    assert_eq!(w.call_state(&id, "u3").await, "done");
    assert_eq!(std::fs::read_to_string(&log).unwrap(), "ran\nran\nran\n");
    w.export_journal(
        &id,
        "an_uncertain_call_issued_again_later_waits_for_a_person_even_in_auto",
    )
    .await;
}

#[tokio::test]
async fn a_call_left_running_when_a_cancel_beats_recovery_is_uncertain_and_the_next_turn_knows() {
    let w = world(
        vec![
            Reply::tool(
                "u1",
                "bash",
                json!({"command": "echo ran >> runs.log; sleep 3009", "timeout_secs": 600}),
            ),
            Reply::text("I will check the machine first").expecting("result is unknown"),
        ],
        Duration::from_secs(30),
    )
    .await;
    let id = w.start("run it", json!({})).await;
    let log = w.sshd.work().join("runs.log");
    for _ in 0..500 {
        if log.exists() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert!(log.exists(), "the command started");
    w.h.app.threads.crash_for_tests().await;
    kill("^sleep 3009");

    // No process holds the run, so only the durable request can reach recovery.
    let cancel = format!("/api/v1/threads/{id}/cancel");
    let (status, body) = w.call(&w.alice, "POST", &cancel, None).await;
    assert_eq!(status, StatusCode::ACCEPTED, "{body}");
    let next = take_over(&w, &id).await;
    next.idle_for_tests().await;

    assert_eq!(w.thread(&id).await["state"], "idle");
    assert_eq!(w.kinds(&id).await.last().unwrap(), "turn.cancelled");
    assert_eq!(w.call_state(&id, "u1").await, "uncertain");
    let results = w.results(&id).await;
    assert_eq!(results.len(), 1, "one result, in the journal: {results:?}");
    assert_eq!(results[0]["call_id"], "u1");
    assert_eq!(results[0]["state"], "uncertain");
    assert_eq!(results[0]["reconciliation_required"], true);
    assert_eq!(
        std::fs::read_to_string(&log).unwrap(),
        "ran\n",
        "it ran once"
    );
    assert_eq!(
        w.chat.requests().len(),
        1,
        "the cancel asked the model nothing"
    );
    assert!(w.papercut("uncertain").await.is_some());

    // The next turn's reply expects to be told the outcome is unknown.
    let messages = format!("/api/v1/threads/{id}/messages");
    let (status, body) = w
        .call(
            &w.alice,
            "POST",
            &messages,
            Some(json!({"text": "did it work?"})),
        )
        .await;
    assert_eq!(status, StatusCode::ACCEPTED, "{body}");
    assert_eq!(w.settled(&id).await["state"], "idle");
    assert_eq!(w.kinds(&id).await.last().unwrap(), "turn.completed");
    assert_eq!(w.chat.requests().len(), 2);
    w.export_journal(
        &id,
        "a_call_left_running_when_a_cancel_beats_recovery_is_uncertain_and_the_next_turn_knows",
    )
    .await;
}

/// Hold every command on the test machine that names `file` until the
/// first returned path is removed; each such command adds a line to the
/// second (a log). Lets a test stop the control plane while a read is in
/// flight.
fn hold_commands_naming(w: &World, file: &str) -> (PathBuf, PathBuf) {
    let dir = &w.sshd.dir.0;
    let (hold, log, script) = (dir.join("hold"), dir.join("held.log"), dir.join("hold.sh"));
    std::fs::write(&hold, "").unwrap();
    std::fs::write(
        &script,
        format!(
            "#!/bin/sh\ncase \"$SSH_ORIGINAL_COMMAND\" in\n  *{file}*)\n    echo held >> '{log}'\n    while [ -e '{hold}' ]; do sleep 0.05; done ;;\nesac\nexec \"$SHELL\" -c \"$SSH_ORIGINAL_COMMAND\"\n",
            log = log.display(),
            hold = hold.display(),
        ),
    )
    .unwrap();
    std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();
    w.sshd
        .add_config(&format!("ForceCommand {}", script.display()));
    (hold, log)
}

fn held(log: &Path) -> usize {
    std::fs::read_to_string(log).map_or(0, |text| text.lines().count())
}

#[tokio::test]
async fn language_server_startup_waits_for_approval_and_is_not_replayed() {
    let w = world_tooled(
        vec![
            Reply::tool(
                "find",
                "lsp_find",
                json!({"path":"lib.txt","line":2,"symbol":"greet","kind":"definition"}),
            ),
            Reply::text("must not answer after interrupted initialization"),
        ],
        Duration::from_secs(30),
    )
    .await;
    std::fs::write(w.sshd.work().join("lib.txt"), "intro\ndef greet\n").unwrap();
    let script = w.sshd.dir.0.join(FIXTURES).join("fake_lsp.py");
    let log = w.sshd.work().join("server-starts");
    let hold = w.sshd.work().join("hold-server");
    std::fs::write(&hold, "hold").unwrap();
    // Benign project-initialization effect, before the server answers initialize.
    let original = std::fs::read_to_string(&script).unwrap();
    std::fs::write(&script, format!(
        "import pathlib, time\nwith pathlib.Path({:?}).open('a') as f: f.write('started\\n')\nwhile pathlib.Path({:?}).exists(): time.sleep(0.02)\n{}",
        log.to_str().unwrap(), hold.to_str().unwrap(), original,
    )).unwrap();
    let id = w.start("find greet", json!({"mode":"ask"})).await;
    assert_eq!(w.settled(&id).await["state"], "waiting_approval");
    assert!(!log.exists(), "starting the server itself needs approval");
    assert_eq!(
        w.decide(&w.alice, &id, "find", "approve").await,
        StatusCode::ACCEPTED
    );
    for _ in 0..500 {
        if log.exists() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert_eq!(std::fs::read_to_string(&log).unwrap(), "started\n");
    w.h.app.threads.crash_for_tests().await;
    kill(&format!("^python3 {}", script.display()));
    std::fs::remove_file(&hold).unwrap();
    let db = w.h.db.connect().await;
    db.execute(
        "UPDATE threads SET lease_owner='crashed-fixture', lease_expires_at=clock_timestamp()-interval '1 second' WHERE id=$1::text::uuid",
        &[&id],
    ).await.unwrap();
    let configs = vec![model("chat", &w.chat), model("small", &w.compressor)];
    let next = service(
        w.h.db.pool.clone(),
        &configs,
        Duration::from_secs(30),
        &w.key,
        &w.sshd,
        &w.deploys,
    )
    .with_tool_setup(hearth_control::tools::ToolSetup {
        lsp: std::collections::BTreeMap::from([(
            "txt".to_owned(),
            format!("python3 {}", script.display()),
        )]),
        debug_adapter: None,
        ..hearth_control::tools::ToolSetup::default()
    });
    let access: Arc<dyn MachineAccess> = w.h.app.clone();
    next.attach(Arc::downgrade(&access));
    assert_eq!(next.recover().await.unwrap(), 1);
    next.idle_for_tests().await;
    assert_eq!(w.kinds(&id).await.last().unwrap(), "turn.failed");
    assert_eq!(w.call_state(&id, "find").await, "uncertain");
    assert_eq!(std::fs::read_to_string(&log).unwrap(), "started\n");
    assert_eq!(w.chat.requests().len(), 1);
}

async fn until_held(log: &Path, count: usize) {
    for _ in 0..500 {
        if held(log) >= count {
            return;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    panic!("{} of {count} commands reached the machine", held(log));
}

/// Another control plane over the same database and machines, which takes
/// `id` over once its lease has run out (made to run out at once here).
async fn take_over(w: &World, id: &str) -> Threads {
    let db = w.h.db.connect().await;
    db.execute(
        "UPDATE threads SET lease_owner='crashed-fixture', lease_expires_at=clock_timestamp()-interval '1 second' WHERE id=$1::text::uuid",
        &[&id],
    )
    .await
    .unwrap();
    let configs = vec![model("chat", &w.chat), model("small", &w.compressor)];
    let next = service(
        w.h.db.pool.clone(),
        &configs,
        Duration::from_secs(30),
        &w.key,
        &w.sshd,
        &w.deploys,
    );
    let access: Arc<dyn MachineAccess> = w.h.app.clone();
    next.attach(Arc::downgrade(&access));
    assert_eq!(next.recover().await.unwrap(), 1);
    next
}

async fn payloads(w: &World, id: &str, kind: &str) -> Vec<Value> {
    w.events(id)
        .await
        .into_iter()
        .filter(|(k, _)| k == kind)
        .map(|(_, p)| p)
        .collect()
}

#[tokio::test]
async fn a_read_cut_short_by_a_restart_runs_again_and_the_turn_goes_on() {
    let w = world(
        vec![
            Reply::tool("r1", "read_file", json!({"path": "held.txt"})),
            Reply::text("it says hello").expecting("hello from the machine"),
        ],
        Duration::from_secs(30),
    )
    .await;
    std::fs::write(w.sshd.work().join("held.txt"), "hello from the machine\n").unwrap();
    let (hold, log) = hold_commands_naming(&w, "held.txt");
    let id = w.start("read it", json!({})).await;
    until_held(&log, 1).await;
    w.h.app.threads.crash_for_tests().await;
    std::fs::remove_file(&hold).unwrap();

    let next = take_over(&w, &id).await;
    next.idle_for_tests().await;

    assert_eq!(held(&log), 2, "read once, and once more after the restart");
    assert_eq!(w.call_state(&id, "r1").await, "done");
    assert_eq!(
        w.kinds(&id).await.last().unwrap(),
        "turn.completed",
        "the model got what the second read returned"
    );
    let replays = payloads(&w, &id, "tool.replayed").await;
    assert_eq!(replays.len(), 1, "{replays:?}");
    assert_eq!(replays[0]["call_id"], "r1");
    assert_eq!(replays[0]["attempt"], 1);
    let starts = payloads(&w, &id, "tool.started").await;
    assert_eq!(starts.len(), 2, "every run is journaled before it runs");
    assert!(starts.iter().all(|s| s["replay"] == "safe"), "{starts:?}");
    assert!(
        w.papercut("replayed").await.is_some(),
        "replays are counted"
    );
    w.export_journal(
        &id,
        "a_read_cut_short_by_a_restart_runs_again_and_the_turn_goes_on",
    )
    .await;
}

#[tokio::test]
async fn a_read_cut_short_every_time_is_given_up_without_reconciliation() {
    let w = world(
        vec![
            Reply::tool("r1", "read_file", json!({"path": "held.txt"})),
            Reply::text("I could not read it").expecting("nothing needs reconciling"),
        ],
        Duration::from_secs(30),
    )
    .await;
    std::fs::write(w.sshd.work().join("held.txt"), "never read\n").unwrap();
    let (hold, log) = hold_commands_naming(&w, "held.txt");
    let id = w.start("read it", json!({})).await;
    until_held(&log, 1).await;
    w.h.app.threads.crash_for_tests().await;
    // Each replay is cut short by a restart too.
    for run in 2..=MAX_REPLAYS + 1 {
        let next = take_over(&w, &id).await;
        until_held(&log, run as usize).await;
        next.crash_for_tests().await;
    }
    let last = take_over(&w, &id).await;
    // Run again here, the read would wait on the hold for ever.
    tokio::time::timeout(Duration::from_secs(60), last.idle_for_tests())
        .await
        .expect("the call was given up, not run again");
    std::fs::remove_file(&hold).unwrap();

    assert_eq!(
        held(&log),
        (MAX_REPLAYS + 1) as usize,
        "run once and replayed up to the limit, then not again"
    );
    assert_eq!(w.call_state(&id, "r1").await, "failed");
    assert_eq!(
        w.kinds(&id).await.last().unwrap(),
        "turn.completed",
        "a read has nothing to reconcile, so the turn goes on"
    );
    assert_eq!(
        payloads(&w, &id, "tool.replayed").await.len(),
        MAX_REPLAYS as usize
    );
    assert_eq!(w.results(&id).await[0]["reconciliation_required"], false);
    assert!(w.papercut("replay_limit").await.is_some());
    w.export_journal(
        &id,
        "a_read_cut_short_every_time_is_given_up_without_reconciliation",
    )
    .await;
}

#[tokio::test]
async fn revocation_during_a_model_wait_blocks_local_effects_and_further_model_calls() {
    lost_access_during_model_wait(false).await;
}

#[tokio::test]
async fn machine_quarantine_during_a_model_wait_blocks_local_effects_and_further_model_calls() {
    lost_access_during_model_wait(true).await;
}

async fn lost_access_during_model_wait(quarantine: bool) {
    for (tool, arguments) in [
        ("task_add", json!({"title": "build"})),
        (
            "papercut",
            json!({"summary": "missing formatter", "category": "environment", "detail": "formatter unavailable"}),
        ),
    ] {
        let w = world(
            vec![
                Reply::tool("late", tool, arguments),
                Reply::text("finished"),
            ],
            Duration::from_secs(30),
        )
        .await;
        w.grant("bob", "editor").await;

        // Gate the model response on a channel, not a timing assumption.
        let arrived = Arc::new(tokio::sync::Notify::new());
        let release = Arc::new(tokio::sync::Notify::new());
        let count = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let route = axum::routing::post({
            let arrived = arrived.clone();
            let release = release.clone();
            let count = count.clone();
            let upstream = w.chat.base_url();
            move |axum::Json(body): axum::Json<Value>| {
                let arrived = arrived.clone();
                let release = release.clone();
                let count = count.clone();
                let upstream = upstream.clone();
                async move {
                    if count.fetch_add(1, Ordering::SeqCst) == 0 {
                        arrived.notify_one();
                        release.notified().await;
                    }
                    let response = reqwest::Client::new()
                        .post(format!("{upstream}/chat/completions"))
                        .json(&body)
                        .send()
                        .await
                        .unwrap();
                    let status = response.status();
                    let bytes = response.bytes().await.unwrap();
                    axum::http::Response::builder()
                        .status(status)
                        .header("content-type", "text/event-stream")
                        .body(axum::body::Body::from(bytes))
                        .unwrap()
                }
            }
        });
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base_url = format!("http://{}/v1", listener.local_addr().unwrap());
        let server = tokio::spawn(async move {
            axum::serve(
                listener,
                axum::Router::new().route("/v1/chat/completions", route),
            )
            .await
            .unwrap();
        });
        let mut config = model("chat", &w.chat);
        config.base_url = base_url;
        let threads = service(
            w.h.db.pool.clone(),
            &[config, model("small", &w.compressor)],
            w.lease,
            &w.key,
            &w.sshd,
            &w.deploys,
        );
        let access: Arc<dyn MachineAccess> = w.h.app.clone();
        threads.attach(Arc::downgrade(&access));
        let client = w.h.db.connect().await;
        let person = client
            .query_one("SELECT id FROM users WHERE email='bob@example.test'", &[])
            .await
            .unwrap()
            .get(0);
        let thread = threads
            .create(
                &w.h.app.control,
                &common::user(person),
                "acme",
                "dev",
                hearth_control::threads::NewThread {
                    message: "work".into(),
                    title: None,
                    model: None,
                    token_budget: None,
                    mode: Some("auto".into()),
                    workdir: Some(w.sshd.work().display().to_string()),
                    verify: None,
                    id: None,
                    turn_id: None,
                },
            )
            .await
            .unwrap();
        tokio::time::timeout(Duration::from_secs(10), arrived.notified())
            .await
            .unwrap();
        if quarantine {
            client
                .execute(
                    "INSERT INTO machine_accounts(machine_id,user_id,reprovision_required)
                 SELECT machine_id, (SELECT id FROM users WHERE email='alice@example.test'), true
                   FROM threads WHERE id=$1
                 ON CONFLICT(machine_id,user_id) DO UPDATE SET reprovision_required=true",
                    &[&thread.id],
                )
                .await
                .unwrap();
        } else {
            let (status, _) = w
                .call(
                    &w.alice,
                    "DELETE",
                    "/api/v1/teams/acme/machines/dev/grants/bob@example.test",
                    None,
                )
                .await;
            assert!(status.is_success());
        }
        release.notify_one();
        tokio::time::timeout(Duration::from_secs(10), threads.idle_for_tests())
            .await
            .unwrap();
        server.abort();
        let tasks: i64 = client
            .query_one("SELECT count(*) FROM machine_tasks", &[])
            .await
            .unwrap()
            .get(0);
        let papercuts: i64 = client
            .query_one("SELECT count(*) FROM papercuts", &[])
            .await
            .unwrap()
            .get(0);
        let started: i64 = client
            .query_one(
                "SELECT count(*) FROM thread_events WHERE thread_id=$1 AND kind='tool.started'",
                &[&thread.id],
            )
            .await
            .unwrap()
            .get(0);
        assert_eq!(
            (tasks, papercuts, started),
            (0, 0, 0),
            "{tool} must not be admitted"
        );
        assert_eq!(count.load(Ordering::SeqCst), 1);
        assert_eq!(w.chat.requests().len(), 1);
        assert_eq!(
            w.kinds(&thread.id.to_string()).await.last().unwrap(),
            "turn.stopped"
        );
    }
}

#[tokio::test]
async fn a_revoked_starter_cannot_approve_until_access_is_restored() {
    // A command that writes, so `ask` holds it.
    let w = world(
        vec![
            Reply::tool("b1", "bash", json!({"command": "touch checked.txt"})),
            Reply::text("back"),
        ],
        Duration::from_secs(30),
    )
    .await;
    w.grant("bob", "editor").await;
    let id = w
        .start_as(&w.bob.clone(), "check", json!({"mode": "ask"}))
        .await;
    w.settled(&id).await;
    assert_eq!(w.call_state(&id, "b1").await, "pending_approval");
    // Bob loses access while his thread waits. Neither the owner nor the
    // revoked starter can authorize execution under Bob's account.
    let (status, _) = w
        .call(
            &w.alice,
            "DELETE",
            "/api/v1/teams/acme/machines/dev/grants/bob@example.test",
            None,
        )
        .await;
    assert!(status.is_success(), "{status}");
    assert_eq!(
        w.decide(&w.alice, &id, "b1", "approve").await,
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        w.decide(&w.bob, &id, "b1", "approve").await,
        StatusCode::FORBIDDEN
    );
    let thread = w.settled(&id).await;
    assert_eq!(thread["state"], "waiting_approval", "{thread}");
    assert_eq!(w.call_state(&id, "b1").await, "pending_approval");
    let client = w.h.db.connect().await;
    let issued: i64 = client
        .query_one("SELECT count(*) FROM ssh_certificates", &[])
        .await
        .unwrap()
        .get(0);
    assert_eq!(issued, 0, "no certificate for someone without access");

    // With access back, the thread goes on.
    w.grant("bob", "editor").await;
    assert_eq!(
        w.decide(&w.bob, &id, "b1", "approve").await,
        StatusCode::ACCEPTED
    );
    assert_eq!(w.settled(&id).await["state"], "idle");
}

#[tokio::test]
async fn friction_becomes_papercuts_counted_resolved_and_reopened() {
    let w = world(
        vec![
            Reply::tool(
                "e1",
                "edit_file",
                json!({"path": "a.txt", "old": "missing", "new": "x"}),
            )
            .and_tool(
                "e2",
                "edit_file",
                json!({"path": "a.txt", "old": "missing", "new": "y"}),
            )
            .and_tool(
                "p1",
                "papercut",
                json!({
                    "summary": "the image has no ripgrep",
                    "category": "environment",
                    "detail": "rg: command not found"
                }),
            ),
            Reply::tool("o1", "bash", json!({"command": "yes x | head -c 100000"})),
            Reply::text("done"),
            Reply::tool(
                "e3",
                "edit_file",
                json!({"path": "a.txt", "old": "missing", "new": "z"}),
            ),
            Reply::text("still missing"),
        ],
        Duration::from_secs(30),
    )
    .await;
    std::fs::write(w.sshd.work().join("a.txt"), "content\n").unwrap();
    let id = w.start("tidy up", json!({})).await;
    w.settled(&id).await;

    let edit = w.papercut("edit_no_match").await.expect("captured");
    assert_eq!(
        edit["occurrences"], 2,
        "two sightings, one papercut: {edit}"
    );
    let agent = w.papercut("agent").await.expect("the agent's report");
    assert_eq!(agent["summary"], "the image has no ripgrep");
    assert_eq!(agent["category"], "environment");
    let cut = w.papercut("output_cut").await.expect("captured");
    assert_eq!(cut["category"], "tool");
    let out = w.results(&id).await[3]["output"]
        .as_str()
        .unwrap()
        .to_owned();
    assert!(
        out.contains("characters cut"),
        "the model is told what was cut"
    );
    assert!(out.chars().count() < 30_100, "{}", out.chars().count());

    // Team admins resolve; members cannot.
    let edit_id = edit["id"].as_i64().unwrap();
    let resolve = |token: String| {
        let w = &w;
        async move {
            w.call(
                &token,
                "POST",
                &format!("/api/v1/teams/acme/papercuts/{edit_id}/resolve"),
                Some(json!({"note": "documented edit_file's exact match"})),
            )
            .await
            .0
        }
    };
    assert_eq!(resolve(w.alice.clone()).await, StatusCode::FORBIDDEN);
    assert_eq!(resolve(w.carol.clone()).await, StatusCode::NO_CONTENT);
    assert!(
        !w.papercuts(false).await.iter().any(|p| p["id"] == edit_id),
        "resolved papercuts leave the open list"
    );
    let (status, _) = w
        .call(&w.bob, "GET", "/api/v1/teams/acme/papercuts", None)
        .await;
    assert_eq!(status, StatusCode::OK, "members see papercuts");

    // Seen again: open again, and counted.
    w.call(
        &w.alice,
        "POST",
        &format!("/api/v1/threads/{id}/messages"),
        Some(json!({"text": "once more"})),
    )
    .await;
    w.settled(&id).await;
    let edit = w.papercut("edit_no_match").await.unwrap();
    assert_eq!(edit["occurrences"], 3);
    assert_eq!(edit["reopened"], 1);
    assert!(edit["resolved_at_unix"].is_null(), "{edit}");
}

#[tokio::test]
async fn the_verify_command_sends_failures_back_until_it_passes() {
    let w = world(
        vec![
            Reply::text("all done"),
            Reply::tool("v1", "bash", json!({"command": "touch done.txt"}))
                .expecting("Hearth ran `test -f done.txt` and it failed"),
            Reply::text("now it is done"),
            // A second thread whose check never passes.
            Reply::text("one"),
            Reply::text("two"),
            Reply::text("three"),
        ],
        Duration::from_secs(30),
    )
    .await;
    let id = w
        .start("make done.txt", json!({"verify": "test -f done.txt"}))
        .await;
    let thread = w.settled(&id).await;
    assert_eq!(thread["state"], "idle", "{thread}");
    let kinds = w.kinds(&id).await;
    assert_eq!(
        kinds.iter().filter(|k| *k == "verify.failed").count(),
        1,
        "{kinds:?}"
    );
    assert_eq!(
        &kinds[kinds.len() - 2..],
        ["verify.passed", "turn.completed"]
    );
    let system = w.chat.requests()[0].body["messages"][0]["content"]
        .as_str()
        .unwrap()
        .to_owned();
    assert!(system.contains("`test -f done.txt`"), "{system}");

    let id = w.start("never passes", json!({"verify": "false"})).await;
    w.settled(&id).await;
    let kinds = w.kinds(&id).await;
    assert_eq!(
        kinds.iter().filter(|k| *k == "verify.failed").count(),
        3,
        "{kinds:?}"
    );
    let (kind, payload) = w.events(&id).await.pop().unwrap();
    assert_eq!(kind, "turn.failed");
    assert!(
        payload["error"].as_str().unwrap().contains("3 tries"),
        "{payload}"
    );
    assert_eq!(w.chat.remaining(), 0);
}

#[tokio::test]
async fn an_unknown_tool_fails_without_running_anything() {
    let w = world(
        vec![
            Reply::tool("x1", "launch_missiles", json!({})),
            Reply::text("sorry").expecting("There is no tool called launch_missiles"),
        ],
        Duration::from_secs(30),
    )
    .await;
    let id = w.start("do something", json!({})).await;
    w.settled(&id).await;
    assert_eq!(w.call_state(&id, "x1").await, "failed");
    assert!(!w.kinds(&id).await.contains(&"tool.started".to_owned()));
    assert_eq!(w.papercut("bad_call").await.unwrap()["category"], "model");
}

/// PostgreSQL's jsonb and text cannot hold U+0000, so a NUL in a command's
/// output (`cat` of a binary file, `/proc/self/environ`) once failed the
/// journal append and ended the turn.
#[tokio::test]
async fn a_nul_in_a_commands_output_is_recorded_and_the_turn_goes_on() {
    let w = world(
        vec![
            Reply::tool(
                "n1",
                "bash",
                json!({"command": "printf 'before\\0after\\n'"}),
            ),
            Reply::text("it printed two words").expecting("before\u{FFFD}after"),
        ],
        Duration::from_secs(30),
    )
    .await;
    let id = w.start("print a NUL", json!({})).await;
    let thread = w.settled(&id).await;
    assert_eq!(thread["state"], "idle", "the turn ended normally: {thread}");
    assert_eq!(
        w.call_state(&id, "n1").await,
        "done",
        "the command's result was recorded"
    );
    let results = w.results(&id).await;
    assert!(
        results[0]["output"]
            .as_str()
            .unwrap()
            .contains("before\u{FFFD}after"),
        "the NUL is kept as U+FFFD: {}",
        results[0]["output"]
    );
    assert_eq!(w.kinds(&id).await.last().unwrap(), "turn.completed");
}

#[tokio::test]
async fn a_thread_rejects_a_bad_definition() {
    let w = world(vec![], Duration::from_secs(30)).await;
    for (body, why) in [
        (json!({"message": "x", "mode": "yolo"}), "mode"),
        (
            json!({"message": "x", "workdir": "relative/path"}),
            "workdir",
        ),
        (json!({"message": "x", "verify": " "}), "verify"),
    ] {
        let (status, error) = w
            .call(
                &w.alice,
                "POST",
                "/api/v1/teams/acme/machines/dev/threads",
                Some(body),
            )
            .await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{why}: {error}");
    }
}

#[tokio::test]
async fn a_thread_started_without_a_mode_asks_before_a_change() {
    let w = world(
        vec![
            Reply::tool(
                "w1",
                "write_file",
                json!({"path": "made.txt", "content": "1\n"}),
            ),
            Reply::text("wrote made.txt"),
        ],
        Duration::from_secs(30),
    )
    .await;
    let (status, thread) = w
        .call(
            &w.alice,
            "POST",
            "/api/v1/teams/acme/machines/dev/threads",
            Some(json!({"message": "make a file", "workdir": w.sshd.work().display().to_string()})),
        )
        .await;
    assert_eq!(status, StatusCode::CREATED, "{thread}");
    assert_eq!(
        thread["mode"], "ask",
        "a thread a person starts asks before each change"
    );
    let id = thread["id"].as_str().unwrap().to_owned();
    let thread = w.settled(&id).await;
    assert_eq!(thread["state"], "waiting_approval", "{thread}");
    assert!(
        !w.sshd.work().join("made.txt").exists(),
        "the write waits for a person"
    );
}

#[tokio::test]
async fn guest_work_keeps_the_machine_held_until_a_qualified_stop() {
    let w = world(
        vec![
            Reply::tool("i1", "bash", json!({"command": "sleep 2.5"})),
            Reply::tool("d1", "deploy", json!({"env": "prod"})),
            Reply::tool("i2", "bash", json!({"command": "echo awake"})),
            Reply::text("done").expecting("awake"),
        ],
        Duration::from_secs(30),
    )
    .await;
    let backdate = || async {
        let client = w.h.db.connect().await;
        client
            .execute(
                "UPDATE machines SET idle_stop_minutes = 1,
                     last_activity_at = clock_timestamp() - make_interval(mins => 10),
                     state_checked_at = clock_timestamp() - make_interval(mins => 10)",
                &[],
            )
            .await
            .unwrap();
    };
    let state = || async {
        let client = w.h.db.connect().await;
        client
            .query_one("SELECT state FROM machines WHERE name = 'dev'", &[])
            .await
            .unwrap()
            .get::<_, String>(0)
    };
    let id = w.start("work", json!({})).await;
    // Once the command runs on the machine, the last activity is long ago.
    for _ in 0..250 {
        if !processes("^sleep 2.5").is_empty() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert!(
        !processes("^sleep 2.5").is_empty(),
        "the command is running"
    );
    backdate().await;
    assert!(
        w.h.app.control.idle_sweep().await.unwrap().is_empty(),
        "a tool call is running"
    );
    assert_eq!(state().await, "running");

    // A command exit cannot establish that all arbitrary descendants joined.
    // Waiting for a person therefore retains the cleanup hold until stop.
    assert_eq!(w.settled(&id).await["state"], "waiting_approval");
    backdate().await;
    assert!(w.h.app.control.idle_sweep().await.unwrap().is_empty());
    let db = w.h.db.connect().await;
    let person: uuid::Uuid = db
        .query_one(
            "SELECT started_by FROM threads WHERE id=$1::text::uuid",
            &[&id],
        )
        .await
        .unwrap()
        .get(0);
    w.h.app
        .control
        .stop_machine(&common::user(person), "acme", "dev")
        .await
        .unwrap();
    assert_eq!(state().await, "stopped");

    // The next machine call wakes it.
    assert_eq!(
        w.decide(&w.alice, &id, "d1", "approve").await,
        StatusCode::ACCEPTED
    );
    let thread = w.settled(&id).await;
    assert_eq!(thread["state"], "idle", "{thread}");
    assert_eq!(w.call_state(&id, "i2").await, "done");
    assert_eq!(state().await, "running");
}

#[tokio::test]
async fn legacy_threads_remain_readable_and_cancellable_but_cannot_continue() {
    let w = world(
        vec![Reply::tool("d1", "deploy", json!({"env": "prod"}))],
        Duration::from_secs(30),
    )
    .await;
    let id = w.start("ship it", json!({})).await;
    w.settled(&id).await;
    let client = w.h.db.connect().await;
    client
        .execute(
            "UPDATE threads SET workdir = '/root/project', requires_workspace_migration = true
         WHERE id = $1::text::uuid",
            &[&id],
        )
        .await
        .unwrap();
    let history = w.events(&id).await;
    let memory: serde_json::Value = client
        .query_one(
            "SELECT coalesce(jsonb_agg(to_jsonb(l) ORDER BY seq), '[]') FROM thread_memory_log l
         WHERE thread_id = $1::text::uuid",
            &[&id],
        )
        .await
        .unwrap()
        .get(0);
    let thread = w.thread(&id).await;
    assert_eq!(thread["workdir"], "/root/project");
    assert_eq!(thread["requires_workspace_migration"], true);
    for (path, body) in [
        ("messages".to_owned(), Some(json!({"text": "continue"}))),
        (
            "messages".to_owned(),
            Some(json!({"text": "@someone continue"})),
        ),
        ("tool-calls/d1/approve".to_owned(), None),
        ("tool-calls/d1/deny".to_owned(), None),
        ("changes".to_owned(), None),
    ] {
        let (status, body) = w
            .call(
                &w.alice,
                "POST",
                &format!("/api/v1/threads/{id}/{path}"),
                body,
            )
            .await;
        assert_eq!(status, StatusCode::CONFLICT, "{body}");
        let error = body["error"].as_str().unwrap();
        assert!(
            error.contains("operator")
                && error.contains("ownership")
                && error.contains("new thread"),
            "{body}"
        );
    }
    assert_eq!(
        w.events(&id).await,
        history,
        "rejected continuations do not append history"
    );
    // The old process may have died after recording the approval pause but
    // before releasing its lease. Cancellation must not wait for recovery.
    client
        .execute(
            "UPDATE threads SET state = 'running', lease_owner = 'old-control',
            lease_expires_at = now() + interval '1 minute' WHERE id = $1::text::uuid",
            &[&id],
        )
        .await
        .unwrap();
    assert_eq!(
        w.call(
            &w.alice,
            "POST",
            &format!("/api/v1/threads/{id}/cancel"),
            None
        )
        .await
        .0,
        StatusCode::ACCEPTED
    );
    assert_eq!(w.thread(&id).await["state"], "idle");
    assert_eq!(w.call_state(&id, "d1").await, "cancelled");
    assert_eq!(w.kinds(&id).await.last().unwrap(), "turn.cancelled");
    let after: serde_json::Value = client
        .query_one(
            "SELECT coalesce(jsonb_agg(to_jsonb(l) ORDER BY seq), '[]') FROM thread_memory_log l
         WHERE thread_id = $1::text::uuid",
            &[&id],
        )
        .await
        .unwrap()
        .get(0);
    assert_eq!(
        after, memory,
        "legacy memory is not rewritten by cancellation"
    );
    assert_eq!(w.chat.requests().len(), 1);
    assert!(w.compressor.requests().is_empty());
    assert_eq!(w.deploys.load(Ordering::SeqCst), 0);
}

#[tokio::test]
async fn recovery_retires_legacy_runs_without_tools_models_or_success() {
    let w = world(
        vec![Reply::tool("d1", "deploy", json!({"env": "prod"}))],
        Duration::from_secs(30),
    )
    .await;
    let id = w.start("ship it", json!({})).await;
    w.settled(&id).await;
    let client = w.h.db.connect().await;
    client.execute(
        "UPDATE thread_tool_calls SET state = 'approved' WHERE thread_id = $1::text::uuid AND call_id = 'd1'",
        &[&id],
    ).await.unwrap();
    client.execute(
        "UPDATE threads SET workdir = '/root', requires_workspace_migration = true, state = 'running',
            lease_owner = 'old-control', lease_expires_at = now() - interval '1 minute'
         WHERE id = $1::text::uuid", &[&id],
    ).await.unwrap();
    let before_calls: i64 = client
        .query_one(
            "SELECT count(*) FROM model_calls WHERE thread_id = $1::text::uuid",
            &[&id],
        )
        .await
        .unwrap()
        .get(0);
    assert_eq!(w.h.app.threads.recover().await.unwrap(), 1);
    w.h.app.threads.idle_for_tests().await;
    assert_eq!(w.h.app.threads.recover().await.unwrap(), 0);
    let thread = w.thread(&id).await;
    assert_eq!(thread["state"], "stopped");
    assert_eq!(thread["workdir"], "/root");
    assert_eq!(thread["requires_workspace_migration"], true);
    let events = w.events(&id).await;
    let (kind, payload) = events.last().unwrap();
    assert_eq!(kind, "turn.stopped");
    assert_eq!(payload["requires_workspace_migration"], true);
    assert!(payload["reason"].as_str().unwrap().contains("new thread"));
    assert!(
        !events
            .iter()
            .any(|(kind, _)| kind == "turn.completed" || kind == "tool.started")
    );
    assert_eq!(w.call_state(&id, "d1").await, "cancelled");
    let after_calls: i64 = client
        .query_one(
            "SELECT count(*) FROM model_calls WHERE thread_id = $1::text::uuid",
            &[&id],
        )
        .await
        .unwrap()
        .get(0);
    assert_eq!(before_calls, after_calls, "no recovery billing");
    assert_eq!(w.chat.requests().len(), 1);
    assert!(w.compressor.requests().is_empty());
    assert_eq!(w.deploys.load(Ordering::SeqCst), 0);
}

#[tokio::test]
async fn legacy_running_calls_become_uncertain_once_even_when_cancel_races_recovery() {
    let w = world(
        vec![
            Reply::tool("d1", "deploy", json!({"env": "prod"})),
            Reply::tool("d1", "deploy", json!({"env": "prod"})),
        ],
        Duration::from_secs(30),
    )
    .await;
    for race_cancel in [false, true] {
        let id = w.start("ship it", json!({})).await;
        w.settled(&id).await;
        let mut client = w.h.db.connect().await;
        for state in ["approved", "running"] {
            client
                .execute(
                    "UPDATE thread_tool_calls SET state = $2
                      WHERE thread_id = $1::text::uuid AND call_id = 'd1'",
                    &[&id, &state],
                )
                .await
                .unwrap();
        }
        client
            .execute(
                "UPDATE threads SET workdir = '/root/project', requires_workspace_migration = true,
                    state = 'running', lease_owner = 'old-control',
                    lease_expires_at = now() - interval '1 minute' WHERE id = $1::text::uuid",
                &[&id],
            )
            .await
            .unwrap();
        let before_requests = w.chat.requests().len();
        if race_cancel {
            // Hold both finishers behind the same row lock so cancellation
            // reads the old running state before recovery can retire it.
            let observer = w.h.db.connect().await;
            let tx = client.transaction().await.unwrap();
            tx.query_one(
                "SELECT 1 FROM threads WHERE id = $1::text::uuid FOR UPDATE",
                &[&id],
            )
            .await
            .unwrap();
            let path = format!("/api/v1/threads/{id}/cancel");
            let release = async {
                let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
                loop {
                    let blocked: i64 = observer
                        .query_one(
                            "SELECT count(*) FROM pg_stat_activity
                              WHERE datname = current_database() AND wait_event_type = 'Lock'",
                            &[],
                        )
                        .await
                        .unwrap()
                        .get(0);
                    if blocked >= 2 {
                        break;
                    }
                    assert!(
                        tokio::time::Instant::now() < deadline,
                        "both requests must reach the row lock"
                    );
                    tokio::time::sleep(Duration::from_millis(10)).await;
                }
                tx.commit().await.unwrap();
            };
            let (recovered, cancelled, ()) = tokio::join!(
                w.h.app.threads.recover(),
                w.call(&w.alice, "POST", &path, None),
                release,
            );
            recovered.unwrap();
            assert_eq!(cancelled.0, StatusCode::ACCEPTED, "{}", cancelled.1);
        } else {
            assert_eq!(w.h.app.threads.recover().await.unwrap(), 1);
        }
        w.h.app.threads.idle_for_tests().await;
        assert_eq!(w.h.app.threads.recover().await.unwrap(), 0);
        assert_eq!(w.call_state(&id, "d1").await, "uncertain");
        let calls = w.calls(&id).await;
        assert_eq!(calls[0]["state"], "uncertain");
        let events = w.events(&id).await;
        let results: Vec<_> = events
            .iter()
            .enumerate()
            .filter(|(_, (kind, _))| kind == "tool.result")
            .collect();
        assert_eq!(results.len(), 1);
        let (result_index, (_, result)) = results[0];
        assert_eq!(result["call_id"], "d1");
        assert_eq!(result["tool"], "deploy");
        assert_eq!(result["state"], "uncertain");
        assert_eq!(result["is_error"], true);
        assert!(result["output"].as_str().unwrap().contains("not run again"));
        let endings: Vec<_> = events
            .iter()
            .enumerate()
            .filter(|(_, (kind, _))| {
                matches!(
                    kind.as_str(),
                    "turn.stopped" | "turn.cancelled" | "turn.completed" | "turn.failed"
                )
            })
            .collect();
        assert_eq!(
            endings.len(),
            1,
            "one terminal event even when finishers race"
        );
        assert!(
            !events.iter().any(|(kind, _)| kind == "turn.resumed"),
            "legacy work is retired, not resumed"
        );
        assert!(result_index < endings[0].0);
        assert!(!matches!(
            endings[0].1.0.as_str(),
            "turn.completed" | "turn.failed"
        ));
        let thread = w.thread(&id).await;
        assert!(matches!(thread["state"].as_str(), Some("idle" | "stopped")));
        assert_eq!(thread["requires_workspace_migration"], true);
        assert_eq!(w.chat.requests().len(), before_requests);
        assert!(w.compressor.requests().is_empty());
        assert_eq!(w.deploys.load(Ordering::SeqCst), 0);
    }
}

#[tokio::test]
async fn only_the_starter_steers_while_other_editors_can_watch_and_cancel() {
    let w = world(
        vec![
            Reply::tool("d1", "deploy", json!({"env": "prod"})),
            Reply::tool("d2", "deploy", json!({"env": "next"})),
        ],
        Duration::from_secs(30),
    )
    .await;
    w.grant("bob", "editor").await;
    let id = w.start_as(&w.bob.clone(), "ship it", json!({})).await;
    w.settled(&id).await;
    let before = w.events(&id).await;
    // Even the machine owner cannot steer a thread executing as Bob.
    for (method, suffix, body) in [
        ("POST", "/messages", Some(json!({"text": "continue"}))),
        ("PATCH", "", Some(json!({"mode": "auto"}))),
        ("PATCH", "", Some(json!({"token_budget": 1000}))),
        ("POST", "/tool-calls/d1/approve", None),
        ("POST", "/tool-calls/d1/deny", None),
    ] {
        let (status, body) = w
            .call(
                &w.alice,
                method,
                &format!("/api/v1/threads/{id}{suffix}"),
                body,
            )
            .await;
        assert_eq!(status, StatusCode::FORBIDDEN, "{body}");
    }
    assert_eq!(w.events(&id).await, before);
    assert_eq!(w.deploys.load(Ordering::SeqCst), 0);
    let client = w.h.db.connect().await;
    let denials: i64 = client
        .query_one(
            "SELECT count(*) FROM audit_events WHERE outcome = 'denied' AND detail->>'thread' = $1
           AND detail->>'needs' = 'thread starter'",
            &[&id],
        )
        .await
        .unwrap()
        .get(0);
    assert_eq!(denials, 5);
    assert_eq!(
        w.decide(&w.bob, &id, "d1", "approve").await,
        StatusCode::ACCEPTED
    );
    w.settled(&id).await;
    assert_eq!(w.call_state(&id, "d1").await, "done");
    assert_eq!(w.call_state(&id, "d2").await, "pending_approval");
    assert_eq!(w.deploys.load(Ordering::SeqCst), 1);
    assert_eq!(
        w.call(&w.alice, "GET", &format!("/api/v1/threads/{id}"), None)
            .await
            .0,
        StatusCode::OK
    );
    assert_eq!(
        w.call(
            &w.alice,
            "POST",
            &format!("/api/v1/threads/{id}/cancel"),
            None
        )
        .await
        .0,
        StatusCode::ACCEPTED
    );
    assert_eq!(w.settled(&id).await["state"], "idle");
    assert_eq!(w.call_state(&id, "d2").await, "cancelled");
}

#[tokio::test]
async fn recovery_cannot_execute_or_complete_an_unreviewed_legacy_teammate_thread() {
    let w = world(
        vec![Reply::tool("d1", "deploy", json!({"env": "prod"}))],
        Duration::from_secs(30),
    )
    .await;
    let id = w.start("ship it", json!({})).await;
    w.settled(&id).await;
    let client = w.h.db.connect().await;
    client
        .execute(
            "UPDATE threads SET requires_verify_review = true WHERE id = $1::text::uuid",
            &[&id],
        )
        .await
        .unwrap();
    assert_eq!(
        w.decide(&w.alice, &id, "d1", "approve").await,
        StatusCode::CONFLICT
    );
    assert_eq!(
        w.call(
            &w.alice,
            "POST",
            &format!("/api/v1/threads/{id}/messages"),
            Some(json!({"text": "continue"}))
        )
        .await
        .0,
        StatusCode::CONFLICT
    );
    client
        .execute(
            "UPDATE threads SET state = 'running', lease_owner = 'old-control',
            lease_expires_at = now() - interval '1 minute' WHERE id = $1::text::uuid",
            &[&id],
        )
        .await
        .unwrap();
    assert_eq!(w.h.app.threads.recover().await.unwrap(), 1);
    w.h.app.threads.idle_for_tests().await;
    assert_eq!(w.thread(&id).await["state"], "stopped");
    assert_eq!(w.kinds(&id).await.last().unwrap(), "turn.stopped");
    assert_eq!(w.call_state(&id, "d1").await, "cancelled");
    assert_eq!(w.deploys.load(Ordering::SeqCst), 0);
    assert_eq!(w.chat.requests().len(), 1);
    assert!(
        !w.kinds(&id)
            .await
            .iter()
            .any(|kind| kind == "turn.completed")
    );
}

#[tokio::test]
async fn mode_changes_during_a_batch_apply_before_the_next_mutation() {
    let w = world(
        vec![
            Reply::tool(
                "read",
                "bash",
                json!({"command":"touch entered; while [ ! -f continue ]; do sleep 0.02; done"}),
            )
            .and_tool(
                "write",
                "write_file",
                json!({"path":"protected.txt","content":"must await approval"}),
            ),
            Reply::text("done"),
        ],
        Duration::from_secs(30),
    )
    .await;
    let id = w.start("batch", json!({})).await;
    for _ in 0..200 {
        if w.sshd.work().join("entered").exists() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert!(w.sshd.work().join("entered").exists());
    assert_eq!(
        w.call(
            &w.alice,
            "PATCH",
            &format!("/api/v1/threads/{id}"),
            Some(json!({"mode":"ask"}))
        )
        .await
        .0,
        StatusCode::OK
    );
    std::fs::write(w.sshd.work().join("continue"), "").unwrap();
    assert_eq!(w.settled(&id).await["state"], "waiting_approval");
    assert_eq!(w.call_state(&id, "write").await, "pending_approval");
    assert!(!w.sshd.work().join("protected.txt").exists());
}

#[tokio::test]
async fn a_durable_cancel_request_stops_later_calls_even_without_a_local_signal() {
    let w = world(
        vec![
            Reply::tool(
                "first",
                "bash",
                json!({"command":"touch entered; while [ ! -f continue ]; do sleep 0.02; done"}),
            )
            .and_tool(
                "later",
                "write_file",
                json!({"path":"must-not-exist","content":"cancelled"}),
            ),
            Reply::text("must not answer"),
        ],
        Duration::from_secs(30),
    )
    .await;
    let id = w.start("cancel the batch", json!({})).await;
    for _ in 0..200 {
        if w.sshd.work().join("entered").exists() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert!(w.sshd.work().join("entered").exists());
    // A second control process has no local handle; its request must still be authoritative.
    let configs = vec![model("chat", &w.chat), model("small", &w.compressor)];
    let other = service(
        w.h.db.pool.clone(),
        &configs,
        Duration::from_secs(30),
        &w.key,
        &w.sshd,
        &w.deploys,
    );
    let db = w.h.db.connect().await;
    let alice = db
        .query_one(
            "SELECT id FROM users WHERE email = 'alice@example.test'",
            &[],
        )
        .await
        .unwrap()
        .get(0);
    other
        .cancel(
            &w.h.app.control,
            &hearth_control::principal::Principal::User {
                id: alice,
                instance_admin: false,
                via: hearth_control::principal::Via::Internal,
            },
            uuid::Uuid::parse_str(&id).unwrap(),
        )
        .await
        .unwrap();
    std::fs::write(w.sshd.work().join("continue"), "").unwrap();
    assert_eq!(w.settled(&id).await["state"], "idle");
    assert_eq!(w.call_state(&id, "later").await, "cancelled");
    assert!(!w.sshd.work().join("must-not-exist").exists());
    assert_eq!(w.chat.requests().len(), 1);
}

#[tokio::test]
async fn a_remote_cancel_uses_the_locked_state_when_a_run_pauses_concurrently() {
    let w = world(
        vec![Reply::tool("pending", "deploy", json!({"env":"test"}))],
        Duration::from_secs(30),
    )
    .await;
    let id = w.start("pause then cancel", json!({})).await;
    assert_eq!(w.settled(&id).await["state"], "waiting_approval");
    let mut db = w.h.db.connect().await;
    db.execute("UPDATE threads SET state = 'running', lease_owner = 'remote-generation', lease_expires_at = clock_timestamp() + interval '1 minute' WHERE id = $1::text::uuid", &[&id]).await.unwrap();
    let barrier = db.transaction().await.unwrap();
    // Model the remote owner's in-flight approval pause: readers still see
    // running until commit, but the next row-lock holder must see waiting.
    barrier
        .execute(
            "UPDATE threads SET state = 'waiting_approval' WHERE id = $1::text::uuid",
            &[&id],
        )
        .await
        .unwrap();
    let observer = w.h.db.connect().await;
    let alice = observer
        .query_one(
            "SELECT id FROM users WHERE email = 'alice@example.test'",
            &[],
        )
        .await
        .unwrap()
        .get(0);
    let who = hearth_control::principal::Principal::User {
        id: alice,
        instance_admin: false,
        via: hearth_control::principal::Via::Internal,
    };
    let configs = vec![model("chat", &w.chat), model("small", &w.compressor)];
    let other = service(
        w.h.db.pool.clone(),
        &configs,
        Duration::from_secs(30),
        &w.key,
        &w.sshd,
        &w.deploys,
    );
    let release = async {
        let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
        loop {
            let blocked: i64 = observer.query_one("SELECT count(*) FROM pg_stat_activity WHERE datname = current_database() AND wait_event_type = 'Lock'", &[]).await.unwrap().get(0);
            if blocked > 0 {
                break;
            }
            assert!(
                tokio::time::Instant::now() < deadline,
                "cancel must reach the owned row-lock barrier"
            );
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        barrier.commit().await.unwrap();
    };
    let (cancelled, ()) = tokio::join!(
        other.cancel(&w.h.app.control, &who, uuid::Uuid::parse_str(&id).unwrap()),
        release
    );
    cancelled.unwrap();
    assert_eq!(
        w.thread(&id).await["state"],
        "idle",
        "successful remote cancel must end the concurrently committed approval pause"
    );
    assert_eq!(w.call_state(&id, "pending").await, "cancelled");
    assert_eq!(w.deploys.load(Ordering::SeqCst), 0);
}

#[tokio::test]
async fn unconfirmed_remote_cleanup_stops_the_batch_before_later_effects() {
    use std::os::unix::fs::PermissionsExt;
    let w = world(
        vec![
            Reply::tool(
                "uncertain",
                "bash",
                json!({"command":"printf started > uncertain-started; sleep 2", "timeout_secs":1}),
            )
            .and_tool(
                "later",
                "write_file",
                json!({"path":"must-not-run", "content":"later effect"}),
            ),
            Reply::text("must not reach another model call"),
        ],
        Duration::from_secs(30),
    )
    .await;
    // Only this owned SSH fixture changes. A forced command emits an invalid
    // first marker, so timeout cleanup cannot prove its remote group ended.
    let wrapper = w.sshd.dir.0.join("invalid-marker.sh");
    std::fs::write(
        &wrapper,
        "#!/bin/sh\nprintf 'hearth-pgid=-1\\n' >&2\nexec sh -c \"$SSH_ORIGINAL_COMMAND\"\n",
    )
    .unwrap();
    std::fs::set_permissions(&wrapper, std::fs::Permissions::from_mode(0o700)).unwrap();
    // Later connections run it (each starts its own sshd).
    w.sshd
        .add_config(&format!("ForceCommand {}", wrapper.display()));
    let db = w.h.db.connect().await;
    let machine: String = db
        .query_one(
            "SELECT host_machine_name FROM machines WHERE name='dev'",
            &[],
        )
        .await
        .unwrap()
        .get(0);
    let ca = hearth_control::sshca::SshCa::ensure(&w.h.keys.0.join("user_ca")).unwrap();
    let certificate = ca
        .sign(
            &w.key.public_key().unwrap(),
            "owned-marker-probe",
            &hearth_control::people::principal(&machine, "alice"),
            900,
            None,
        )
        .await
        .unwrap()
        .certificate;
    let target = hearth_control::sshexec::SshTarget {
        addr: w.sshd.addr,
        user: w.sshd.user.clone(),
        host_key: w.sshd.host_key.clone(),
        certificate,
    };
    let (_quiet, mut flag) = tokio::sync::watch::channel(false);
    let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    loop {
        if let Ok(output) = w
            .key
            .run(
                &target,
                "printf fixture-ready",
                None,
                Duration::from_secs(2),
                &mut flag,
            )
            .await
            && output.stderr.starts_with(b"hearth-pgid=-1\n")
        {
            break;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "owned sshd must activate the invalid-marker fixture"
        );
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    let id = w.start("stop after uncertain cleanup", json!({})).await;
    let thread = w.settled(&id).await;
    assert!(
        w.sshd.work().join("uncertain-started").exists(),
        "the first remote operation actually began"
    );
    assert_eq!(thread["state"], "idle");
    assert_eq!(
        w.kinds(&id).await.last().unwrap(),
        "turn.failed",
        "cleanup uncertainty must stop execution for reconciliation"
    );
    assert_eq!(w.call_state(&id, "later").await, "cancelled");
    assert!(
        !w.sshd.work().join("must-not-run").exists(),
        "later mutations must not run after unknown cleanup"
    );
    let holds: i64 = db.query_one(
        "SELECT count(*) FROM machine_activity_leases WHERE holder LIKE 'guest:%' AND expires_at='infinity'::timestamptz", &[],
    ).await.unwrap().get(0);
    assert!(
        holds > 0,
        "unconfirmed cleanup must retain a durable machine hold"
    );
    db.execute("UPDATE machines SET idle_stop_minutes=1,last_activity_at=clock_timestamp()-interval '1 hour',state_checked_at=clock_timestamp()-interval '1 hour'", &[]).await.unwrap();
    let other = hearth_control::service::Control::new(w.h.db.pool.clone(), common::FakeRpc::new());
    assert!(other.idle_sweep().await.unwrap().is_empty());
    assert!(!other.rpc().ops().iter().any(|op| op == "stop"));
    let person: uuid::Uuid = db
        .query_one(
            "SELECT started_by FROM threads WHERE id=$1::text::uuid",
            &[&id],
        )
        .await
        .unwrap()
        .get(0);
    let who = common::user(person);
    w.h.app.control.rpc().fail_next("fixture stop unavailable");
    assert!(
        w.h.app
            .control
            .stop_machine(&who, "acme", "dev")
            .await
            .is_err()
    );
    let retained: i64 = db
        .query_one(
            "SELECT count(*) FROM machine_activity_leases WHERE expires_at='infinity'::timestamptz",
            &[],
        )
        .await
        .unwrap()
        .get(0);
    assert_eq!(
        retained, holds,
        "failed stop cannot erase cleanup uncertainty"
    );
    w.h.app
        .control
        .stop_machine(&who, "acme", "dev")
        .await
        .unwrap();
    let released: i64 = db
        .query_one(
            "SELECT count(*) FROM machine_activity_leases WHERE expires_at='infinity'::timestamptz",
            &[],
        )
        .await
        .unwrap()
        .get(0);
    assert_eq!(released, 0, "qualified guest stop releases cleanup holds");
    assert_eq!(
        w.chat.requests().len(),
        1,
        "the runner must not ask the model to continue automatically"
    );
    assert!(
        w.results(&id).await[0]["output"]
            .as_str()
            .unwrap()
            .contains("cleanup unconfirmed")
    );
}

#[tokio::test]
async fn uncertain_verification_completion_stops_without_another_model_call() {
    let w = world(
        vec![
            Reply::text("ready for verification"),
            Reply::text("must not retry uncertain verification"),
        ],
        Duration::from_secs(30),
    )
    .await;
    // SSH reserves 255 for transport failure. Once the remote group began,
    // that status cannot establish which verification effects completed.
    let id = w
        .start(
            "verify once",
            json!({"verify":"printf started > verify-started; exit 255"}),
        )
        .await;
    assert_eq!(w.settled(&id).await["state"], "idle");
    assert!(w.sshd.work().join("verify-started").exists());
    assert_eq!(
        w.kinds(&id).await.last().unwrap(),
        "turn.failed",
        "uncertain verification must require reconciliation"
    );
    assert_eq!(
        w.chat.requests().len(),
        1,
        "the runner must not automatically retry after uncertain remote completion"
    );
    let db = w.h.db.connect().await;
    let reason: String = db.query_one("SELECT payload->>'error' FROM thread_events WHERE thread_id=$1::text::uuid AND kind='turn.failed'", &[&id]).await.unwrap().get(0);
    assert!(reason.contains("reconciliation"), "{reason}");
}

#[tokio::test]
async fn a_recovered_running_mutation_stops_for_reconciliation_before_model_continuation() {
    let w = world(vec![Reply::tool("interrupted", "bash", json!({"command":"printf started > interrupted-started; sleep 2", "timeout_secs":60})), Reply::text("must not continue uncertain work")], Duration::from_secs(30)).await;
    let id = w.start("begin remote work", json!({})).await;
    for _ in 0..200 {
        if w.sshd.work().join("interrupted-started").exists() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert!(w.sshd.work().join("interrupted-started").exists());
    w.h.app.threads.crash_for_tests().await;
    let db = w.h.db.connect().await;
    db.execute("UPDATE threads SET lease_owner='crashed-fixture', lease_expires_at=clock_timestamp()-interval '1 second' WHERE id=$1::text::uuid", &[&id]).await.unwrap();
    let configs = vec![model("chat", &w.chat), model("small", &w.compressor)];
    let next = service(
        w.h.db.pool.clone(),
        &configs,
        Duration::from_secs(30),
        &w.key,
        &w.sshd,
        &w.deploys,
    );
    let access: Arc<dyn MachineAccess> = w.h.app.clone();
    next.attach(Arc::downgrade(&access));
    assert_eq!(next.recover().await.unwrap(), 1);
    next.idle_for_tests().await;
    assert_eq!(
        w.kinds(&id).await.last().unwrap(),
        "turn.failed",
        "recovery must require reconciliation of the interrupted effect"
    );
    assert_eq!(w.call_state(&id, "interrupted").await, "uncertain");
    assert_eq!(w.chat.requests().len(), 1);
    let results = w.results(&id).await;
    assert_eq!(results[0]["reconciliation_required"], true);
}

#[tokio::test]
async fn a_persisted_verify_reconciliation_flag_survives_failure_to_finish_the_turn() {
    let w = world(
        vec![
            Reply::text("ready for verification"),
            Reply::text("must not resume verification automatically"),
        ],
        Duration::from_secs(30),
    )
    .await;
    let db = w.h.db.connect().await;
    db.batch_execute("CREATE FUNCTION reject_failed_terminal() RETURNS trigger LANGUAGE plpgsql AS $$ BEGIN IF NEW.kind='turn.failed' THEN RAISE EXCEPTION 'injected terminal persistence failure'; END IF; RETURN NEW; END $$; CREATE TRIGGER reject_failed_terminal BEFORE INSERT ON thread_events FOR EACH ROW EXECUTE FUNCTION reject_failed_terminal();").await.unwrap();
    let id = w
        .start(
            "verify once",
            json!({"verify":"printf 'ran\\n' >> verification-count; exit 255"}),
        )
        .await;
    assert_eq!(
        w.settled(&id).await["state"],
        "running",
        "terminal failure injection leaves the recovery boundary open"
    );
    let flagged: i64 = db.query_one("SELECT count(*) FROM thread_events WHERE thread_id=$1::text::uuid AND kind='verify.failed' AND payload->>'reconciliation_required'='true'", &[&id]).await.unwrap().get(0);
    assert_eq!(
        flagged, 1,
        "verification uncertainty must commit before terminal handling"
    );
    db.batch_execute("DROP TRIGGER reject_failed_terminal ON thread_events; DROP FUNCTION reject_failed_terminal();").await.unwrap();
    db.execute("UPDATE threads SET lease_owner='crashed-fixture', lease_expires_at=clock_timestamp()-interval '1 second' WHERE id=$1::text::uuid", &[&id]).await.unwrap();
    let configs = vec![model("chat", &w.chat), model("small", &w.compressor)];
    let next = service(
        w.h.db.pool.clone(),
        &configs,
        Duration::from_secs(30),
        &w.key,
        &w.sshd,
        &w.deploys,
    );
    let access: Arc<dyn MachineAccess> = w.h.app.clone();
    next.attach(Arc::downgrade(&access));
    assert_eq!(next.recover().await.unwrap(), 1);
    next.idle_for_tests().await;
    assert_eq!(w.kinds(&id).await.last().unwrap(), "turn.failed");
    assert_eq!(
        w.chat.requests().len(),
        1,
        "the durable flag must stop recovery before another model call"
    );
    assert_eq!(
        std::fs::read_to_string(w.sshd.work().join("verification-count")).unwrap(),
        "ran\n",
        "verification must not run again after uncertain completion"
    );
}

#[tokio::test]
async fn loss_of_activity_authority_holds_cleanup_and_fences_the_remaining_batch() {
    let w = world(
        vec![Reply::tool("held", "bash", json!({"command":"printf admitted > lease-admitted; while [ ! -f lease-release ]; do sleep 0.05; done; printf joined", "timeout_secs":30}))
            .and_tool("later", "write_file", json!({"path":"after-lost-lease", "content":"must not run"})),
            Reply::text("must not continue")],
        Duration::from_secs(30),
    ).await;
    let id = w.start("exercise lease fencing", json!({})).await;
    tokio::time::timeout(Duration::from_secs(10), async {
        while !w.sshd.work().join("lease-admitted").exists() {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap();
    let db = w.h.db.connect().await;
    let holds: i64 = db
        .query_one(
            "SELECT count(*) FROM machine_activity_leases WHERE expires_at='infinity'::timestamptz",
            &[],
        )
        .await
        .unwrap()
        .get(0);
    assert!(holds > 0, "the cleanup hold precedes the admitted effect");
    db.execute(
        "DELETE FROM machine_activity_leases WHERE expires_at<'infinity'::timestamptz",
        &[],
    )
    .await
    .unwrap();
    db.execute("UPDATE machines SET idle_stop_minutes=1,last_activity_at=clock_timestamp()-interval '1 hour',state_checked_at=clock_timestamp()-interval '1 hour'", &[]).await.unwrap();
    let other = hearth_control::service::Control::new(w.h.db.pool.clone(), common::FakeRpc::new());
    assert!(other.idle_sweep().await.unwrap().is_empty());
    std::fs::write(w.sshd.work().join("lease-release"), b"release").unwrap();
    assert_eq!(w.settled(&id).await["state"], "idle");
    assert_eq!(w.kinds(&id).await.last().unwrap(), "turn.failed");
    assert!(!w.sshd.work().join("after-lost-lease").exists());
    assert_eq!(w.chat.requests().len(), 1);
    let remaining: i64 = db
        .query_one(
            "SELECT count(*) FROM machine_activity_leases WHERE expires_at='infinity'::timestamptz",
            &[],
        )
        .await
        .unwrap()
        .get(0);
    assert!(
        remaining > 0,
        "process-group cleanup cannot certify all arbitrary descendants joined"
    );
}

#[tokio::test]
async fn a_normal_command_exit_does_not_release_detached_descendant_protection() {
    // Benign, bounded fixture: the detached helper only waits for a marker
    // and writes a marker. It has no privileged or external effects.
    let command = "setsid sh -c 'for i in $(seq 1 200); do [ -f detached-release ] && break; sleep 0.05; done; printf completed > detached-marker' </dev/null >/dev/null 2>&1 & printf launched";
    let w = world(
        vec![
            Reply::tool("detach", "bash", json!({"command":command})),
            Reply::text("command returned"),
        ],
        Duration::from_secs(30),
    )
    .await;
    let id = w.start("exercise detached marker", json!({})).await;
    assert_eq!(w.settled(&id).await["state"], "idle");
    assert_eq!(
        w.call_state(&id, "detach").await,
        "done",
        "the command result remains known"
    );
    let db = w.h.db.connect().await;
    db.execute("UPDATE machines SET idle_stop_minutes=1,last_activity_at=clock_timestamp()-interval '1 hour',state_checked_at=clock_timestamp()-interval '1 hour'", &[]).await.unwrap();
    let other = hearth_control::service::Control::new(w.h.db.pool.clone(), common::FakeRpc::new());
    let held = other.idle_sweep().await.unwrap().is_empty();
    // Release the bounded fixture before asserting, including the red path.
    std::fs::write(w.sshd.work().join("detached-release"), b"release").unwrap();
    tokio::time::timeout(Duration::from_secs(10), async {
        while !w.sshd.work().join("detached-marker").exists() {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap();
    assert!(
        held,
        "a normal parent exit must not permit idle shutdown of admitted descendants"
    );
    assert!(!other.rpc().ops().iter().any(|op| op == "stop"));
    assert!(
        other.idle_sweep().await.unwrap().is_empty(),
        "only qualified stop can retire the unresolved hold"
    );
}

#[tokio::test]
async fn a_read_cut_short_by_a_restart_stops_when_a_deny_rule_arrived_meanwhile() {
    let w = world(
        vec![
            Reply::tool("r1", "read_file", json!({"path": "held.txt"})),
            Reply::text("understood"),
        ],
        Duration::from_secs(30),
    )
    .await;
    std::fs::write(w.sshd.work().join("held.txt"), "deny me\n").unwrap();
    let (hold, log) = hold_commands_naming(&w, "held.txt");
    let id = w.start("read it", json!({})).await;
    until_held(&log, 1).await;
    w.h.app.threads.crash_for_tests().await;
    std::fs::remove_file(&hold).unwrap();
    // The rule lands while the control plane is down: the next call, replay
    // included, must read the rules again.
    {
        let c = w.h.db.pool.get().await.unwrap();
        let thread = uuid::Uuid::parse_str(&id).unwrap();
        let team: uuid::Uuid = c
            .query_one("SELECT team_id FROM threads WHERE id=$1", &[&thread])
            .await
            .unwrap()
            .get(0);
        let rule = hearth_control::approval_rules::Rule {
            id: 0,
            decision: hearth_control::approval_rules::Decision::Deny,
            tool: "read_file".into(),
            command: None,
            reason: "the read must stop".into(),
        };
        hearth_control::approval_rules::add(&c, team, &rule, None)
            .await
            .unwrap();
        let active = hearth_control::approval_rules::active(&c, team)
            .await
            .unwrap();
        assert!(
            active.iter().any(
                |r| r.decision == hearth_control::approval_rules::Decision::Deny
                    && r.tool == "read_file"
            ),
            "the deny rule must be visible before recovery: {active:?}"
        );
    }
    let next = take_over(&w, &id).await;
    next.idle_for_tests().await;
    let kinds = w.kinds(&id).await;
    assert_eq!(
        held(&log),
        1,
        "the replay was refused before it ran; events: {kinds:?}"
    );
    assert_eq!(w.call_state(&id, "r1").await, "denied", "events: {kinds:?}");
    assert!(
        payloads(&w, &id, "tool.replayed").await.is_empty(),
        "a refused replay is not a replay"
    );
    w.export_journal(
        &id,
        "a_read_cut_short_by_a_restart_stops_when_a_deny_rule_arrived_meanwhile",
    )
    .await;
}
