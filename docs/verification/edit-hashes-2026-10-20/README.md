# Edits journaled with their hashes (2026-10-20)

**Asked for:** record each edit's path and its SHA-256 before and after in
its `tool.result`, as a small addition to the thread loop, with a red proof.

**Already in place.** `edit_file` refused a write if the file's SHA-256
changed since it was read (A03, under a directory lock). Nothing was
recorded: the result said only "edited {path}".

## What changed

- **`tools::write_raw`**, under the same lock:
  - **Before:** it reads the file's hash before writing, or `-` when the
    file does not exist. The staleness check now reuses that value instead
    of hashing a second time.
  - **After:** once the file is renamed into place it reads the hash again.
    The machine reports both on stdout (`hearth-change <before> <after>`).
  - **Check:** the after-hash must equal the SHA-256 of the bytes Hearth
    sent. If it doesn't, the call fails, saying something else changed the
    file, and still records what the machine saw.
- **`Outcome::changes`** is a list of `FileChange { path, before_sha256,
  after_sha256 }`. It was first a boxed single `change`, kept small for
  clippy's `result_large_err`. It is set by `edit_file`, `write_file` and
  `lsp_rename`; `before_sha256` is `None` for a new file.
- **`tool.result`** gains `"changes": [{"path", "before_sha256",
  "after_sha256"}]` when a call wrote files. It started as a single
  `change`; it became a list for `lsp_rename`, which writes several files.
  What the model sees is unchanged.

## Results (aarch64 `fcnest`, real sshd, real certificates)

| Test | Shows | Result |
|---|---|---|
| `file_edits::writes_and_edits_record_the_file_before_and_after` | edit (before and after match the bytes), new file (no before), overwrite (before is the replaced content), refused edit (no change); the after-hash equals the file on disk | ok |
| `file_edits::concurrent_edits_never_silently_overwrite_each_other` | the staleness check still refuses racing edits, now that it reuses the before-hash | ok |
| `edit_records::an_edit_is_journaled_with_the_file_before_and_after` | through the thread runner, the journaled `tool.result` carries the change, and its after-hash is the file's | ok |

Whole-tree checks:

- `cargo test --workspace --no-fail-fast`: 962 passed, 0 failed, 31
  ignored.
- `hearth-control` with `HEARTH_TEST_DATABASE_ROLE=hearth_app`: 361 passed,
  0 failed, 4 ignored.
- `cargo clippy --workspace --all-targets -- -D warnings` and
  `cargo fmt --all -- --check`: clean. Clippy's `result_large_err` is why
  the change is boxed.

### Red proofs

`mutants.py`, `run_mutants.py`, results in `mutants.json`. They were run
again after the boxing; each went red at its target.

| Mutant | Red at |
|---|---|
| the change is not journaled | "the journal must say what the edit did" |
| the machine reports the before-hash as the after-hash | the edit fails its after-check and the tool-level test fails |
| the staleness check is dropped | the concurrent-edit test (several editors win) |

## Not covered

- **The mismatch path itself.** A file changing between the rename and its
  hash, outside the lock, has no test of its own. The second mutant shows
  the after-check fires when the reported hash is wrong.
- **Other writers.** `bash` and other tools still record no file hashes.
  Only `edit_file` and `write_file` do.
- **Using the hashes.** No later step checks a tree against them yet: no
  replay, no drift check before a verify. They are now in the journal for
  that.
