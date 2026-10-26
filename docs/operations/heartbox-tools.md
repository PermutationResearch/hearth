# Standalone Heartbox tools

Standalone Heartboxes let a signed-in person create a clean native sandbox,
execute commands, inspect files, collect results and destroy the exact resource
without creating a fleet or an agent conversation. The REST API, `hearth heartbox`
CLI and stdio MCP adapter use the same durable sessions and operations.

Selected-file review, local export/undo and canonical verified import/reversal
are documented in [selected files](heartbox-selected-files.md).

## Enable on a qualified installation

Deploy matching Control/Host/CLI source and apply the normal owner-role migration
procedure before enabling the tools. Migration **0061 (`heartbox_sessions`)** is
forward-only and preserves existing fleet history. The runtime serving role gets
its normal grants; immutable ownership, terminal command evidence, seeds,
artifacts and append-only events remain protected by database guards.

Add an optional independent section to `control.toml`:

```toml
[heartbox]
image = "heartbox-worker"
vcpus = 1
mem_mib = 512
# disk_gib = 8
# region = "local"
max_sessions = 4
max_timeout_secs = 600
```

`max_sessions` is per initiating person; existing team/host placement and quota
rules still apply. Resources and the timeout ceiling are captured at admission.
The image must be operator-prepared and credential-free, with Bash, Python 3,
Git and the project's dependencies. Host prerequisites, person admission,
jailer, network policy and the authenticated SSH/vsock path are those of
[native Heartbox](heartbox.md). Omitting `[heartbox]` disables standalone tools;
`[fleet]` and fleet project mappings are not required.

Use a suitable test installation before rollout. The implementation's local
software/guest-script fixtures do not establish Firecracker qualification on a
new host. This work does not automatically upgrade or reconfigure a serving
installation.

## CLI journey

Use the existing `hearth login --server URL` first. Commands use that person's
protected CLI session; they do not install another credential system.

```bash
hearth heartbox create my-team --repo /absolute/path/to/project --json
hearth heartbox exec SESSION_UUID --json -- bash --noprofile --norc -c 'python3 -m unittest'
hearth heartbox write SESSION_UUID src/example.py --file /absolute/path/to/new-example.py --json
hearth heartbox read SESSION_UUID src/example.py --json
hearth heartbox diff SESSION_UUID --json
hearth heartbox collect SESSION_UUID --json
hearth heartbox artifact SESSION_UUID ARTIFACT_UUID --output /absolute/path/to/results.tar.gz
hearth heartbox destroy SESSION_UUID --json
```

Create exports only the complete history reachable from the current committed
HEAD, using temporary Git metadata. It leaves the repository's branch, index,
working files and configuration alone. Uncommitted/untracked files are not
imported. Committed content is copied as selected by the person; this is not a
secret scanner. Guest Git configuration starts clean, and local credential
helpers, shell startup files and provider keys are not transferred as ambient
configuration. Submodule repositories and Git LFS objects are not fetched; use a
prepared self-contained seed for those projects.

Create and operation IDs are printed before waiting. `--id UUID` supplies a
stable request ID; retain it when a response is lost. Exact repeats return the
existing record, while changed payloads or another owner are refused. The CLI
does not resubmit an uncertain command. `--wait-secs` bounds client waiting;
it does not cancel server-owned work when the CLI disconnects. An explicit
`--timeout N` must fit the admitted ceiling; omission uses the server's configured
default. Guest nonzero exits and uncertain completion produce a nonzero CLI exit
with the actual result fields retained.

```bash
hearth heartbox status SESSION_UUID --json
hearth heartbox status SESSION_UUID --command OPERATION_UUID --json
hearth heartbox cancel SESSION_UUID OPERATION_UUID --json
hearth heartbox output SESSION_UUID OPERATION_UUID --stream stdout --offset 0 --limit 65536 --json
hearth heartbox list --json
```

Cancellation is a durable request. Poll the command to observe completion;
transport cleanup is awaited by its owner. Process-group cleanup evidence does
not prove that a command left no escaped descendants. Uncertain operations are
never automatically replayed. Their retained disk requires operator diagnosis;
managed guest commands remain fenced. Historical output and explicit disposal
remain available.

## Files, output and collection

File operations use repository-relative paths within the fixed admitted-person
workspace and refuse `.git`, escapes and symlink aliases to protected metadata.
Read/write supports at most 1 MiB per file. Read's command stdout is JSON
containing `content_base64`; byte output and previews are base64 to preserve
binary/non-UTF8 data exactly.

