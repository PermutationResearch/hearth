---
name: delegating-to-agents
description: Choose or coordinate workers; hand off safely to Codex, Pi, OMP, cmux or Tern; verify delegated work.
---
# Delegating to agents

Use for worker selection, assignments, terminal handoffs, and following agent work. Honor the user's selected agent, terminal and scope. If asked only for instructions, explain them without launching anything. A skill does not grant permission to disclose credentials, disable controls, merge or ship.

## Assign work

- Follow an explicit agent choice, including OMP in Tern. Otherwise choose an available worker suited to the task: Hearth's own workers where appropriate, Codex for coding, or Pi for other and design work. Verify available tools and configured model; never assert all installations use one model or have unlimited usage.
- Give each worker a clear outcome, relevant context, constraints and verification. Assign file or module ownership; instruct workers in shared checkouts to preserve everyone else's changes. Leave out unrelated secrets or private data. The coordinator owns integration and final verification.

## Terminal handoff

1. Check that the requested terminal and agent exist and read their installed help. Identify the target session and pane; use a new tab or isolated pane if appropriate. Confirm a PTY is available when an interactive agent requires one. Do not interrupt existing work.
2. A TUI may submit on each newline. For a long assignment, write the full text to a file the worker can read. Send one short, single-line prompt pointing to the absolute file path, then press Enter as a separate action; verify the worker received it.
3. For cmux, an example for surface 7 is `cmux send --surface surface:7 "read /tmp/task.md and follow it"`, followed by `cmux send-key --surface surface:7 enter`. Replace the path and surface with the actual ones. Shell-quote arguments safely; do not insert untrusted text into shell code. Do not use these cmux commands for Tern or tmux.
4. For Tern, check `tern new --help`, `tern send --help` and `tern capture --help`; use Tern's own launch, send and capture controls and a specifically identified tab or pane. Prefer the terminal's structured process and input APIs.
5. Connect to a remote host only with authorization and run the worker there when appropriate. Never disable approval or permission checks to make a handoff easier.

## Completion

A launch acknowledgement is not completion. Confirm receipt, check progress with the agent's supported status controls, inspect its result and run relevant tests before reporting success. Start with short polling intervals, back off for long jobs and report meaningful changes. Do not mistake an agent-generated predicted message for a user instruction. If the worker or verification is unavailable, report the blocker and what remains.
