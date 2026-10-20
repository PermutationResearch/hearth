# The debug tool: one DAP session per call (2026-10-20)

**The rule.** A debugger attach is:

- scoped to the guest and the thread;
- unable to outlive the thread's authority;
- killed on restart or timeout;
- recorded in the journal;
- never more privileged than the person;
- run without a long-lived debug port.

## What was built

- **One tool, `debug`.** It changes things (a program runs), so it waits for
  approval in `ask` mode. It takes:
  - `program` with optional `args` to launch, or `pid` to attach;
  - `breakpoints` as path and line, 1 to 20;
  - `stops`, how many stops to record (1 to 5);
  - `timeout_secs` (default 60, at most 300).
- **The adapter is configured, not chosen.** `[tools] debug_adapter` in
  `control.toml` (default `gdb -i=dap`; unset turns the tool off). The model
  never names a command.
- **One session, one call.**
  - A helper (`src/tools/dap_helper.py`, sent on stdin to `python3 -`;
    nothing is installed) starts the adapter in the thread's working
    directory, as the person, over stdio through the call's SSH session.
    No port is opened.
  - It runs `initialize`, then `launch` or `attach`, then `setBreakpoints`
    and `configurationDone`.
  - At each stop it records the stack (up to 10 frames) and the locals
    of the top frame (up to 50 per scope, skipping scopes the adapter marks
    expensive). Then it continues until it has the stops asked for or the
    program ends.
- **How the session ends.**
  - It always disconnects. A program it launched is stopped
    (`terminateDebuggee`). A process it attached to was running before the
    call, so it is detached and keeps running.
  - The adapter gets 3 s past the time limit to disconnect cleanly; then it
    is killed.
  - Then the helper ends its whole process group, itself included. Whatever
    the adapter started, and failed to stop, ends with the call.
  - A timeout (the call's limit plus 15 s) or a cancel kills the group, as
    for any machine tool. A call cut short by a control-plane restart is
    uncertain and never re-run.
- **Journaled.** The result names each stop's place, stack and locals, how
  the session ended, and the program's output (up to 4,000 characters). It
  is the call's `tool.result`, like any tool's.

## Results (aarch64 `fcnest`, real sshd)

`tests/debug_tool.rs` passed 7/7 against `fixtures/fake_dap.py`: real DAP
framing over stdio, scripting a small text "program".

| Test | Shows |
|---|---|
| `a_session_stops_at_a_breakpoint_reports_locals_and_ends` | `stop 1 (breakpoint): prog.txt:3 in main`, `x = 1 (int)`, the program stopped, its output; no adapter left running |
| `a_session_continues_between_stops` | two stops, the locals at each |
| `a_program_that_ends_first_says_so` | "no breakpoint was hit", exit status 0 |
| `a_hung_program_is_stopped_at_the_time_limit_and_nothing_is_left` | a 2 s limit ends a program that never finishes in under 15 s; nothing left running |
| `nothing_an_adapter_starts_outlives_the_call` | an adapter that starts `sleep 3001` and never stops it: the process is gone when the call returns |
| `an_attach_detaches_and_leaves_the_process_running` | an attach to a running `sleep` stops at its breakpoint; the process is still running after the call |
| `an_unusable_adapter_is_said_plainly` | no adapter configured, an uninstalled adapter, no breakpoints: each a clear error |

Whole-tree checks:

- `cargo test --workspace --no-fail-fast`: 976 passed, 0 failed, 31
  ignored (158 suites). `lsp_tools` is 5/5 after its helper moved to the
  shared `run_helper`.
- `hearth-control` with `HEARTH_TEST_DATABASE_ROLE=hearth_app`: 375 passed,
  0 failed, 4 ignored.
- `cargo clippy --workspace --all-targets -- -D warnings` and
  `cargo fmt --all -- --check`: clean.

### Red proofs (`mutants.py`, results in `mutants.json`)

| Mutant | Red at |
|---|---|
| the helper does not end its process group | "a debug session outlived its call: [... sleep 3001]" |
| no locals are read at a stop | the breakpoint test's expected text |
| an attach also terminates the debuggee | "an attach must leave the process running, but it ended: … (9)" |
| the helper ignores the time limit | the hung-program test took 17.1 s, until the outer kill |

The no-group-kill mutant left its `sleep 3001` running in fcnest, as that
test predicts. It was killed by hand before the full suite ran.

### Found while writing the proofs

An attach first ended with `terminateDebuggee: true` like a launch. That
would have killed the person's own process when the call ended. Now an
attach detaches. `an_attach_detaches_and_leaves_the_process_running` and
the `attach-terminates` mutant cover it.

## Not covered

- **No real debugger ran.** No `gdb`, `lldb` or `lldb-dap` is installed in
  fcnest (Ubuntu 24.04), and
  installing it, or `lldb-dap`, is a download that was not approved. The
  framing and the request order follow the DAP specification. Real
  adapters may differ: gdb's DAP needs gdb 14 or later.
- **Attach depends on the machine's ptrace policy.** Under Yama
  `ptrace_scope` 1 (Ubuntu's default, and fcnest's), the person cannot attach to a
  process that is not their own child, so an attach fails with the
  adapter's error. That is the person's own limit, not a new one.
- **A killed adapter can leave an attached process damaged.** If the
  adapter does not disconnect within its 3 s, it is killed while still
  attached. The kernel detaches the process, but breakpoints the adapter
  inserted may still be in its memory. A launched program is killed with
  its group, so this applies only to an attach.
- **No thread-level test** at the time. Added later the same day:
  `tests/thread_code_tools.rs` runs a debug session through the thread
  runner, held for approval in `ask` mode
  ([command-writes](../command-writes-2026-10-20/README.md)).
- **Locals only.** Arguments, registers and expensive scopes are not read.
  Nothing is evaluated, and nothing changes the program's memory.
