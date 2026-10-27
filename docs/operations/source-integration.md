# Keeping Hearth work together

The integrated branch is `slice-2/control-plane`. The primary checkout is
`/Users/cno/hearth`. A chat's working directory, an experiment checkout, and the
running installation can refer to different revisions; inspect them explicitly.

1. Start with `git status --short`, `git log -1 --oneline`, and
   `git worktree list`. Check the default branch and the current deployment
   receipt before choosing a base.
2. Keep unfinished experiments in their own `codex/` branches and worktrees.
   Coordinate before changing a checkout another chat is using. Do not leave
   completed implementation solely as edits to a shared older checkout.
3. Commit completed source after running `scripts/check-before-commit.sh` on
   the staged files. Inspect the staged diff and preserve unrelated edits.
   Model/prompt changes also need the repository's configuration-eval verdict.
4. Reconcile completed work into a clean candidate. Check ancestry, patch
   equivalence, and actual file contents: an old branch or dirty snapshot can
   already be represented by newer fixes. Keep the newer qualified behavior
   when an older snapshot lacks those fixes.
5. Verify the combined source with checks proportional to its changes. Linux
   checks should use a dedicated source directory and a source manifest;
   `scripts/lima-dev.sh` replaces a shared VM source directory. Check host and
   guest storage before compiling, and keep generated build output outside
   constrained volumes. A passing cached binary is not proof of new source.
6. After qualification, fast-forward the primary checkout and push through the
   repository's pre-push guard. Record the source commit used for any build or
   deployment, with the actual binary/console hashes and runtime checks.
   A source integration does not by itself change the running installation.
7. Retire redundant dirty copies only after preserving and verifying their
   contents. Keep named recovery stashes and an external archive indexed by
   the originating chat/run and worktree path. Preserve ignored state and
   history in place. Do not delete branches or recovery stashes as cleanup.

Use the primary checkout for the next task. A retained historical checkout is
for recovery until it is deliberately updated from the integrated branch.
