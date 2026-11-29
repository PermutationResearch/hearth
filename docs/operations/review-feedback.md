# Workspace review feedback

Review feedback is a projection of `review.comment` and `review.resolved` thread
journal events. It never changes task status, creates a run, or sends a message.

The review source is a `changes.snapshot` event identified by its thread sequence.
The server hashes canonical `serde_json::to_vec(payload)` bytes of the currently
visible JSON payload with SHA256 (lowercase hexadecimal, no prefix). The database's
original `payload_sha256` is deliberately not used: authorized historical redaction
can change the visible payload while retaining the original journal chain.

A comment supplies a UUID, source sequence/hash, path, before/after side, inclusive
line range, exact quote, body, and optional task ID. Quotes join captured line
contents with newline characters without a final delimiter. Up to 100 lines and
16,000 quote bytes can be selected. Bodies contain 1–1,000 characters. A task must
belong to the same machine and team. Identical retries return the stored comment;
reuse of an ID with a changed payload or author conflicts. Current editor access
is required for every write, including retries. Only its author or the thread
starter, with current editor access, may resolve or reopen a comment.

The independent unified-diff parser accepts ordinary complete Git hunks, including
additions, deletions and context. Coordinates absent from captured text, partial
hunks, binary content, combined diffs and quoted paths are unplaceable. It never
reads the working tree or guesses a replacement coordinate. A complete earlier
file can remain placeable when a captured diff was truncated later.

`GET /api/v1/threads/{id}/review?source_seq=N` returns the selected visible source,
latest source sequence, and at most 100 recent comments, with `truncated` indicating
older comments were omitted. `placed` means the source is still latest and the
anchor validates. `stale` means the unchanged source remains visible but a later
snapshot exists, even if that later snapshot has identical bytes. `unavailable`
means the source is missing, redacted, or invalid; its anchor and body are null,
preventing an old quote or path from being served. Review reads require thread
viewer access. Task detail shows at most 100 recent links, each labeled with its
window, limit and truncation flag; unavailable paths are null.

`POST .../review/comments` stores a comment. `POST
.../review/comments/{comment}/resolve` accepts `{ "resolved": true }` (or false).
`POST .../review/context` accepts `{ "ids": ["UUID"] }` and returns unsent draft
text plus structured comments, including each source hash and quote. It accepts
1–20 distinct open, placed comments and at most 64,000 draft bytes; unavailable,
resolved or stale selections conflict. The endpoint writes no journal event and
launches nothing. The workbench appends the text to its existing controlled
composer. The person reviews the draft and uses normal Send explicitly.

Withholding applies to review reads, drafts and task-link projections. Manually
redacting only a `changes.snapshot` does not erase independently authored
`review.comment` or `user.message` copies in raw thread history. Full historical
redaction scans handle independent copies across the journal. Resolving a comment
does not remove journal data, and review feedback does not introduce a cascading
redaction authority over human-authored feedback.

The focused test target is `cargo test -p hearth-control --test it_tools workspace_reviews::`.
Its HTTP fixtures need `HEARTH_TEST_DATABASE_URL` pointing to a disposable test
Postgres with the existing `hearth_app` role. Fixtures bootstrap and migrate as the
owner, then explicitly serve through `db::pool_as(..., Some("hearth_app"))` and
assert the actual database user. Do not globally downscope the bootstrap pool.
