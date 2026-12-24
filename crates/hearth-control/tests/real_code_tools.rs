//! The code tools against real servers, through a real sshd: `lsp_find`
//! and `lsp_rename` with rust-analyzer on a small Cargo project, and `debug`
//! with gdb's own adapter (`gdb -q -i=dap`, the default) on a small C program.
//! `lsp_tools` and `debug_tool` use scripted servers; these check what a
//! real one does differently.
//!
//! They need rust-analyzer (with rust-src), cargo, cc and gdb 14 or later
//! on the machine running them, so they are ignored by default. A missing
//! tool fails the test; nothing is skipped. One at a time, since each starts
//! its own rust-analyzer:
//!
//! `cargo test -p hearth-control --test it_tools real_code_tools:: -- --ignored --test-threads=1`
use crate::common;

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use common::TempDir;
use common::sshd::TestSshd;
use hearth_control::sshca::SshCa;
use hearth_control::sshexec::{AgentKey, SshTarget};
use hearth_control::tools::{self, Outcome, ToolSetup};
use serde_json::{Value, json};
use tokio::sync::watch;

const NEEDS: &str = "needs rust-analyzer, cargo, cc and gdb 14+; run with --ignored";

const CARGO_TOML: &str =
    "[package]\nname = \"demo\"\nversion = \"0.1.0\"\nedition = \"2021\"\n\n[dependencies]\n";
const LIB_RS: &str = "pub mod words;\n\n/// Says hello.\npub fn greet(name: &str) -> String {\n    format!(\"héllo, {name}\")\n}\n";
// An emoji and an accented letter before the calls: the columns are
// characters, whichever position encoding the server chose.
const WORDS_RS: &str = "use crate::greet;\n\npub fn both() -> String {\n    let e = \"🙂\"; greet(e) + &greet(\"é\")\n}\n";
const MAIN_RS: &str = "fn main() {\n    println!(\"{}\", demo::greet(\"you\"));\n}\n";

// `prog hang` never ends; `prog hang open` also lets any process of the same
// person trace it, which Yama `ptrace_scope` 1 otherwise refuses to all but
// the process's ancestors.
const PROG_C: &str = r#"#include <stdio.h>
#include <sys/prctl.h>
#include <unistd.h>

static int add(int a, int b) {
    int sum = a + b;
    return sum; /* in add */
}

int main(int argc, char **argv) {
    setvbuf(stdout, NULL, _IONBF, 0);
    if (argc > 2)
        prctl(PR_SET_PTRACER, PR_SET_PTRACER_ANY, 0, 0, 0);
    int x = 1;
    int y = add(x, 2); /* call */
    printf("y=%d\n", y);
    x = y * 3; /* after */
    printf("x=%d\n", x);
    while (argc > 1)
        sleep(1); /* hang */
    return 0; /* end */
}
"#;

/// The absolute path of `name` on this process's PATH. The test sshd's
/// sessions get sshd's default PATH, which has no `~/.cargo/bin`, so a
/// rustup install is named by its path.
fn installed(name: &str) -> PathBuf {
    std::env::var_os("PATH")
        .and_then(|paths| {
            std::env::split_paths(&paths)
                .map(|dir| dir.join(name))
                .find(|path| path.is_file())
        })
        .unwrap_or_else(|| panic!("{name} is not installed here; {NEEDS}"))
}

/// gdb's DAP interpreter came in gdb 14.
fn gdb_with_dap() {
    let out = Command::new("gdb")
        .arg("--version")
        .output()
        .unwrap_or_else(|e| panic!("gdb is not installed here ({e}); {NEEDS}"));
    let first = String::from_utf8_lossy(&out.stdout)
        .lines()
        .next()
        .unwrap_or_default()
        .to_owned();
    let major: u32 = first
        .split_whitespace()
        .last()
        .and_then(|v| v.split('.').next())
        .and_then(|m| m.parse().ok())
        .unwrap_or(0);
    assert!(major >= 14, "gdb's DAP needs gdb 14 or later: {first}");
}

/// The program's own lines in a debug result's output. gdb 15 reports what
/// it prints itself as the program's output too: a breakpoint set before
/// the program is loaded is "pending" until it is.
fn printed(text: &str) -> Vec<&str> {
    text.split_once("program output:\n")
        .map(|(_, out)| out)
        .unwrap_or_default()
        .lines()
        .filter(|l| {
            !l.starts_with("Breakpoint ")
                && !l.starts_with("No source file named ")
                && !l.trim().is_empty()
        })
        .collect()
}

