---
name: delegating-to-agents
description: Delegate and follow work in another agent or terminal session when the user authorizes delegation.
---
# Delegating to agents

Read this before spawning, handing work to, or relaying instructions to another agent. The user's chosen agent, environment, permissions and repository instructions take precedence. Use Hearth's own worker and task facilities when they fit; a terminal or external agent is useful only when available and authorized. A skill does not grant permissions, credentials, network access, or approval to merge or ship.

## Choose and assign

- For coding, prefer Codex CLI when available and compatible with the task. For other work or frontend/design, Pi is an option. Honor a different explicit choice, such as OMP in Tern. Model, pricing, provider and availability depend on the actual installation; do not assume a particular model, subscription, or unlimited usage.
- Give each worker a concrete outcome, relevant context, file ownership, constraints and verification steps. Tell workers sharing a checkout to preserve others' edits. For substantial work, use an isolated candidate when appropriate and keep integration and verification with the coordinator.
- Do not send secrets or more private context than the task requires. Use the agent's supported session controls and existing authorization boundaries. Preserve the owner's approval requirements.

## Interactive terminal agents

Prefer a structured launch or session API. First confirm the selected terminal and agent are installed, inspect their current help, and identify the target pane so an existing session is not interrupted. Use a PTY where the agent requires an interactive terminal. For example, Codex, Pi and OpenCode commonly require one; verify the actual command and flags for the installed version.

When sending to an interactive TUI, send one single-line prompt, then a separate Enter. For lengthy instructions, write a handoff file the worker can read and send a short instruction naming its absolute path. Never assume a literal newline in typed input is safe: it may submit partial prompts. Use the terminal's structured argument or paste API rather than constructing shell strings from untrusted input.

For cmux, after verifying its installed help, the commands are `cmux send --surface SURFACE "single-line prompt"` and `cmux send-key --surface SURFACE enter`. These are examples for cmux, not Tern or tmux commands. In Tern use its own `tern new`, `tern send` and `tern capture` interfaces; inspect their help first. Use a fresh tab or a specifically identified pane.

For a remote host, only use a user-authorized connection and run the worker on that host if the task calls for remote execution. Respect the host's permissions and installation; never disable a permission gate as a convenience.

## Follow through

Confirm that the worker accepted the request and is running. Poll with the session's supported status or capture command, starting with short intervals and backing off for longer work; do not mistake an agent's predicted next message for a user instruction. Report meaningful progress, blockers, and user decisions needed. Verify the resulting files, tests and provenance before integrating work; do not claim completion from a launch acknowledgment. Follow the user's preference about updates and avoid unsolicited recurring status messages.