Each command captures up to 4 MiB of stdout and stderr separately. Status includes
16 KiB previews, captured byte counts and explicit dropped-byte/truncation
evidence. Output chunks retrieve the retained capture; discarded excess is not
claimed recoverable. Timeout/cancellation, numeric exit, process-group start and
cleanup confirmation are separate fields. A nonzero application exit is not
converted into a successful result or a generic connection failure.

Collection captures the current workspace outside `.git` as a gzip tar archive,
with file sizes and SHA-256 hashes. It refuses symlink/special files and excessive
input; phase 1 limits are 64 MiB total source bytes, 2,000 files, a 2 MiB compressed
archive and 64 KiB manifest. These are explicit prototype/product bounds, not
automatic partial exports. No canonical repository is written or published.
Archive bytes and the manifest persist in PostgreSQL outside the disposable
machine. Download verifies the complete archive digest and refuses to overwrite
an existing local file. Evidence and downloads remain available after deletion.

Any exec or file write advances the session's mutation generation. Ordinary
destroy requires a collection for the current generation. To deliberately
discard uncollected changes, the initiating person can request:

```bash
hearth heartbox destroy SESSION_UUID --discard-uncollected-changes --json
```

That stores an explicit disposal receipt; it is never reported as a successful
collection. Destroy first fences new work and requests cancellation, joins owned
transports, observes the exact machine stopped, deletes it and observes absence.
Lost replies and partial resources remain pending with a recorded error. Cleanup
does not infer absence from a transport failure or delete by a name prefix.

## Authorization and recovery

Sessions bind an immutable initiating person, team, image/resources, seed digest,
native UUID and epoch. Only that person uses these standalone endpoints. New work
requires current team membership and editor/owner access to the created machine.
Membership or machine-access loss cancels in-flight managed execution. Historical
ownership permits reading evidence, cancellation and scoped cleanup, including
after revocation; it never restores new guest access.

There is one active operation per session. The persisted queued-to-running claim
is taken once; a dropped client request cannot cause a second dispatch. After a
Control crash, expired operations become explicitly uncertain and are not run
again. A reservation interrupted before its initialization intent may admit that
intent once because no native effect was authorized yet. Late completion evidence
is retained without rewriting an already uncertain result.

Ordinary machine start/tunnel/delete routes honor standalone lifecycle gates, as
they already do for managed fleet resources. A deadline expiring is not proof of
remote stop; destruction still requires native observation. Stop and delete are
scoped to the recorded exact resource. Existing fleet resources cannot be
reinterpreted as standalone sessions.

## HTTP contract

All routes require the existing Hearth session. CLI bearer authentication and
browser Origin/CSRF rules are inherited from the main router. JSON is bounded and
unknown request fields are rejected. No request accepts a caller-supplied user ID.

| Method/path under `/api/v1/heartboxes` | Request / result |
| --- | --- |
| `POST /` | `{id,team,seed_head,bundle_base64}` → 202 session |
| `GET /`, `GET /{id}` | Own session list/status |
| `POST /{id}/exec` | `{id,argv,timeout_secs?}` → 202 command |
| `POST /{id}/read` | `{id,path}` → 202 command |
| `POST /{id}/write` | `{id,path,content_base64}` → 202 command |
| `POST /{id}/diff`, `POST /{id}/collect` | `{id}` → 202 command |
| `GET /{id}/commands/{operation}` | Retained command status/result |
| `POST /{id}/commands/{operation}/cancel` | Persistent cancellation request |
| `GET /{id}/commands/{operation}/output` | `stream`, `offset`, `limit` → base64 capture chunk |
| `GET /{id}/artifacts/{artifact}/content` | `offset`, `limit` → base64 archive chunk and digest |
| `POST /{id}/destroy` | `{discard_uncollected_changes?:false}` → 202 session |

Chunk requests are limited to 1 MiB; offsets and total bytes are explicit. The
POST create seed is limited to 64 MiB decoded. Status contains the active
operation and recorded cleanup/error state; polling is the awaitable completion
seam. IDs are identities, not bearer capabilities: authorization is checked on
every request.

## Codex, Claude Code and Cursor

Run `hearth heartbox mcp` as a stdio MCP server. It uses compact JSONL and the same
authenticated REST API; effect tools return operation IDs promptly, followed by
status polling. Initialize/notifications/discovery never execute guest effects.
It does not serve the existing paid-tool MCP endpoint or spawn a coordinator.

See [client setup and examples](heartbox-tools-clients.md). Configuration examples
are project-local and contain no copied credentials. This implementation does not
modify an assistant's configuration automatically.

Network grants, dev-server ports, warm pools, memory snapshots, credential proxying
belong to later phases. Canonical selected-file import/reversal follows the
separate verified publication contract linked above. The current host-enforced
restricted network and prepared dependency image are preserved.
