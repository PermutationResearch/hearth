# Heartbox CLI and assistant clients

Standalone Heartboxes use the signed-in person's existing Hearth account and
operator-prepared clean image. They do not require a coordinator thread or fleet.
The control plane owns provisioning, command execution, cancellation, captured
output and cleanup after a client disconnects. This phase does not apply changes
back to a host repository, publish commits, grant network access or expose ports.

## Sign in and create

Run the installed matching `hearth` binary on the computer running your client:

```bash
hearth login --server https://your-hearth.example
hearth heartbox create acme --repo /absolute/path/to/repository --json
```

The client exports committed `HEAD` and its complete reachable history through a
private temporary Git metadata view. Uncommitted files, the source index,
repository configuration and hooks are not copied. Shallow repositories and
bundles over 64 MiB are refused. Review committed history before uploading: files
committed earlier remain part of that history, even when deleted at HEAD.

The CLI prints the session UUID on stderr before submitting creation and waits
for `ready`. Supply `--id UUID` to keep an explicit request identity across a
transport failure. For every effect, use the same ID when inspecting an uncertain
request; do not generate another ID to replay it.

## Commands and evidence

Replace `SESSION`, `OPERATION` and `ARTIFACT` with returned UUIDs:

```bash
hearth heartbox list --json
hearth heartbox exec SESSION --id OPERATION --timeout 300 -- python3 -m unittest
hearth heartbox status SESSION --command OPERATION --json
hearth heartbox cancel SESSION OPERATION
hearth heartbox output SESSION OPERATION --stream stdout --offset 0 --limit 65536 --json
hearth heartbox read SESSION src/app.py
hearth heartbox write SESSION src/app.py --file /absolute/path/to/local/app.py
hearth heartbox diff SESSION
hearth heartbox collect SESSION
hearth heartbox artifact SESSION ARTIFACT --output /new/path/changes.tar.gz
hearth heartbox destroy SESSION
```

`exec`, `read`, `write`, `diff` and `collect` generate an operation UUID unless
`--id UUID` supplies one. They print it before dispatch, then poll its retained
result. `--wait-secs N` changes the local wait limit (default 600); `--timeout N`
sets an explicit exec deadline up to 3,600 seconds, subject to the operator's
configured maximum. If omitted, the server selects its configured bounded default;
the client does not force a 300-second value. Ending a local wait does not cancel or
replay server work. Use `status` or `cancel` with the printed IDs.

Results are structured JSON. Read/write file content is bounded to 1 MiB. A read
operation returns a bounded result preview (16 KiB), not necessarily the entire
file; retrieve remaining captured bytes with `output` and its chunk offsets.
The captured read result is JSON containing `content_base64`; assemble its output
chunks before decoding that file-content field. A completed collection command supplies `artifact_id` for archive download.
Nonzero guest exit, timeout, cancellation and an
uncertain outcome make the waiting CLI command exit nonzero. `status` reports
retained evidence without re-executing it. Output is base64 with offsets and
`dropped_bytes`; request further chunks with `next_offset`, and do not describe a
truncated capture as complete. Archive downloads refuse existing output files,
check chunk identity and SHA256, and retain an interrupted file as incomplete.

A successful current-generation collection permits ordinary destroy. If the
owner deliberately wants to lose uncollected changes, the separate disposal
request is:

```bash
hearth heartbox destroy SESSION --discard-uncollected-changes
```

A destroy response records the request; poll session status for observed cleanup.
It is not a collection receipt or proof that deletion has already happened.

## Project-local assistant configuration

Run `hearth login` first. Every example launches the same compact-JSONL stdio
server, `hearth heartbox mcp`. Replace `/absolute/path/to/hearth` with the installed
matching binary. Merge the entry into an existing configuration; no command here
installs or edits client configuration automatically. No credential belongs in
these files. The subprocess reads the same user's private Hearth session file.

For **Codex**, use `.codex/config.toml` in a trusted project:

```toml
[mcp_servers.heartbox]
command = "/absolute/path/to/hearth"
args = ["heartbox", "mcp"]
startup_timeout_sec = 30
tool_timeout_sec = 300
```

For **Claude Code**, use `.mcp.json` at the project root:

```json
{
  "mcpServers": {
    "heartbox": {
      "type": "stdio",
      "command": "/absolute/path/to/hearth",
      "args": ["heartbox", "mcp"]
    }
  }
}
```

For **Cursor**, use `.cursor/mcp.json`:

```json
{
  "mcpServers": {
    "heartbox": {
      "command": "/absolute/path/to/hearth",
      "args": ["heartbox", "mcp"]
    }
  }
}
```

If the assistant uses a different `XDG_CONFIG_HOME`, give its subprocess the same
non-secret configuration-directory setting used for `hearth login`. Do not paste
`session.json` or its token into MCP configuration. Project trust and server
approval follow the client's own settings. Configuration formats were checked
against the official [Codex](https://developers.openai.com/codex/mcp),
[Claude Code](https://code.claude.com/docs/en/mcp) and
[Cursor](https://cursor.com/docs/mcp) documentation.

## MCP workflow

The advertised tools are `heartbox_create`, `heartbox_exec`,
`heartbox_read_file`, `heartbox_write_file`, `heartbox_diff`, `heartbox_collect`,
`heartbox_status`, `heartbox_cancel`, `heartbox_output`, `heartbox_artifact` and
`heartbox_destroy`. File paths refer to the disposable guest workspace.

Every create/effect tool requires a stable caller-chosen `id`. For creation,
pass `team` and `repo`, an absolute repository path on the computer running this
MCP process. It exports the same complete committed HEAD as the CLI and sends
only the bundle and seed hash to HTTP; the local path is never forwarded:

```json
{
  "name": "heartbox_create",
  "arguments": {
    "id": "11111111-1111-4111-8111-111111111111",
    "team": "acme",
    "repo": "/absolute/path/to/project"
  }
}
```

An explicitly prepared `seed_head` plus `bundle_base64` pair remains supported
instead of `repo`. These two forms are exclusive; the server never accepts a
repository path. Uncommitted changes and local Git configuration are not imported.
Other effects require
`session_id`. Inspection/cancellation use `operation_id`; archive reads use
`artifact_id`. Read each tool's schema for chunk and timeout fields.

Effects return accepted records promptly. Follow `heartbox_status` until the
operation completes, then inspect `exit_code`, `error`, cancellation/timeout and
cleanup fields. `uncertain` requires inspection and recovery; it never authorizes
a new-ID replay. API errors are MCP `isError` results with the server's reason.
Notifications cannot execute effects. Losing the MCP process does not lose the
server's operation IDs or imply guest shutdown.

These examples document configuration and protocol behavior. Local mock tests do
not qualify a real Codex, Claude Code or Cursor installation, OIDC login, host,
image or disposable VM journey; record those integration checks separately.
