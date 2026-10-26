# Selected Heartbox files and verified publication

Phase 2 adds immutable selected-file review, exact local exports with undo, and
canonical import/reversal through the existing verified publication engine.
It extends the [standalone tools](heartbox-tools.md); no fleet or coordinator
conversation is required. [CLI and MCP setup](heartbox-tools-clients.md) covers
Codex, Claude Code and Cursor.

## Review a selection

```bash
hearth heartbox review SESSION --id REVIEW \
  --path src/app.py --path data/result.bin --path old-name.txt --path new-name.txt
hearth heartbox review SESSION --review REVIEW
```

IDs above are UUIDs. Omitting `--id` generates and prints one before dispatch.
The command waits for its retained operation; a client timeout does not replay
capture. MCP returns the accepted operation promptly; poll `heartbox_status`
then use `heartbox_review_status`.

Selection is explicit: 1–64 exact repository-relative files, with no directories,
globs, duplicates, `.git`, symlinks or submodules. A rename is a selected deletion
and selected addition: include both names. A path present only in the admitted
seed is a deletion; a path present only in the workspace is an addition.
Executable modes are recorded. UTF-8 without NUL is shown as text; other bytes
are binary. Text previews are bounded to 16 KiB per file and identify truncation;
download the exact bytes when the preview is insufficient.

The before-image is from the session's immutable seed, even if a sandbox command
changed its HEAD. The after-image is captured from the workspace. Capture stages
those exact bytes using a private Git index and object store. It does not change
the sandbox's HEAD, index, config, hooks or unselected files. No repository filter
or hook runs as part of review.

Each image is at most 1 MiB. The complete portable JSON package, including both
images, metadata and incremental Git bundle, is at most 2 MiB. A selection that
exceeds a bound is refused without a partial review. Split a larger selection
into separately reviewed operations. A wholly unchanged selection can be
inspected/exported but cannot create an import.

The immutable manifest binds session, command/review, generation, seed and
proposal commit, selected paths, presence/deletion, sizes, modes and content
hashes. The package has its own SHA-256. PostgreSQL retains complete bytes outside
the worker; review and export remain available after the worker is deleted.

## Export and undo an export

```bash
# A portable package; no path means the complete selected review.
hearth heartbox export SESSION REVIEW --id EXPORT --output /new/path/review.json

# Exact binary/text bytes for one selected after-image.
hearth heartbox export SESSION REVIEW --id EXPORT --path data/result.bin \
  --output /new/path/result.bin

# Explicit replacement saves the existing local file before writing.
hearth heartbox export SESSION REVIEW --id EXPORT --path src/app.py \
  --output /chosen/local/app.py --replace
hearth heartbox undo-export EXPORT
```

Use a fresh UUID for each intended export. `--side before` retrieves an earlier
image, including a deleted file. An absent image is reported as absent; export
does not silently create an empty replacement.

Default export refuses an existing destination. `--replace` is explicit and
supports regular local files up to 2 MiB. The client verifies chunk lengths,
identity, offsets and complete SHA-256 before writing. It saves its intent and
before-image in a private export journal outside the checkout, under
`$XDG_STATE_HOME/hearth/heartbox-exports` or the user's local-state directory.
Keep that journal to retain undo and retry history.

The same export ID with the same request returns/resumes that receipt; a changed
identity is refused. Undo restores its saved local before-image, or removes a
newly exported file, only while the destination still matches the exported
post-image in bytes and mode. Later edits, mode changes and symlinks cause a
conflict and remain untouched. Export/undo is an individual-file operation, not
a transaction over a repository or an advancement of a Hearth canonical branch.

MCP local export and undo execute in the stdio client's filesystem. Their local
destination never reaches the HTTP server. There is no unchecked local-repository
`import` command: canonical import below requires configured verification.

## Configure canonical publication

An operator may add projects beneath the existing optional `[heartbox]` section:

```toml
[[heartbox.projects]]
name = "application"
machine = "00000000-0000-0000-0000-000000000001"
repository = "/home/person/application"
target_ref = "refs/heads/main"
artifact_root = "/home/person/.local/state/hearth-publication/application"

[heartbox.projects.verification]
script = "python3 -m unittest"
timeout_secs = 300
```

Use a real enrolled, non-disposable canonical machine in the initiating person's
team. The person must currently have editor/owner access and the admitted Unix
identity. Historical review access does not restore canonical execution rights.
The repository must contain the review's seed commit and target its configured
checked-out branch. Artifact storage must be outside the source checkout and
outside the disposable worker.

The operator fixes repository, branch and verification; clients cannot supply a
host path, alternative script or a `verified=true` claim. Checks execute in an
isolated candidate as the initiating unprivileged person. They must pass and
leave its tracked source/index consistent with the sealed candidate. Prepare
dependencies in the canonical environment; this feature does not grant network
access or install packages. An empty project list leaves canonical import disabled
while review and export continue to work.

