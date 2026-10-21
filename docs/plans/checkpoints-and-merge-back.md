# Checkpoints and merge-back

**Status:** proposed 2026-10-21. Nothing is built: no code, migration or test
exists yet.

**Why.** Two gaps in how a thread's file work is recorded and reused.

1. **A `bash` call's record misses things.** `tools::command_changes` lists
   files newer than a marker and hashes at most 200 of them. The
   [command-writes evidence](../verification/command-writes-2026-10-20/README.md)
   names what it misses:
   - deletions;
   - files whose times were set back (`cp -p`, `tar x`, `touch -d`);
   - files outside the working directory;
   - files changed by `debug`.

   Nothing records the tree as a whole, so no thread can go back to the
   files as they were at a given call.
2. **Nothing merges a subagent's branch back.** A subagent with
   `worktree: true` works on `hearth/agent-<key>` (`threads/agents.rs`,
   `WORKTREE`).
   - The parent reads `agent_result`, which is text.
   - People read the branch diff in `changes.snapshot`
     (`threads/changes.rs`).
   - Merging is left to a person at a terminal.

**Where the ideas come from.** LayerFS
(https://github.com/Ephemeral-AI-Lab/layerfs, v1.0.0, `5fb68ddc1`) does
three things worth copying:
- it makes a commit for each write call;
- it rewinds by forking from an older commit, never by resetting;
- a merge with conflicts publishes nothing.

Hearth takes those rules, not the code:
- LayerFS needs Docker, FUSE and root inside the guest.
- Its only working store mode can lose data in a VM crash.
- Its FUSE `fsync` reports success without writing to stable storage.

Git is already in the guest image (`images/nixos/guest.nix:126`) and does the
same work as the person.

## Checked before planning

Scratch repositories on the Mac, with git 2.39.5, no global config, and
nothing from Hearth:

| Check | Result |
|---|---|
| A checkpoint taken through a temporary index, with `GIT_OBJECT_DIRECTORY` set to a separate bare store and the repository's objects as an alternate | The repository's `.git` was byte-identical afterwards: same files, same refs. The store held 7 objects. |
| What a checkpoint pair saw after a same-size edit back-dated with `touch -t 2001…`, a deletion, a new untracked file and output under an ignored `target/` | `M a.txt`, `D gone.txt`, `A src/new.rs`; `target/` left out |
| `commit.gpgSign=true` with `gpg.program=/bin/false` | `commit-tree --no-gpg-sign` still worked |
| `git merge-tree --write-tree -z` on two branches with content, add/add, binary and modify/delete conflicts | Exit 1. Each conflict carried a stable type string: `CONFLICT (contents)`, `CONFLICT (binary)`, `CONFLICT (modify/delete)`. Add/add came out as `CONFLICT (contents)` with no stage-1 entry. HEAD, index and working tree were unchanged, but unreferenced objects were written into `.git/objects`. |
| The same edit made on both branches | Merged with no conflict |
| A mode change on one side and a content change on the other | Merged with no conflict |

**Not checked:**
- **Guest git.** I did not check the version in the guest image
  (nixos-26.05).
- **fcnest git.** I did not check the version on fcnest (Ubuntu 24.04);
  `limactl shell` was refused while another session held the VM.
- **Unusual repositories:** split-index repositories, git-lfs, and
  submodules.
- **Cost on large repositories:** anything with more than a few files.

## Part A. A checkpoint around every call that changes files

### The checkpoint store

- **One bare store per person and repository**, at
  `$HOME/.hearth/checkpoints/<key>.git`.
  - `<key>` is the first 24 hex of the SHA-256 of the repository's common git
    directory, so all of a person's worktrees of one repository share a
    store.
  - The root is configurable, like `worktree_root`.
- **Unchanged files cost nothing.** `objects/info/alternates` names the
  repository's object directory, so unchanged files are borrowed, not
  copied. Only new file contents land in the store.
- **Refs:**
  - `refs/hearth/checkpoints/<thread>/<reply_seq>-<position>` names the
    commit after a call;
  - `refs/hearth/threads/<thread>` names the thread's latest checkpoint.
- **The chain.** For a thread's call N:
  - its *before* commit has the thread's previous *after* commit as its
    parent;
  - its *after* commit has the *before* commit as its parent.

  `git log refs/hearth/threads/<thread>` is the thread's file history.
  Repository commits are never parents: the repository's HEAD at the time
  goes in the commit message and the journal. Rewriting the repository's
  history therefore never breaks the chain.
- **The person's repository is never written.**
  - The index is a temporary copy of the worktree's own
    (`git rev-parse --git-path index`).
  - New objects go to the store (`GIT_OBJECT_DIRECTORY`). The repository's
    objects are read as an alternate (`GIT_ALTERNATE_OBJECT_DIRECTORIES`).
  - Refs are written with `--git-dir=<store>`.
  - `commit-tree` runs with `--no-gpg-sign`, and with author and committer
    set to `Hearth checkpoint`.
  - There is one exception: with git-lfs installed, its clean filter stores
    large files in the repository's LFS cache, as `git add` would.
- **No new authority is needed.** The commands run as the thread's starter,
  in the call's own SSH connections: no daemon, no root and no new package.

The script, in the style of `WORKTREE`. `$STORE`, `$REF`, `$PARENT` and
`$LABEL` are set before it:

```sh
export GIT_OPTIONAL_LOCKS=0
top=$(git rev-parse --show-toplevel 2>/dev/null) || { echo 'hearth-checkpoint-none not in a git checkout'; exit 0; }
objects="$(git rev-parse --path-format=absolute --git-common-dir)/objects"
[ -d "$STORE" ] || git init -q --bare "$STORE"
printf '%s\n' "$objects" > "$STORE/objects/info/alternates"
idx=$(mktemp "${TMPDIR:-/tmp}/hearth-idx.XXXXXX")
trap 'rm -f "$idx" "$idx.lock"' EXIT
cp "$(git rev-parse --git-path index)" "$idx" 2>/dev/null || GIT_INDEX_FILE=$idx git read-tree HEAD
export GIT_INDEX_FILE="$idx" GIT_OBJECT_DIRECTORY="$STORE/objects" GIT_ALTERNATE_OBJECT_DIRECTORIES="$objects"
# untracked files over the cap are left out and listed (see Bounds)
git -C "$top" add -A -- . $too_large_excludes
tree=$(git -C "$top" write-tree)
commit=$(GIT_AUTHOR_NAME='Hearth checkpoint' GIT_AUTHOR_EMAIL=hearth@localhost \
         GIT_COMMITTER_NAME='Hearth checkpoint' GIT_COMMITTER_EMAIL=hearth@localhost \
         git commit-tree --no-gpg-sign ${PARENT:+-p "$PARENT"} -m "$LABEL head $(git -C "$top" rev-parse -q --verify HEAD)" "$tree")
git --git-dir="$STORE" update-ref "$REF" "$commit"
printf 'hearth-checkpoint %s %s %s\n' "$commit" "$tree" "$top"
```

### When checkpoints are taken

- **`bash`:**
  - *Before:* inside the command's own connection, ahead of the command,
    with a 30-second limit of its own (`timeout 30`), added to the call's
    limit.
  - *After:* in the connection that lists the call's files today, which
    replaces `command_changes` inside a git checkout.
  - The after checkpoint is taken even when the call timed out, as the
    listing is today. A cancelled call gets no after checkpoint; the next
    call's before checkpoint shows what it left.
- **`write_file`, `edit_file`, `lsp_rename`, `debug`:** the same pair.
  - The edit tools already record exact hashes, so piece A2 measures
    whether their before checkpoint is worth its cost.
  - `debug` gains a record for the first time.
- **The fallback.** If the working directory is not in a git checkout, git
  is missing, or a checkpoint fails or times out, the call falls back to
  today's marker listing. `changes_unlisted` says why.

### What the journal records

`tool.result` gains a `checkpoint` object. It holds ids and paths, never
file contents:

```json
"checkpoint": {
  "repo": "/home/alice/src/app",
  "store": "/home/alice/.hearth/checkpoints/3f…c1.git",
  "head": "<repository HEAD>",
  "before": "<commit>", "after": "<commit>", "tree": "<after tree>",
  "ref": "refs/hearth/checkpoints/<thread>/<reply_seq>-<position>",
  "changed_between": ["notes.md"]
}
```

- **`changes`** comes from `git diff-tree -r --no-renames <before> <after>`.
  It covers regular files across the whole repository, so files outside the
  working directory are included.
  - **Added or modified:** `after_sha256` is the SHA-256 of the blob in the
    after tree. For a modified file, `before_sha256` comes from the before
    tree.
  - **Deleted:** `after_sha256` is `null`, and `before_sha256` is known.
  - **Contents are hashed from the commit**, not the disk, so a write after
    the checkpoint cannot change the record.
  - `by_command` keeps its meaning.
- **`changed_between`** lists paths that differ between the thread's
  previous after tree and this before tree. Those are changes made between
  the thread's calls: by a person, another process, another thread, or a
  call that was cut short. They are listed, not attributed to this call,
  and they fail nothing.
- **Bounds:**
  - `changes` keeps its limit of 200 (`MAX_COMMAND_CHANGES`). The checkpoint
    still holds every file, and `changes_unlisted` says so.
  - Untracked files larger than `CHECKPOINT_FILE_BYTES` (16 MiB proposed,
    to be measured in A1) are left out of the checkpoint and named in
    `changes_unlisted`.
  - Tracked files are always included.
  - Ignored files are never included, as today.
- **`FileChange.after_sha256` becomes `Option<String>`.** The type changes
  in `tools.rs`. `tools/lsp.rs:290` and the edit tools always set `Some`.

### The drift check

`tree_before_check` (`threads/calls.rs`) changes in two ways:

- **A deletion is expected to stay deleted.** A `null` `after_sha256` is
  expected as `-`, which the check already prints for a missing file. Today
  the query's `row.get::<_, String>(1)` would fail on a `null`, so this
  change is required, not optional.
- **`verify.tree` gains `tree`.** That is the tree id of the working tree
  when the check ran, saved in the store as a checkpoint labelled `verify`.
  The proof then names the exact tree that was verified, and
  `git --git-dir=<store> checkout <tree>` reproduces it.

### Starting a subagent from a checkpoint (piece A3)

`spawn_agent` gains `from_checkpoint`: a call (`reply_seq-position`) of this
thread or of an ancestor. It requires `worktree: true`.

**How the worktree is made:**
1. `git worktree add -b hearth/agent-<key> <dir> <head>`, where `<head>` is
   the checkpoint's recorded repository HEAD.
2. The checkpoint's files are written in with the store as git directory,
   the new worktree as work tree, and a temporary index.
3. Paths that are in `<head>` but not in the checkpoint are removed.

**What the new worktree holds:** exactly the checkpoint's tree, as
uncommitted changes on top of `<head>`. The `machine_worktrees` row records
`base = <head>`, and the spawn's journal entry names the checkpoint.

**When it is refused:**
- **The checkpoint is incomplete.** If the repository has since rewritten
  history and pruned an object the checkpoint borrowed, the spawn is refused
  and the missing paths are named.
- **The checkpoint is outside the lineage.** A checkpoint from outside the
  thread's own lineage is refused.

This is rewind as LayerFS does it: a fork from an older point. Nothing is
reset in place.

### What a checkpoint does not cover

State these in the tool's documentation and the evidence README:

- ignored files, such as build output;
- files outside the repository;
- process state;
- symlinks and submodules: they are in the checkpoint but not listed in
  `changes`, which keeps to regular files as today.

**Writes by other processes during a call** are inside the call's window, so
they are recorded as the call's own. That is no worse than today's marker
listing.

## Part B. Merging a subagent's branch back

**This is a local merge only.** The Repos slice owns forges, pushing,
pull requests and diff review of a child's branch (`slice-threads.md:232`,
`:468`, `:610`). Part B merges a subagent's branch into its parent's local
branch on the same machine, and nothing leaves the machine.

