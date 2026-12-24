//! The `debug` tool against a real sshd and a scripted debug adapter
//! (`fixtures/fake_dap.py`: real DAP framing over stdio). A session stops at
//! breakpoints and reports the stack and locals, ends with the call, opens
//! no port, and leaves nothing running. No real debugger (gdb, lldb-dap)
//! runs here.
use crate::common;

use std::path::PathBuf;
use std::time::{Duration, Instant};

use common::TempDir;
use common::sshd::{TestSshd, processes};
use hearth_control::sshca::SshCa;
use hearth_control::sshexec::{AgentKey, SshTarget};
use hearth_control::tools::{self, Outcome, ToolSetup};
use serde_json::{Value, json};
use tokio::sync::watch;

const ADAPTER: &str = include_str!("fixtures/fake_dap.py");
const PROGRAM: &str = "let x = 1\nprint hello\nlet y = 2\nlet x = 3\nprint done\n";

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
                "debug-test",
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
        std::fs::write(work.join("fake_dap.py"), ADAPTER).unwrap();
        std::fs::write(work.join("prog.txt"), PROGRAM).unwrap();
        std::fs::write(work.join("hang.txt"), "let a = 1\nhang\n").unwrap();
        std::fs::write(work.join("attached.txt"), "let a = 7\nlet b = 8\n").unwrap();
        Machine {
            _dir: dir,
            _sshd: sshd,
            key,
            target,
            work,
        }
    }

    /// The scripted adapter, by its absolute path: a process check can tell
    /// this test's sessions from another test's.
    fn fake(&self, extra: &str) -> Option<String> {
        Some(format!(
            "python3 {}/fake_dap.py {extra}",
            self.work.display()
        ))
    }

    fn marker(&self) -> String {
        format!("{}/fake_dap.py", self.work.display())
    }

    async fn debug(&self, adapter: Option<String>, args: Value) -> Outcome {
        let setup = ToolSetup {
            debug_adapter: adapter,
            ..ToolSetup::default()
        };
        let (_keep, mut cancel) = watch::channel(false);
        let workdir = self.work.to_str().unwrap();
        tools::run_machine_tool_with(
            &common::permit(),
            &setup,
            &self.key,
            &self.target,
            workdir,
            "debug",
            &args,
            &mut cancel,
        )
        .await
    }
}

fn nothing_left(marker: &str) {
    let left: Vec<String> = processes(marker)
        .into_iter()
        .filter(|p| !p.contains("pgrep"))
        .collect();
    assert!(
        left.is_empty(),
        "a debug session outlived its call: {left:?}"
    );
}

#[tokio::test]
async fn a_session_stops_at_a_breakpoint_reports_locals_and_ends() {
    let m = Machine::new().await;
    let seen = m
        .debug(
            m.fake(""),
            json!({"program": "prog.txt", "breakpoints": [{"path": "prog.txt", "line": 3}]}),
        )
        .await;
    assert!(!seen.is_error, "{seen:?}");
    assert_eq!(
        seen.text,
        "stop 1 (breakpoint): prog.txt:3 in main\n  x = 1 (int)\nthe session ended after the stops asked for; the program was stopped\nprogram output:\nhello\n"
    );
    nothing_left(&m.marker());
}

#[tokio::test]
async fn a_session_continues_between_stops() {
    let m = Machine::new().await;
    let seen = m
        .debug(
            m.fake(""),
            json!({"program": "prog.txt", "stops": 2,
                   "breakpoints": [{"path": "prog.txt", "line": 3}, {"path": "prog.txt", "line": 5}]}),
        )
        .await;
    assert!(!seen.is_error, "{seen:?}");
    assert!(
        seen.text.contains("stop 1 (breakpoint): prog.txt:3 in main\n  x = 1 (int)\nstop 2 (breakpoint): prog.txt:5 in main\n  x = 3 (int)\n  y = 2 (int)"),
        "{}",
        seen.text
    );
}

#[tokio::test]
async fn a_program_that_ends_first_says_so() {
    let m = Machine::new().await;
    let seen = m
        .debug(
            m.fake(""),
            json!({"program": "prog.txt", "breakpoints": [{"path": "prog.txt", "line": 99}]}),
        )
        .await;
    assert!(
        seen.text
            .starts_with("no breakpoint was hit\nthe program exited with status 0"),
        "{}",
        seen.text
    );
}

#[tokio::test]
async fn a_hung_program_is_stopped_at_the_time_limit_and_nothing_is_left() {
    let m = Machine::new().await;
    let started = Instant::now();
    let seen = m
        .debug(m.fake(""), json!({"program": "hang.txt", "timeout_secs": 2, "breakpoints": [{"path": "hang.txt", "line": 99}]}))
        .await;
    assert!(
        started.elapsed() < Duration::from_secs(15),
        "{:?}",
        started.elapsed()
    );
    assert!(
        seen.text
            .contains("the session reached its time limit; the program was stopped"),
        "{}",
        seen.text
    );
    nothing_left(&m.marker());
}

#[tokio::test]
async fn nothing_an_adapter_starts_outlives_the_call() {
    let m = Machine::new().await;
    let seen = m
        .debug(
            m.fake("--leaky"),
            json!({"program": "prog.txt", "breakpoints": [{"path": "prog.txt", "line": 3}]}),
        )
        .await;
    assert!(!seen.is_error, "{seen:?}");
    nothing_left("sleep 3001");
}