Migration 0062 adds review/publication history and extends command kinds. Run the
normal owner-role migration procedure before serving matching binaries. Existing
Fleet proposals retain their serialized numeric task identity. Standalone
proposals explicitly have no task; no synthetic task, thread or Fleet row is
created.

## Import and reverse a publication

```bash
hearth heartbox import SESSION REVIEW --project application --id PUBLICATION
hearth heartbox publication SESSION PUBLICATION
hearth heartbox undo SESSION PUBLICATION --id REVERSE
hearth heartbox cancel-publication SESSION PUBLICATION
hearth heartbox reconcile SESSION PUBLICATION
```

Import validates the retained preview against the actual Git bundle before
building a candidate. The bundle cannot add an unselected path or publish bytes
different from the reviewed images. It merges the selection onto the current
canonical target; unrelated committed changes remain in that candidate. Conflicts
leave the canonical source unchanged. Tracked dirty canonical work is refused,
and untracked collisions are not overwritten.

The existing integrator receives a durable checksummed bundle, checks scope and
ancestry, prepares an isolated candidate, runs configured verification, seals its
proof and serializes fast-forward publication. Standalone and Fleet admission
share the same PostgreSQL target lock and durable busy records; the filesystem
publication lock protects the actual repository. No database transaction spans
the remote checks or publication. Success is recorded only after an independent
target observation.

Undo is a new publication, not a reset: it builds the inverse of the original
published commit's change against its first parent, merges onto the latest
target, runs current configured checks and publishes a new commit. The original
publication, its receipt and all later history remain. Later unrelated commits
survive; overlapping incompatible changes produce a conflict. The canonical
target identity must still match the original project; removing that project
prevents new undo effects. An exact already-admitted ID retains its original
binding and verification snapshot.

The source worker can already be deleted when import or undo runs. Immutable
review/package bytes and final observed receipts remain in PostgreSQL. Bundles,
candidates, check logs, artifact receipts and publication intents also reside in
canonical-machine artifact storage.

## Completion and uncertain outcomes

Publication states are `queued`, `preparing`, `verified`, `reconciling`,
`uncertain`, `published`, `not_published`, `rejected`, `conflict` and `cancelled`.
Use the returned UUID with status after disconnecting. CLI waiting succeeds only
for `published`; a refusal, failed check, timeout or unresolved outcome is not
reported as successful import. A queued cancellation is terminal without host
effects. Cancellation after dispatch is joined or remains explicitly uncertain.

Expected pre-intent refusals, such as dirty tracked canonical work, become
conflicts. A lost/ambiguous publication response stays uncertain and keeps the
target reserved. Reconcile validates retained artifact/candidate/verification
records and independently observes the target; it never reruns verification or
publication. A proven commit becomes `published`; a proven untouched parent can
become `not_published`. Moved targets or missing/inconsistent proof require
operator inspection. Do not clear uncertainty by submitting another ID, resetting
the branch or editing state rows. Recovery without enough retained proof remains
an operator task.

Each remote effect rechecks person, team, machine grant, operation phase,
cancellation and deadline. An old effect cannot regain publication authority when
another instance claims observation. Runtime-owned tasks survive a client
disconnect and are cancelled/joined during shutdown.

## HTTP and MCP

Routes beneath `/api/v1/heartboxes/{session}` use existing bearer or browser
Origin/CSRF authentication:

| Route | Meaning |
| --- | --- |
| `POST /reviews` `{id,paths}` | Start a selected review command |
| `GET /reviews/{review}` | Immutable metadata and bounded diff previews |
| `GET /reviews/{review}/content?offset&limit` | Portable package chunks |
| `GET /reviews/{review}/file?path&side&offset&limit` | Exact selected-image chunks |
| `POST /reviews/{review}/import` `{id,project}` | Admit verified canonical import |
| `GET /publications/{id}` | Retained publication state/proof/receipt |
| `POST /publications/{id}/undo` `{id}` | Admit a verified reverse publication |
| `POST /publications/{id}/cancel` | Cancel that operation |
| `POST /publications/{id}/reconcile` | Observe an uncertain publication |

Chunks remain base64 and bounded to 1 MiB, with offsets, total bytes and SHA-256.
Only the initiating owner reads review/publication evidence. New canonical effects
require current canonical authority even if worker ownership remains historical.

MCP adds `heartbox_review`, `heartbox_review_status`, `heartbox_review_content`,
`heartbox_review_file`, `heartbox_import`, `heartbox_undo`,
`heartbox_publication_status`, `heartbox_publication_cancel`,
`heartbox_publication_reconcile`, plus client-local `heartbox_export` and
`heartbox_undo_export`. Remote effects return accepted records; follow status
instead of interpreting acceptance as completed publication.

This source delivery and its software fixtures do not establish native VM,
physical-host or actual external-assistant qualification. See the separate phase
2 [verification receipt](../verification/heartbox-selected-files-2026-10-25/README.md)
for executed checks and remaining gates. No serving
installation is changed automatically.
