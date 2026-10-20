# Language-server tools: lsp_find and lsp_rename (2026-10-20)

**The rule.** A thin, structured LSP client the agent calls the way it
calls `rg`: stable output, no silent failure, and a red proof that a rename
either fully succeeds or cleanly rolls back. It is subject to the same
per-person account, short-lived certificate and "uncertain = never re-run"
rules as any tool.

## What was built

- **Two tools.**
  - `lsp_find` (`kind`: `definition` or `references`; changes nothing).
  - `lsp_rename` (changes files, so it waits for approval in `ask` mode).
  - Both take `path`, `line` (from 1) and `symbol`, the text as it appears
    on that line. Models are poor at columns.
- **The server is configured, not chosen.** `[tools.lsp]` in `control.toml`
  maps extensions to commands, with defaults for rs, py, go, ts/js and
  c/c++. The model never names a command.
- **One server, one call.**
  - A small helper (`src/tools/lsp_helper.py`, sent on stdin to
    `python3 -`; nothing installed) starts the server in the thread's
    working directory, as the person, over stdio.
  - It negotiates `utf-8` or `utf-16` positions, makes one request, shuts
    the server down and prints one JSON line.
  - No port is opened. The call's process group is killed on timeout
    (180 s) or cancel, like any machine tool. An interrupted call is
    uncertain and never re-run.
- **Output.** `path:line:column  text`, sorted. Columns count characters,
  whatever encoding the server uses.
- **Rename, all or nothing.**
  - **Plan first.** Every file the server names is read again, and must
    still hash to what the server read; otherwise nothing is written. The
    edits are checked for bounds, overlap and character boundaries.
  - **Write.** Each file goes through the hash-pinned write path, and each
    write's before and after hashes are journaled as `tool.result.changes`.
  - **Roll back.** If a write fails, the files already written are restored,
    newest first. Each is restored only if it still holds the rename's
    bytes, even if the call was cancelled. Anything left unrestored makes
    the call uncertain.
- **Journal field renamed.** The single `change` became the list `changes`
  (see edit-hashes); the drift check reads it.

## Results (aarch64 `fcnest`, real sshd)

`tests/lsp_tools.rs`, 5/5, against `fixtures/fake_lsp.py`: real LSP
framing, UTF-16 positions, and an emoji and an accented letter in the
files.

| Test | Shows |
|---|---|
| `find_reports_definitions_and_references_in_characters` | definition `lib.txt:2:5`. References are sorted, and the columns are characters (`main.txt:1:15` after an emoji that is 2 UTF-16 units and 4 bytes). |
| `a_rename_changes_every_file_and_records_each` | three files renamed, each with its before and after hash |
| `a_rename_that_fails_partway_restores_every_file` | the third file's directory takes no writes. The first two are restored, every file is as it was, nothing is recorded, and the call is not uncertain. |
| `a_rename_over_a_file_changed_meanwhile_changes_nothing` | the server changes a file after the helper read it. "main.txt changed since the language server read it"; no file written. |
| `a_missing_server_or_a_bad_place_is_said_plainly` | an uninstalled server, a symbol not on the line, an unconfigured extension: each a clear error |

The whole `hearth-control` suite passes: 368 passed, 0 failed, 4 ignored.
Clippy (`-D warnings`) and fmt are clean.

### Red proofs (`mutants.py`, results in `mutants.json`)

| Mutant | Red at |
|---|---|
| no rollback | "a failed rename must leave every file as it was" |
| no hash precheck | the changed-meanwhile test |
| positions counted in bytes, not UTF-16 | the find test's columns |

## Not covered

- **No real language server ran.** rust-analyzer is only a rustup stub in
  fcnest, and installing it or any other server is a download not
  approved. Servers that index on start (rust-analyzer) may need several
  calls within the 180 s limit; content-modified answers are retried.
- **The rollback has a window.** Between the first write and the rollback,
  other readers can see a partly renamed tree. The renames are not one
  atomic step across files.
- **What the helper needs.** It requires `python3` on the machine, and says
  so when it is missing.
- **Server file operations.** A rename that needs file create, rename or
  delete operations is refused, not applied.
- **No thread-level test** at the time. Added later the same day:
  `tests/thread_code_tools.rs` runs a rename through the thread runner,
  with approval in `ask` mode and the drift check before verify
  ([command-writes](../command-writes-2026-10-20/README.md)).