#[tokio::test]
async fn an_attach_detaches_and_leaves_the_process_running() {
    let m = Machine::new().await;
    let mut process = std::process::Command::new("sleep")
        .arg("3002")
        .spawn()
        .unwrap();
    let seen = m
        .debug(
            m.fake(""),
            json!({"pid": process.id(), "breakpoints": [{"path": "attached.txt", "line": 2}]}),
        )
        .await;
    // A kill the adapter sent has landed by now.
    tokio::time::sleep(Duration::from_millis(500)).await;
    let ended = process.try_wait().unwrap();
    let _ = process.kill();
    let _ = process.wait();
    assert!(!seen.is_error, "{seen:?}");
    assert!(
        ended.is_none(),
        "an attach must leave the process running, but it ended: {ended:?}"
    );
    assert_eq!(
        seen.text,
        "stop 1 (breakpoint): attached.txt:2 in main\n  a = 7 (int)\nthe session ended after the stops asked for; the process was detached and keeps running"
    );
    nothing_left(&m.marker());
}

/// gdb 15 runs the program at `launch`, before `configurationDone`, and
/// refuses configuration while it runs: its breakpoints must be set first.
#[tokio::test]
async fn an_adapter_that_runs_at_launch_gets_the_breakpoints_first() {
    let m = Machine::new().await;
    let seen = m
        .debug(
            m.fake("--gdb15"),
            json!({"program": "prog.txt", "breakpoints": [{"path": "prog.txt", "line": 3}]}),
        )
        .await;
    assert!(!seen.is_error, "{seen:?}");
    assert_eq!(
        seen.text,
        "stop 1 (breakpoint): prog.txt:3 in main\n  x = 1 (int)\nthe session ended after the stops asked for; the program was stopped\nprogram output:\nhello\n"
    );
    nothing_left(&m.marker());
}

/// gdb stops a process it attaches to. That stop is not one the person asked
/// for: the session continues to the breakpoint.
#[tokio::test]
async fn an_attach_stop_is_continued_past_to_the_breakpoint() {
    let m = Machine::new().await;
    let mut process = std::process::Command::new("sleep")
        .arg("3003")
        .spawn()
        .unwrap();
    let seen = m
        .debug(
            m.fake("--gdb15"),
            json!({"pid": process.id(), "breakpoints": [{"path": "attached.txt", "line": 2}]}),
        )
        .await;
    tokio::time::sleep(Duration::from_millis(500)).await;
    let ended = process.try_wait().unwrap();
    let _ = process.kill();
    let _ = process.wait();
    assert!(!seen.is_error, "{seen:?}");
    assert!(ended.is_none(), "the attached process ended: {ended:?}");
    assert_eq!(
        seen.text,
        "stop 1 (breakpoint): attached.txt:2 in main\n  a = 7 (int)\nthe session ended after the stops asked for; the process was detached and keeps running"
    );
}

/// gdb answers an attach it could not make (Yama, another person's process)
/// as if it had made it; the session then has no threads.
#[tokio::test]
async fn an_attach_the_debugger_could_not_make_is_said_plainly() {
    let m = Machine::new().await;
    let started = Instant::now();
    let seen = m
        .debug(
            m.fake("--gdb15 --refuse-attach"),
            json!({"pid": 1, "breakpoints": [{"path": "attached.txt", "line": 2}]}),
        )
        .await;
    assert!(seen.is_error, "{seen:?}");
    assert!(
        seen.text
            .contains("the debugger did not attach to process 1"),
        "{}",
        seen.text
    );
    assert!(
        started.elapsed() < Duration::from_secs(15),
        "it waited for a stop that could not come: {:?}",
        started.elapsed()
    );
    nothing_left(&m.marker());
}

#[tokio::test]
async fn a_debugger_that_dies_is_an_error() {
    let m = Machine::new().await;
    // The scripted adapter cannot open a program that is not there and dies
    // with a traceback, as a real adapter can on a bad program.
    let seen = m
        .debug(
            m.fake(""),
            json!({"program": "missing.txt", "breakpoints": [{"path": "missing.txt", "line": 1}]}),
        )
        .await;
    assert!(seen.is_error, "nothing was debugged: {seen:?}");
    assert!(
        seen.text
            .contains("the debugger ended the session (adapter exited)"),
        "{}",
        seen.text
    );
    nothing_left(&m.marker());
}

#[tokio::test]
async fn an_unusable_adapter_is_said_plainly() {
    let m = Machine::new().await;
    let off = m
        .debug(
            None,
            json!({"program": "prog.txt", "breakpoints": [{"path": "prog.txt", "line": 1}]}),
        )
        .await;
    assert_eq!(off.text, "no debug adapter is configured");
    let missing = m
        .debug(
            Some("no-such-adapter".into()),
            json!({"program": "prog.txt", "breakpoints": [{"path": "prog.txt", "line": 1}]}),
        )
        .await;
    assert!(
        missing.text.contains("`no-such-adapter` is not installed"),
        "{}",
        missing.text
    );
    let bad = m
        .debug(
            m.fake(""),
            json!({"program": "prog.txt", "breakpoints": []}),
        )
        .await;
    assert!(
        bad.text.contains("must list 1 to 20 places"),
        "{}",
        bad.text
    );
}
