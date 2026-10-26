# Heartbox CLI and assistant clients

Standalone Heartboxes use the signed-in person's existing Hearth account and
operator-prepared clean image. They do not require a coordinator thread or fleet.
The control plane owns provisioning, command execution, cancellation, captured
output and cleanup after a client disconnects. Selected reviews can be exported
locally or verified and published to an operator-configured canonical project. Network access and exposed ports remain
operator policy.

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
`heartbox_destroy`, plus the selected-review and publication tools below. Guest
file paths are relative to the disposable workspace; export output paths are
local to the computer running the MCP process.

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


## Review selected files

Capture an immutable proposal against the admitted seed, then inspect it by its
stable review ID. The review command ID equals the review ID:

```bash
hearth heartbox review SESSION --path src/app.py --path tests/test_app.py --id REVIEW
hearth heartbox review SESSION --review REVIEW
```

Select exact normalized file paths, up to 64. Directories, glob patterns,
symlinks, submodules and `.git` paths are refused. For a rename, select both the
old path and the new path; deletion is an absent after-image. Each image is at
most 1 MiB and the complete encoded JSON package is at most 2 MiB. Oversize
reviews fail explicitly. Review does not advance the workspace generation or
change its HEAD, index, configuration or unselected files. Before-images come
from the admitted seed, even if commands moved the guest's HEAD.

Metadata includes before/after hashes, byte lengths and modes, text/binary kind,
and bounded text previews with explicit truncation. A preview is not the entire
file. MCP `heartbox_review` requires `{session_id,id,paths}` and returns an
accepted operation promptly; poll `heartbox_status`, then
`heartbox_review_status` with `{session_id,review_id}`. For complete bytes use
`heartbox_review_content` or `heartbox_review_file` with
`{session_id,review_id,path,side:"before"|"after",offset,limit}`. Follow
`next_offset` and verify the final SHA256. Historical review reads survive guest
deletion and do not grant permission to publish.

## Export locally and undo an export

Export the portable `hearth-heartbox-review-v1` JSON package, or one exact selected
file image. A selected path defaults to its after-image; use `--side before` for
the seed image. A side without a path is refused. Output directories must already exist:

```bash
hearth heartbox export SESSION REVIEW --output /new/path/review.json --id EXPORT
hearth heartbox export SESSION REVIEW --path src/app.py --output /new/path/app.py --id EXPORT_FILE
hearth heartbox undo-export EXPORT_FILE
```

Exports verify chunk identity and the final SHA256 before writing. By default an
existing destination is refused. `--replace` explicitly permits replacing a
regular local file up to 2 MiB after saving its bytes and mode. Symlink and
directory outputs are refused. Package outputs are private (0600); individual
file exports preserve the reviewed executable bit. Export only writes the named
file; it does not apply a package to a repository or publish a commit.

Before-images and receipts are private, durable files under
`$XDG_STATE_HOME/hearth/heartbox-exports`, defaulting to
`~/.local/state/hearth/heartbox-exports`. Keep this directory outside a Git
checkout and retain it for undo. Receipts can contain the original destination's
content. Use the same export ID and arguments after an interrupted export; the
journal recovers completed writes without downloading again. Reusing an ID with
different arguments is refused. After undo, that same ID remains undone; a new
export needs a new ID. The output uses an atomic individual-file replacement;
its receipt records whether export or undo completed.

`undo-export` restores the saved before-image, or removes a file that this export
created, only while the destination's bytes **and mode** still match the exported
postimage. A later edit makes undo fail and leaves that edit intact. It uses the
local receipt and needs no server connection. Retain the printed export ID and
receipt path when an operation reports an I/O failure.

MCP `heartbox_export` accepts
`{session_id,review_id,id,output,replace?:false,path?,side?:"after"}`; `path`
selects one image, defaulting to `after`. Use `side:"before"` for its seed image;
`side` without `path` is refused. `heartbox_undo_export` accepts `{id}`. These
local output, replacement and export-ID fields never reach HTTP. They refer to
the MCP subprocess's computer, which may differ from the editor's computer.

## Verify and publish to a canonical project

An operator must configure a project with its canonical machine, repository,
target branch and verification command. The signed-in person must still have
editor/owner access to that canonical machine at execution time:

```bash
hearth heartbox import SESSION REVIEW --project canonical --id PUBLICATION
hearth heartbox publication SESSION PUBLICATION
hearth heartbox cancel-publication SESSION PUBLICATION
hearth heartbox reconcile SESSION PUBLICATION
hearth heartbox undo SESSION PUBLICATION --id REVERSE
```

`import` targets that configured project and runs verification in an isolated
candidate before publication. It does not accept a local repository path or a
caller-provided verification command. An unchanged proposal cannot import.
Publication outcomes and check evidence remain available by ID. The waiting CLI
returns nonzero for rejected checks, conflicts, cancellation, a definitely
unpublished result or uncertainty, after printing the retained JSON record.
A local wait timeout leaves server work owned and does not replay it.

`undo` proposes a reverse commit and runs the same merge, verification and
publication pipeline against the latest target. It does not reset or rewrite
the branch. Unrelated later commits survive; overlapping changes may conflict.
Cancellation is a request: inspect the retained outcome, since a commit already
published cannot be cancelled retroactively. For an uncertain publication,
`reconcile` observes recorded evidence; it never reruns checks or publication.
A moved target can remain uncertain. Keep the original stable IDs.

MCP `heartbox_import` requires `{session_id,review_id,id,project}`;
`heartbox_undo` requires `{session_id,publication_id,id}`. They return accepted
records promptly. Poll `heartbox_publication_status` with
`{session_id,publication_id}`; use the same fields for
`heartbox_publication_cancel` and `heartbox_publication_reconcile`. An uncertain
status is evidence to inspect, not success. All new tools use the same login and
project-local client configuration shown above; no extra credential belongs in
assistant configuration.