### The `merge_agent` tool

| | |
|---|---|
| Class | `Inside`, `changes: true`, `Replay::Never`. In `ask` mode it waits for approval like any change. |
| Machine | Reached the way `spawn_agent` reaches it for its worktree (`Threads::reach`, `threads/calls.rs`), as the thread's starter |
| Parameters | `id` (a subagent's id or title), `resolve_in_child` (boolean, default `false`) |

**The steps:**

1. **Refused if any of these holds:**
   - the subagent is `running` or `waiting_approval`;
   - it has no worktree;
   - the worktree was removed;
   - the parent's checkout has a detached HEAD.
2. **The subagent's worktree must be clean.** Otherwise the call is refused
   with up to 50 `git status --porcelain` lines. Its work must be committed
   on its branch (see the open questions).
3. **Read the two heads.** `P` is the parent checkout's HEAD and `C` is the
   subagent branch's head. If `C` is already an ancestor of `P`, the answer
   is "already merged".
4. **Compute the merge without touching anything.** Run
   `git merge-tree --write-tree -z P C` in the parent's checkout.
   - **Exit 1 (conflicts).** Nothing in the parent's branch, index or working
     tree changes, and the result lists each conflict with its kind (below).
     `merge-tree` may leave unreferenced objects that `git gc` removes later.
   - **Exit 0 (clean).** The tree `T` is turned into a merge commit:
     `M = git commit-tree --no-gpg-sign -p P -p C -m "Merge subagent '<title>' (<branch>)" T`.
     It carries the person's git identity, or their Hearth name and email
     when git has none. Then `git merge --ff-only M` runs in the parent's
     checkout.
     - **Git itself refuses** if the parent's branch moved since step 3 (no
       longer a fast-forward), or if uncommitted local changes would be
       overwritten. Nothing changes, and the result carries git's reason.
     - **Local changes in other files are kept.**
   - **Any other exit** is an error, with stderr cut to 1,000 characters.