/// The line (from 1) of `source` holding `marker`.
fn line_of(source: &str, marker: &str) -> usize {
    source
        .lines()
        .position(|l| l.contains(marker))
        .unwrap_or_else(|| panic!("no {marker} in the source"))
        + 1
}

/// Processes whose working directory is inside `dir`. The language server,
/// the debugger, the program and anything they start run there, so whatever
/// is still there after a call outlived it. A process killed at the end of
/// a call can take a moment to go, so this waits up to 3 s.
fn assert_nothing_left(dir: &Path) {
    let deadline = Instant::now() + Duration::from_secs(3);
    loop {
        let mut left = Vec::new();
        for entry in std::fs::read_dir("/proc").unwrap().flatten() {
            let name = entry.file_name();
            if !name.to_string_lossy().bytes().all(|b| b.is_ascii_digit()) {
                continue;
            }
            let Ok(cwd) = std::fs::read_link(entry.path().join("cwd")) else {
                continue;
            };
            if cwd.starts_with(dir) {
                let cmdline = std::fs::read(entry.path().join("cmdline")).unwrap_or_default();
                left.push(format!(
                    "{} {}",
                    name.to_string_lossy(),
                    String::from_utf8_lossy(&cmdline).replace('\0', " ").trim()
                ));
            }
        }
        if left.is_empty() {
            return;
        }
        assert!(
            Instant::now() < deadline,
            "processes outlived the call: {left:?}"
        );
        std::thread::sleep(Duration::from_millis(100));
    }
}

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
                "real-tools",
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
        Machine {
            _dir: dir,
            _sshd: sshd,
            key,
            target,
            work,
        }
    }

    /// A machine holding the `demo` crate.
    async fn with_crate() -> Machine {
        let m = Machine::new().await;
        std::fs::create_dir_all(m.work.join("src")).unwrap();
        for (name, text) in [
            ("Cargo.toml", CARGO_TOML),
            ("src/lib.rs", LIB_RS),
            ("src/words.rs", WORDS_RS),
            ("src/main.rs", MAIN_RS),
        ] {
            std::fs::write(m.work.join(name), text).unwrap();
        }
        m
    }

    /// A machine holding `prog.c`, built with debug information.
    async fn with_program() -> Machine {
        gdb_with_dap();
        let m = Machine::new().await;
        std::fs::write(m.work.join("prog.c"), PROG_C).unwrap();
        let built = Command::new(installed("cc"))
            .args(["-g", "-O0", "-o", "prog", "prog.c"])
            .current_dir(&m.work)
            .output()
            .unwrap();
        assert!(
            built.status.success(),
            "cc failed: {}",
            String::from_utf8_lossy(&built.stderr)
        );
        m
    }

    async fn run(&self, setup: &ToolSetup, tool: &str, args: Value) -> Outcome {
        let (_keep, mut cancel) = watch::channel(false);
        let workdir = self.work.to_str().unwrap();
        tools::run_machine_tool_with(
            &common::permit(),
            setup,
            &self.key,
            &self.target,
            workdir,
            tool,
            &args,
            &mut cancel,
        )
        .await
    }

    async fn lsp(&self, tool: &str, args: Value) -> Outcome {
        let server = installed("rust-analyzer");
        let setup = ToolSetup {
            lsp: BTreeMap::from([("rs".to_owned(), server.to_str().unwrap().to_owned())]),
            ..ToolSetup::default()
        };
        self.run(&setup, tool, args).await
    }

    /// The default adapter, `gdb -q -i=dap`, found on sshd's default PATH.
    async fn debug(&self, args: Value) -> Outcome {
        let setup = ToolSetup::default();
        assert_eq!(setup.debug_adapter.as_deref(), Some("gdb -q -i=dap"));
        self.run(&setup, "debug", args).await
    }

    fn read(&self, name: &str) -> String {
        std::fs::read_to_string(self.work.join(name)).unwrap()
    }
}

#[tokio::test]
#[ignore = "needs rust-analyzer, cargo, cc and gdb 14+; run with --ignored"]
async fn rust_analyzer_finds_a_definition_across_crates() {
    let m = Machine::with_crate().await;
    let found = m
        .lsp(
            "lsp_find",
            json!({"path": "src/main.rs", "line": 2, "symbol": "greet", "kind": "definition"}),
        )
        .await;
    assert!(!found.is_error, "{found:?}");
    assert_eq!(
        found.text,
        "src/lib.rs:4:8  pub fn greet(name: &str) -> String {"
    );
    assert_nothing_left(&m.work);
}

