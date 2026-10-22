# The code tools against a real rust-analyzer and gdb (2026-10-21)

**Asked:** "Run the LSP and debug tools against the real rust-analyzer and
gdb in fcnest once the other session releases it, and update the plan's
stale line."

Until now `lsp_find`, `lsp_rename` and `debug` had run only against scripted
servers ([lsp-tools](../lsp-tools-2026-10-20/README.md),
[debug-tool](../debug-tool-2026-10-20/README.md)). The first run against
the real ones failed 7 of 8 tests. Each failure was a way a real server
differs from the scripts. The helpers now handle every one of them, and the
scripts model them, so the fast suites keep them fixed.

## Setup

- **Machine:** aarch64 `fcnest`, Ubuntu 24.04.4, with the same real sshd
  fixture as the other tool suites.
- **Tools:**
  - rust-analyzer 1.99.1 and rust-src, from rustup in `~/.cargo/bin`;
  - cargo 1.99.1;
  - GNU gdb 15.1 (Ubuntu's);
  - cc 13.3;
  - python3 3.12.3.
- **Yama `ptrace_scope` is 1**, Ubuntu's default.
- **The suite.** `crates/hearth-control/tests/real_code_tools.rs` has 9
  tests. They are `#[ignore]`d because they need those tools; a missing tool
  fails a test rather than skipping it:

  ```
  cargo test -p hearth-control --test real_code_tools -- --ignored --test-threads=1
  ```

- **What the tests use.**
  - rust-analyzer gets a small Cargo crate: a library, a module and a binary
    that calls the library. An emoji and an accented letter come before the
    calls.
  - gdb gets a small C program built with `-g -O0`. It runs, hangs, or
    hangs and lets any process of the same person trace it
    (`PR_SET_PTRACER_ANY`).
  - After each call, the test checks that no process is left in the call's
    working directory.

## What the real servers do differently

**rust-analyzer: an early question gets an empty answer.**

- It answers a request it gets while still loading the project from what it
  has so far: no definition, no references. A rename failed with "No
  references found at position".
- A probe showed what it reports. It sends
  `experimental/serverStatus` with `quiescent: false` at once, and
  `quiescent: true` 1.8 s later, once indexing ends. A references request
  sent at 0.5 s got 0 results; every one sent after 1.8 s got all 4. It
  sends the status only to a client that asks
  (`experimental.serverStatusNotification`), and it also reports work-done
  progress.

**gdb 15 behaves differently from the order the DAP specification describes.**

- **`launch` runs the program at once** (`exec_and_expect_stop("run")`),
  and `configurationDone` does nothing. Every request made while the
  program runs is refused with `notStopped`.
  - Breakpoints sent after `launch` came too late: "no breakpoint was hit".
  - A `configurationDone` sent while the program ran failed with
    "configurationDone: notStopped".
- **Everything gdb prints goes out as program output** (category
  `stdout`): its banner, and its own messages.
- **A refused attach is answered as made.** `exec_and_log` swallows the
  error. The session then waited for its time limit and said "the process
  was detached and keeps running".
- **It marks no scope expensive, its registers included.** Each stop listed
  50 register values as locals.
- **It sends variable types only to a client that says it supports them**
  (`supportsVariableType`).

**The test harness itself.** The first attach test failed before it killed
the program it had started. That program held the test's stderr, so
`limactl shell` did not return for an hour, until another session killed
the program.

## What changed

**`src/tools/lsp_helper.py`**

- It asks for `window.workDoneProgress` and
  `experimental.serverStatusNotification`.
- After opening the file, `settle()` waits until the server has loaded the
  project:
  - a server that sends its status is ready once it says `quiescent: true`;
  - any other server is ready once no work-done progress is open and it has
    sent nothing for 0.3 s.
- The wait counts against the call's time limit. A server still loading
  when the time runs out gets "the language server was still loading the
  project when the time ran out".

**`src/tools/dap_helper.py`**

- **The order of requests.** The helper waits up to 1 s for an
  `initialized` event before it asks to launch. If one comes (gdb sends it
  right after `initialize`), the breakpoints are set before `launch` or
  `attach`, which the specification allows once `initialized` has arrived.
  If none comes, the old order stands: launch, `initialized`, breakpoints.
- **`configurationDone`.** A `notStopped` answer (a reason the
  specification names) means the program already runs, so configuration is
  over.
- **Attaches.**
  - An attach is checked with `threads`. If there are none: "the debugger
    did not attach to process N: it may not be the person's to trace, or it
    has ended".
  - A stop whose reason is `attach` or `entry` is not one the person asked
    for, so the session continues past it.
- **Locals.** Scopes with `presentationHint: "registers"` are skipped, and
  the helper sends `supportsVariableType`.
- **The default adapter is `gdb -q -i=dap`** (`ToolSetup`, `config.rs`), so
  there is no banner.

**`tests/fixtures/fake_lsp.py` and `tests/fixtures/fake_dap.py`**

- `fake_lsp.py` has two new modes:
  - `--status S` loads for S seconds and says so as rust-analyzer does;
  - `--progress S` says so with work-done progress instead.

  Either way it finds nothing while it loads.
- `fake_dap.py` has two new modes:
  - `--gdb15` behaves as gdb 15 does: `launch` runs at once,
    `configurationDone` answers `notStopped`, an attach stops the process,
    there is an unmarked Registers scope, and types come only when asked
    for;
  - `--refuse-attach` answers an attach as made but has no threads.

**New fast tests**

- `lsp_tools`: `a_server_still_loading_the_project_is_waited_for`.
- `debug_tool`:
  - `an_adapter_that_runs_at_launch_gets_the_breakpoints_first`;
  - `an_attach_stop_is_continued_past_to_the_breakpoint`;
  - `an_attach_the_debugger_could_not_make_is_said_plainly`.

**The real suite.** Every program a test starts is owned by a guard that
kills it when the test ends, whether it passed or failed. The program's
stdin, stdout and stderr go to `/dev/null`.

## Results (aarch64 `fcnest`, `--release --locked --offline -j1`)

| Run | Result |
|---|---|
| `real_code_tools`, before the fixes | 1 passed, 7 failed (the first suite had 8 tests) |
| `real_code_tools`, after | 9 passed, 0 failed (13.3 s) |
| `debug_tool` | 11 passed, 0 failed |
| `lsp_tools` | 6 passed, 0 failed |

All three ran with `--include-ignored --test-threads=1`.

**What the real tests check:**

| Test | Shows |
|---|---|
| `rust_analyzer_finds_a_definition_across_crates` | the definition, from the binary into the library: `src/lib.rs:4:8  pub fn greet(name: &str) -> String {` |
| `rust_analyzer_finds_every_reference_in_characters` | 5 places in 3 files: the declaration, a `use`, a call inside `println!`, and two calls after an emoji, at columns 18 and 30 counted in characters |
| `a_rust_analyzer_rename_changes_every_file_and_still_builds` | "renamed `greet` to `welcome` in 3 files"; each file as expected; `cargo check` passes on the result; nothing left running |
| `gdb_stops_at_a_breakpoint_with_the_stack_and_locals` | `stop 1 (breakpoint): prog.c:7 in add`, called from `prog.c:15 in main`; `sum = 3 (int)`; the program stopped; nothing left |
| `gdb_continues_to_a_second_stop` | the second stop at `prog.c:17 in main` with `x = 1 (int)` and `y = 3 (int)`; only `y=3` was printed |
| `gdb_says_when_the_program_ends_before_any_breakpoint` | "no breakpoint was hit", exit status 0, then `y=3` and `x=9`; no banner |
| `gdb_stops_a_hung_program_at_the_time_limit` | a 3 s limit; the call returned in under 15 s; nothing left |
| `a_gdb_attach_stops_at_the_breakpoint_and_leaves_the_process_running` | gdb's own stop at the attach is passed over; the session stops at the breakpoint in the loop with `x = 9 (int)` and `y = 3 (int)`; the process is still running afterwards |
| `a_refused_gdb_attach_is_said_plainly` | pid 1: "the debugger did not attach to process 1", in under 15 s; nothing left |

### Red proofs (`mutants.py`, `run_mutants.py`, `mutants.json`): 11 of 11 red

Each mutant takes one fix back out. Logs are in `mutant-logs/`. The three
marked "real" ran against rust-analyzer or gdb themselves.

| Mutant | What breaks |
|---|---|
| no settle | `a_server_still_loading_the_project_is_waited_for` fails |
| no settle (real) | rust-analyzer: "the language server found no definition of `greet`" |
| status not asked for | the same fast test fails: the server never says it is loading, and 0.3 s of quiet comes first |
| progress ignored | the same fast test fails at its progress half |
| launch first, the old order | `an_adapter_that_runs_at_launch_gets_the_breakpoints_first` fails |
| launch first (real) | gdb: "no breakpoint was hit" |
| `notStopped` fatal | "configurationDone: notStopped" |
| attach unchecked (real) | gdb, pid 1: `a_refused_gdb_attach_is_said_plainly` fails after waiting 20 s for a stop that could not come |
| attach stop counted | "stop 1 (attach)" in place of the breakpoint |
| registers read | the gdb-15 fast test fails: register values appear among the locals |
| no variable types | the same test fails: `x = 1` without `(int)` |

The runner is the one from [debug-tool](../debug-tool-2026-10-20/README.md),
at `-j1`, since fcnest has no swap.

## Not covered

- **gdb's own messages are still in the program output.** gdb 15 sends its
  console output as the program's. A breakpoint set before the program is
  loaded adds "No source file named …" and "Breakpoint 1 (…) pending.", and
  then "Breakpoint 1 at …" once it is placed. `-q` removes only the banner.
- **rust-analyzer is not on sshd's default PATH.** The default `rs =
  "rust-analyzer"` finds nothing in fcnest: rustup installs it in
  `~/.cargo/bin`, which a non-login SSH command does not have. The tests
  name it by its path. A guest image must put its servers on that PATH, or
  `[tools.lsp]` must name them by path.
- **Only these two servers ran.**
  - Not tried: the other default servers (pylsp, gopls,
    typescript-language-server, clangd), lldb-dap, and gdb 16 or later.
  - The 0.3 s quiet rule has not met a real server that reports neither a
    status nor progress.
  - An adapter that sends `initialized` only after `launch` now waits 1 s
    first.
- **Each call starts a fresh rust-analyzer.** It took 1.8 s to load this
  4-file crate in the probe. A large workspace is indexed again on every
  call, within the 180 s limit.
- **Attaching under Yama 1** works only for a process the person may
  trace: one that allows it, as here, or a descendant.
- **Arguments are read too.** gdb lists them in their own scope beside the
  locals; [debug-tool](../debug-tool-2026-10-20/README.md) said locals
  only.