5. **The result records the merge.** `tool.result` gains:
   ```json
   "merge": {"child": "<id>", "branch": "...", "parent_head": "P", "child_head": "C",
             "result": "merged|conflicts|refused|already_merged",
             "commit": "M", "tree": "T", "conflicts": [{"path": "...", "kind": "..."}]}
   ```
   - It also carries `changes` for the regular files the merge changed in
     the parent's checkout (`diff-tree P M`), so the drift check covers
     them.
   - Part A takes its checkpoints around the call.

**Conflict kinds**, read from the `-z` messages and the stage numbers:

| Kind | Told by |
|---|---|
| `contents` | `CONFLICT (contents)` with a stage-1 (base) entry |
| `add/add` | `CONFLICT (contents)` with no stage-1 entry |
| `modify/delete` | `CONFLICT (modify/delete)` |
| `binary` | `CONFLICT (binary)` |
| `modes` | `CONFLICT (distinct modes)` |
| `file/directory` | `CONFLICT (file/directory)` |
| `other` | any other `CONFLICT (…)`, with git's type string kept |

**Equal changes never conflict.** Git already behaves this way, and LayerFS
states the same rule.

### `resolve_in_child`

On a conflict, `resolve_in_child: true` runs
`git merge --no-ff --no-commit P` in the subagent's worktree, which is
checked idle and clean first.