#[tokio::test]
#[ignore = "needs rust-analyzer, cargo, cc and gdb 14+; run with --ignored"]
async fn rust_analyzer_finds_every_reference_in_characters() {
    let m = Machine::with_crate().await;
    let used = m
        .lsp(
            "lsp_find",
            json!({"path": "src/lib.rs", "line": 4, "symbol": "greet", "kind": "references"}),
        )
        .await;
    assert!(!used.is_error, "{used:?}");
    assert_eq!(
        used.text,
        "src/lib.rs:4:8  pub fn greet(name: &str) -> String {\n\
         src/main.rs:2:26  println!(\"{}\", demo::greet(\"you\"));\n\
         src/words.rs:1:12  use crate::greet;\n\
         src/words.rs:4:18  let e = \"🙂\"; greet(e) + &greet(\"é\")\n\
         src/words.rs:4:30  let e = \"🙂\"; greet(e) + &greet(\"é\")"
    );
    assert_nothing_left(&m.work);
}

#[tokio::test]
#[ignore = "needs rust-analyzer, cargo, cc and gdb 14+; run with --ignored"]
async fn a_rust_analyzer_rename_changes_every_file_and_still_builds() {
    let m = Machine::with_crate().await;
    let renamed = m
        .lsp(
            "lsp_rename",
            json!({"path": "src/lib.rs", "line": 4, "symbol": "greet", "new_name": "welcome"}),
        )
        .await;
    assert!(!renamed.is_error, "{renamed:?}");
    assert_eq!(
        renamed.text,
        "renamed `greet` to `welcome` in 3 files: src/lib.rs, src/main.rs, src/words.rs"
    );
    assert_eq!(renamed.changes.len(), 3, "{:?}", renamed.changes);
    assert_eq!(m.read("src/lib.rs"), LIB_RS.replace("greet", "welcome"));
    assert_eq!(m.read("src/words.rs"), WORDS_RS.replace("greet", "welcome"));
    assert_eq!(m.read("src/main.rs"), MAIN_RS.replace("greet", "welcome"));
    assert_nothing_left(&m.work);
    let checked = Command::new(installed("cargo"))
        .args(["check", "--offline", "--quiet"])
        .current_dir(&m.work)
        .output()
        .unwrap();
    assert!(
        checked.status.success(),
        "the renamed crate does not build: {}",
        String::from_utf8_lossy(&checked.stderr)
    );
}

#[tokio::test]
#[ignore = "needs rust-analyzer, cargo, cc and gdb 14+; run with --ignored"]
async fn gdb_stops_at_a_breakpoint_with_the_stack_and_locals() {
    let m = Machine::with_program().await;
    let seen = m
        .debug(json!({"program": "prog",
                      "breakpoints": [{"path": "prog.c", "line": line_of(PROG_C, "in add")}]}))
        .await;
    assert!(!seen.is_error, "{seen:?}");
    let expected = format!(
        "stop 1 (breakpoint): prog.c:{} in add\n  called from prog.c:{} in main\n",
        line_of(PROG_C, "in add"),
        line_of(PROG_C, "/* call */")
    );
    assert!(seen.text.starts_with(&expected), "{}", seen.text);
    assert!(seen.text.contains("\n  sum = 3 (int)\n"), "{}", seen.text);
    assert!(
        seen.text
            .contains("\nthe session ended after the stops asked for; the program was stopped"),
        "{}",
        seen.text
    );
    assert_nothing_left(&m.work);
}

#[tokio::test]
#[ignore = "needs rust-analyzer, cargo, cc and gdb 14+; run with --ignored"]
async fn gdb_continues_to_a_second_stop() {
    let m = Machine::with_program().await;
    let seen = m
        .debug(json!({"program": "prog", "stops": 2, "breakpoints": [
            {"path": "prog.c", "line": line_of(PROG_C, "in add")},
            {"path": "prog.c", "line": line_of(PROG_C, "/* after */")},
        ]}))
        .await;
    assert!(!seen.is_error, "{seen:?}");
    let second = format!(
        "stop 2 (breakpoint): prog.c:{} in main\n",
        line_of(PROG_C, "/* after */")
    );
    let at = seen
        .text
        .find(&second)
        .unwrap_or_else(|| panic!("{}", seen.text));
    let after = &seen.text[at..];
    assert!(
        after.contains("\n  x = 1 (int)\n") && after.contains("\n  y = 3 (int)\n"),
        "{}",
        seen.text
    );
    // Stopped before the second print.
    assert_eq!(printed(&seen.text), ["y=3"], "{}", seen.text);
    assert_nothing_left(&m.work);
}