- **Where the markers go.** The conflict markers land in the subagent's
  worktree only. The parent's checkout is untouched, which is LayerFS's
  rule: markers go to the side that must resolve them.
- **What happens next.** The parent then `steer_agent`s the subagent to
  resolve and commit, and calls `merge_agent` again.

### No force

LayerFS's `force` commits over a head that moved. In git that means
dropping one side's work. Hearth offers no force: a subagent or a person
resolves the conflict.

### For people (piece B3)

**The route.** `POST /api/v1/teams/{team}/machines/{machine}/worktrees/{id}/merge`
runs the same steps as the person who calls it.

**Who may call it.** A new `Action::MergeWorktree`, editor and above: the
same group as `RemoveWorktree` (`authz.rs`, the `machine_at_least(…, Editor)`
arm), audited as `worktree.merge`.

**Where it is recorded.** On the parent thread, as `worktree.merged` or
`worktree.merge_refused`.

The console button comes later.

### What stays as it is

- **The branch and the worktree stay after a merge.** Removal is still the
  separate guarded action (`threads/changes.rs`, `remove_worktree`).
- **No table or migration.** The journal is the record of a merge. A merged
  flag on `machine_worktrees` would mean changing its update trigger
  (migration 10), which only allows the removal to be written. Nothing here
  needs it.

## Tests to write with it

The Rust tests run in fcnest through `scripts/lima-dev.sh`, never cargo on
the Mac. Each run must execute a nonzero number of tests.

**Part A. Real sshd and real git, no model** (`tests/command_writes.rs`, and a
new `tests/checkpoints.rs`):

- `a_command_s_deletions_are_recorded_with_the_hash_before`
- `a_back_dated_edit_of_the_same_size_is_recorded` (`touch -t`, `cp -p`)
- `a_file_outside_the_working_directory_but_in_the_repository_is_recorded`
- `the_hash_before_is_known_for_a_file_a_command_changed`
- `a_checkpoint_leaves_the_repository_untouched`: every file under the
  repository's `.git` hashes the same before and after a call that adds,
  edits and deletes. This includes the index, refs, objects and stash.
- `an_untracked_file_over_the_cap_is_named_and_not_stored`: the store grows
  by less than the file.
- `ignored_files_are_never_checkpointed`. The existing
  `in_a_repository_only_what_git_tracks_or_would_add_is_recorded` keeps
  passing.
- `outside_a_repository_the_marker_listing_still_runs`. The existing
  `a_command_s_files_are_recorded_and_nothing_else` keeps passing.
- `a_change_between_calls_is_listed_as_changed_between_and_not_as_the_call_s`
- `a_call_cut_off_by_its_time_limit_still_gets_its_after_checkpoint`
- `a_cancelled_call_s_writes_show_in_the_next_call_s_changed_between`
- `commit_signing_in_the_person_s_config_does_not_break_a_checkpoint`
  (`commit.gpgSign=true`, a failing `gpg.program`)
- `a_worktree_of_a_repository_checkpoints_into_the_repository_s_store`

**Part A. In the thread loop** (`tests/thread_tools.rs` or
`tests/thread_code_tools.rs`):

- `a_file_the_turn_deleted_and_someone_recreated_fails_the_drift_check`
- `a_file_the_turn_deleted_and_that_stays_deleted_passes_the_drift_check`
- `verify_tree_names_the_tree_the_check_ran_on`: checking out that tree
  reproduces the files.
- `a_debug_session_s_writes_are_recorded`

**Piece A3, through `tests/subagents.rs`:**

- `a_subagent_started_from_a_checkpoint_sees_exactly_that_tree`: the new
  worktree's tree id equals the checkpoint's, including a file deleted at
  that point.
- `a_checkpoint_whose_borrowed_objects_were_pruned_is_refused_by_name`
- `a_checkpoint_outside_the_thread_s_lineage_is_refused`

**Part B. Real git, no model** (a new `tests/merge_back.rs`). These
table-driven repository fixtures parse what the merge script prints:

- `each_conflict_kind_is_reported_as_its_kind`: contents, add/add,
  modify/delete, binary, modes and file/directory.
- `equal_changes_on_both_sides_merge_cleanly`
- `a_conflicted_merge_changes_no_branch_index_or_file`: the parent's refs,
  index bytes and working-tree hashes are unchanged.
- `a_parent_branch_that_moved_after_the_merge_was_computed_is_refused`: this
  calls the merge step with a stale `P`.
- `local_changes_the_merge_would_overwrite_are_refused_and_others_are_kept`

**Part B. In the thread loop** (`tests/subagents.rs`):

- `a_subagent_s_committed_work_merges_back_into_its_parent`: a two-parent
  merge commit, the files in the parent's checkout, and `merge` plus
  `changes` in the journal.
- `a_dirty_subagent_worktree_is_refused_with_its_status`
- `a_running_subagent_cannot_be_merged`
- `in_ask_mode_a_merge_waits_for_approval`
- `resolve_in_child_leaves_markers_only_in_the_subagent_s_worktree`: steer,
  commit, merge again, merged.
- `a_merged_branch_reports_already_merged`

**The review gates:**

- `authz_table::every_subject_against_every_action` gains `MergeWorktree`.
- `tool_replay.rs`'s `SAFE` list is unchanged. `merge_agent` must not join
  it.

**Cost.** A1 measures checkpoint time and store growth on a fixture
repository of 20,000 files (cold and warm) before any number is claimed. It
also measures the 16 MiB cap.

## Red proofs

Each guard gets a mutant that its named test must catch. They are recorded as
`docs/verification/checkpoints-<date>/mutants.py` with `mutants.json`, and
`docs/verification/merge-back-<date>/` likewise.

| Mutant | Defect | Must fail |
|---|---|---|
| `deletions-dropped` | `D` entries skipped when parsing `diff-tree` | `a_command_s_deletions_are_recorded_with_the_hash_before` |
| `marker-filter-kept` | the old `-nt "$m"` filter kept on git paths | `a_back_dated_edit_of_the_same_size_is_recorded` |
| `real-index-used` | `GIT_INDEX_FILE` not set | `a_checkpoint_leaves_the_repository_untouched` |
| `objects-into-repository` | `GIT_OBJECT_DIRECTORY` not set | `a_checkpoint_leaves_the_repository_untouched` |
| `signing-not-disabled` | `--no-gpg-sign` dropped | `commit_signing_in_the_person_s_config_does_not_break_a_checkpoint` |
| `no-size-cap` | the untracked size cap removed | `an_untracked_file_over_the_cap_is_named_and_not_stored` |
| `between-not-diffed` | `changed_between` always empty | `a_change_between_calls_is_listed_as_changed_between_and_not_as_the_call_s` |
| `deletion-always-passes` | a `null` `after_sha256` skipped by the drift check | `a_file_the_turn_deleted_and_someone_recreated_fails_the_drift_check` |
| `restore-keeps-deleted` | A3 skips removing paths absent from the checkpoint | `a_subagent_started_from_a_checkpoint_sees_exactly_that_tree` |
| `conflict-publishes` | exit 1 treated as clean | `a_conflicted_merge_changes_no_branch_index_or_file` |
| `merge-not-fast-forward-only` | `merge --ff-only M` replaced by `reset --hard M` | `a_parent_branch_that_moved_after_the_merge_was_computed_is_refused` |
| `dirty-child-merged` | the clean-worktree check skipped | `a_dirty_subagent_worktree_is_refused_with_its_status` |
| `add-add-as-contents` | the stage-1 test dropped | `each_conflict_kind_is_reported_as_its_kind` |
| `merge-asks-nothing` | `merge_agent` declared `changes: false` | `in_ask_mode_a_merge_waits_for_approval` |