#[tokio::test]
#[ignore = "needs rust-analyzer, cargo, cc and gdb 14+; run with --ignored"]
async fn gdb_says_when_the_program_ends_before_any_breakpoint() {
    let m = Machine::with_program().await;
    let seen = m
        .debug(json!({"program": "prog",
                      "breakpoints": [{"path": "prog.c", "line": line_of(PROG_C, "/* hang */")}]}))
        .await;
    assert!(!seen.is_error, "{seen:?}");
    assert!(
        seen.text.starts_with(
            "no breakpoint was hit\nthe program exited with status 0\nprogram output:\n"
        ),
        "{}",
        seen.text
    );
    assert_eq!(printed(&seen.text), ["y=3", "x=9"], "{}", seen.text);
    // `-q`: no banner.
    assert!(!seen.text.contains("GNU gdb"), "{}", seen.text);
    assert_nothing_left(&m.work);
}

#[tokio::test]
#[ignore = "needs rust-analyzer, cargo, cc and gdb 14+; run with --ignored"]
async fn gdb_stops_a_hung_program_at_the_time_limit() {
    let m = Machine::with_program().await;
    let started = Instant::now();
    let seen = m
        .debug(
            json!({"program": "prog", "args": ["hang"], "timeout_secs": 3,
                      "breakpoints": [{"path": "prog.c", "line": line_of(PROG_C, "/* end */")}]}),
        )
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
    assert_nothing_left(&m.work);
}

/// A process a test started, killed when the test ends, failed or not. Its
/// output goes nowhere: one holding the test's stderr kept a failed run's
/// SSH session open for an hour.
struct Running(std::process::Child);

impl Running {
    fn start(m: &Machine, args: &[&str]) -> Running {
        let child = Command::new(m.work.join("prog"))
            .args(args)
            .current_dir(&m.work)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        // Let it reach its loop (and its prctl) before anything attaches.
        std::thread::sleep(Duration::from_millis(300));
        Running(child)
    }

    fn still_running(&mut self) -> bool {
        self.0.try_wait().unwrap().is_none()
    }
}

impl Drop for Running {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

/// gdb stops the process it attaches to; the session continues it to the
/// breakpoint, and detaches at the end, leaving it running.
#[tokio::test]
#[ignore = "needs rust-analyzer, cargo, cc and gdb 14+; run with --ignored"]
async fn a_gdb_attach_stops_at_the_breakpoint_and_leaves_the_process_running() {
    let m = Machine::with_program().await;
    let mut process = Running::start(&m, &["hang", "open"]);
    let seen = m
        .debug(json!({"pid": process.0.id(), "timeout_secs": 20,
                      "breakpoints": [{"path": "prog.c", "line": line_of(PROG_C, "/* hang */")}]}))
        .await;
    assert!(!seen.is_error, "{seen:?}");
    assert!(
        seen.text.starts_with(&format!(
            "stop 1 (breakpoint): prog.c:{} in main\n",
            line_of(PROG_C, "/* hang */")
        )),
        "{}",
        seen.text
    );
    assert!(
        seen.text.contains("\n  x = 9 (int)\n") && seen.text.contains("\n  y = 3 (int)\n"),
        "{}",
        seen.text
    );
    assert!(
        seen.text
            .contains("\nthe session ended after the stops asked for; the process was detached and keeps running"),
        "{}",
        seen.text
    );
    std::thread::sleep(Duration::from_millis(500));
    assert!(
        process.still_running(),
        "an attach must leave the process running, but it ended"
    );
}

/// An attach the person may not make (pid 1 is root's) is refused by the
/// kernel. gdb answers it as made; the tool says it was not.
#[tokio::test]
#[ignore = "needs rust-analyzer, cargo, cc and gdb 14+; run with --ignored"]
async fn a_refused_gdb_attach_is_said_plainly() {
    let m = Machine::with_program().await;
    let started = Instant::now();
    let seen = m
        .debug(json!({"pid": 1, "timeout_secs": 20,
                      "breakpoints": [{"path": "prog.c", "line": line_of(PROG_C, "/* hang */")}]}))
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
    assert_nothing_left(&m.work);
}