**Two of them become replays** under `tests/mutations/`:
`checkpoint-leaves-repository-untouched` (from `real-index-used`) and
`conflicted-merge-changes-nothing` (from `conflict-publishes`).

**The architecture map** (`docs/ARCHITECTURE.md`, the guarantees table)
gains two rows:
- "A checkpoint never writes the person's repository."
- "A merge with conflicts changes nothing in the parent's checkout."

## Order of work

Each piece lands with its tests and mutants before the next starts.

1. **A0.** Read `git --version` in the nixos-26.05 guest image and on
   fcnest; this plan needs git 2.38 or later for `merge-tree --write-tree`.
   Then repeat the checks above in fcnest, adding a split-index repository
   and a worktree.
2. **A1.** Checkpoints for `bash`, `FileChange.after_sha256: Option`, the
   drift check's `null` handling, and the cost measurement.
3. **A2.** Checkpoints for the edit tools and `debug`, `changed_between`,
   and `verify.tree`'s `tree`.
4. **B1.** `merge_agent` and the conflict kinds.
5. **B2.** `resolve_in_child`.
6. **A3.** `spawn_agent` with `from_checkpoint`.
7. **B3.** The person's merge route and `Action::MergeWorktree`.

**No piece needs a migration.** If one turns out to, check the highest
migration number first: `0040_machine_usage.sql` is uncommitted work from
another session at the time of writing.

## Found while planning

- **`MACHINE_TOOLS` is incomplete.** It (`threads/changes.rs:21`) lists
  `bash`, `read_file`, `write_file` and `edit_file`, but not `lsp_find`,
  `lsp_rename` or `debug`. A run whose only machine call was an LSP rename
  gets no `changes.snapshot`. That fix is separate from this plan.
- **A `null` hash would break the drift check.** The query reads
  `after_sha256` with `row.get::<_, String>` (`threads/calls.rs`,
  `tree_before_check`), so a `null` would fail it. A1 must change both
  together.
- **`git merge-tree` writes unreferenced objects** into the repository even
  when it reports conflicts. "Changes nothing" in Part B therefore means
  branches, index and working tree, not the object store.

## Open questions for the owner

1. **Retention.** Stores grow with every call, and nothing prunes them. This
   is the same as worktrees today ("Removing worktrees is left to people",
   `slice-threads.md:231`). Should a person's action remove a thread's
   checkpoints, or should they expire after N days?
2. **Merging in `auto` mode.** Should `merge_agent` always wait for a person,
   whatever the thread's mode? Proposed: it follows the mode like any
   change.
3. **Uncommitted subagent work.** Should a subagent with a worktree be told
   to commit its work before it finishes? Or should merge commit leftover
   changes on the `hearth/agent-*` branch, without the person's hooks?
   Proposed: refuse a dirty worktree, and tell the subagent to commit.
4. **The size cap.** Is 16 MiB right for untracked files, before A1
   measures it?

## Not in this plan

- **Whole-machine checkpoints** (DESIGN D6, zvol snapshots), `fork_at` on
  the journal, and probes.
- **Sealing a checkpoint**, so that it survives the repository rewriting its
  history. That means copying the borrowed objects in with `git repack -a -d`
  without `-l`.
- **Pruning checkpoint stores** (see open question 1).
- **Merging a parent into its subagents automatically**, cherry-picks and
  squashes.
- **Console views** for checkpoints and merges beyond the API.
- **A redaction scan of checkpoint stores.** They hold file contents on the
  guest disk, as the files themselves do. The
  [historical redaction](historical-redaction.md) coverage table gains a row
  saying so when A1 lands.
