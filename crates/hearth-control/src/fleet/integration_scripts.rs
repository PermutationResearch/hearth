//! Fixed scripts executed by the initiating person's admitted machine executor.
//! Values are shell-quoted by integration.rs; repository config is never used
//! for merge, checkout, status, signing or hook execution.

pub(super) const ENVIRONMENT: &str = r#"set -euo pipefail
umask 077
unset GIT_CONFIG_COUNT GIT_CONFIG_PARAMETERS GIT_DIR GIT_WORK_TREE GIT_INDEX_FILE GIT_COMMON_DIR GIT_OBJECT_DIRECTORY GIT_ALTERNATE_OBJECT_DIRECTORIES
export GIT_CONFIG_NOSYSTEM=1 GIT_CONFIG_GLOBAL=/dev/null GIT_CONFIG_SYSTEM=/dev/null GIT_TERMINAL_PROMPT=0 GIT_PAGER=cat
export LC_ALL=C
"#;

pub(super) const RECEIVE: &str = r#"
[ -f "$SOURCE" ] && [ ! -L "$SOURCE" ] || exit 20
have=$(sha256sum -- "$SOURCE"); have=${have%% *}
[ "$have" = "$EXPECTED" ] || exit 21
mkdir -p -- "$DIR"
[ ! -L "$DIR" ] || exit 22
if [ ! -e "$DIR/proposal.bundle" ]; then
  copy=$(mktemp "$DIR/.bundle.XXXXXX")
  trap 'rm -f -- "$copy"' EXIT
  cp -- "$SOURCE" "$copy"
  got=$(sha256sum -- "$copy"); got=${got%% *}
  [ "$got" = "$EXPECTED" ] || exit 23
  sync -f "$copy"
  # Never replace an existing attempt's durable artifact.
  ln -- "$copy" "$DIR/proposal.bundle" || [ -f "$DIR/proposal.bundle" ]
fi
[ ! -L "$DIR/proposal.bundle" ] || exit 24
have=$(sha256sum -- "$DIR/proposal.bundle"); have=${have%% *}
[ "$have" = "$EXPECTED" ] || exit 25
sync -f "$DIR"
bytes=$(wc -c < "$DIR/proposal.bundle")
printf '%s %s\n' "$have" "${bytes//[[:space:]]/}"
"#;

pub(super) const WRITE_RECORD: &str = r#"
[ -d "$DIR" ] && [ ! -L "$DIR" ] || exit 30
record=$(mktemp "$DIR/.record.XXXXXX")
trap 'rm -f -- "$record"' EXIT
printf '%s\n' "$BODY" > "$record"
sync -f "$record"
if [ -e "$FILE" ]; then
  [ ! -L "$FILE" ] && cmp -s -- "$record" "$FILE" || exit 31
else
  ln -- "$record" "$FILE" || { [ ! -L "$FILE" ] && cmp -s -- "$record" "$FILE"; }
fi
sync -f "$DIR"
"#;

pub(super) const VIEW: &str = r#"
command git check-ref-format "$REF"
top=$(command git -C "$REPO" rev-parse --show-toplevel)
[ "$top" = "$REPO" ] || exit 40
common=$(command git -C "$REPO" rev-parse --path-format=absolute --git-common-dir)
meta=$(command git -C "$REPO" rev-parse --absolute-git-dir)
index=$(command git -C "$REPO" rev-parse --path-format=absolute --git-path index)
format=$(command git -C "$REPO" rev-parse --show-object-format)
case "$format" in sha1|sha256) ;; *) exit 41;; esac
view=$(mktemp -d)
trap 'rm -rf -- "$view"' EXIT
command git --git-dir="$view" init --bare --template= --object-format="$format" >/dev/null
rm -rf -- "$view/objects" "$view/refs"
ln -s -- "$common/objects" "$view/objects"
ln -s -- "$common/refs" "$view/refs"
cp -- "$meta/HEAD" "$view/HEAD"
for part in packed-refs shallow; do
  if [ -f "$common/$part" ]; then cp -- "$common/$part" "$view/$part"; fi
done
# No automatic maintenance: after `merge`, Git detaches it into the background,
# where it can still be writing in this throwaway directory when the EXIT trap
# removes it; under `set -e` that failed removal fails a completed publication.
g() { command git --no-replace-objects --git-dir="$view" --work-tree="$REPO" -c core.bare=false -c core.fsmonitor=false -c core.hooksPath=/dev/null -c core.attributesFile=/dev/null -c maintenance.auto=false "$@"; }
private_bundle() {
  [ -f "$BUNDLE" ] && [ ! -L "$BUNDLE" ] || exit 42
  local bytes
  bytes=$(wc -c < "$BUNDLE")
  [ "$bytes" -gt 0 ] && [ "$bytes" -le 67108864 ] || exit 72
  # Import only the immutable bytes whose digest this stage checked. The
  # durable source may change later without changing this private copy.
  (ulimit -f 131072; cp -- "$BUNDLE" "$view/received.bundle")
  BUNDLE="$view/received.bundle"
  bytes=$(wc -c < "$BUNDLE")
  [ "$bytes" -gt 0 ] && [ "$bytes" -le 67108864 ] || exit 72
  have=$(sha256sum -- "$BUNDLE"); have=${have%% *}
  [ "$have" = "$BUNDLE_SHA" ] || exit 43
}
bounded_unbundle() {
  # These Linux process/per-file limits are conservative import bounds, not
  # a filesystem quota: 512 MiB address space, 60 CPU seconds, 128 MiB/file.
  (ulimit -v 524288; ulimit -t 60; ulimit -f 131072;
    g -c pack.threads=1 bundle unbundle "$BUNDLE" >/dev/null)
}
"#;

pub(super) const INSPECT: &str = r#"
private_bundle
# The source repository supplies existing prerequisites read-only. Every new
# object remains under the private view until Rust validates ancestry/scopes.
rm -- "$view/objects"
mkdir -p -- "$view/objects/info" "$view/objects/pack"
printf '%s\n' "$common/objects" > "$view/objects/info/alternates"
g bundle verify "$BUNDLE" >/dev/null
g bundle list-heads "$BUNDLE" | grep -E "^$HEAD[[:space:]]" >/dev/null
bounded_unbundle
# Refuse an oversized quarantine before it can be promoted. This aggregate
# check supplements the per-file/process limits above; it is not a disk quota.
quarantine_bytes=$(du -sb -- "$view/objects")
quarantine_bytes=${quarantine_bytes%%[[:space:]]*}
[ "$quarantine_bytes" -le 268435456 ] || exit 73
g cat-file -e "$BASE^{commit}"
g cat-file -e "$HEAD^{commit}"
g merge-base --is-ancestor "$BASE" "$HEAD"
printf '%s\0' "$(g rev-parse --verify "$REF^{commit}")"
g diff --name-only --no-ext-diff --no-textconv --no-renames -z "$BASE" "$HEAD" --
"#;

pub(super) const PREPARE: &str = r#"
[ "$(g rev-parse --verify "$REF^{commit}")" = "$PARENT" ] || exit 44
# This is a fresh canonical view, invoked only after Rust accepted the private
# inspection result. Recheck the receipt-bound bytes before promoting objects.
private_bundle
g bundle verify "$BUNDLE" >/dev/null
bounded_unbundle
# merge-tree writes objects only; conflict exit 1 never updates a ref/index.
tree=$(g merge-tree --write-tree "$PARENT" "$HEAD")
tree=${tree%%$'\n'*}
export GIT_AUTHOR_NAME="$AUTHOR_NAME" GIT_AUTHOR_EMAIL="$AUTHOR_EMAIL"
export GIT_COMMITTER_NAME="$AUTHOR_NAME" GIT_COMMITTER_EMAIL="$AUTHOR_EMAIL"
if [ -d "$CANDIDATE/.git" ] && [ ! -L "$CANDIDATE/.git" ]; then
  commit=$(command git --git-dir="$CANDIDATE/.git" rev-parse --verify HEAD)
  [ "$(g rev-parse "$commit^1")" = "$PARENT" ] || exit 45
  [ "$(g rev-parse "$commit^2")" = "$HEAD" ] || exit 46
  [ "$(g rev-parse "$commit^{tree}")" = "$tree" ] || exit 47
else
  [ ! -e "$CANDIDATE" ] || exit 48
  commit=$(printf '%s\n' "$MESSAGE" | g -c commit.gpgSign=false commit-tree --no-gpg-sign "$tree" -p "$PARENT" -p "$HEAD")
  command git init --template= --object-format="$format" "$CANDIDATE" >/dev/null
  printf '%s\n' "$common/objects" > "$CANDIDATE/.git/objects/info/alternates"
  command git --git-dir="$CANDIDATE/.git" symbolic-ref HEAD refs/heads/candidate
  command git --git-dir="$CANDIDATE/.git" update-ref refs/heads/candidate "$commit"
  command git --git-dir="$CANDIDATE/.git" --work-tree="$CANDIDATE" -c core.hooksPath=/dev/null -c core.fsmonitor=false read-tree --reset -u "$commit"
  sync -f "$common"
  sync -f "$CANDIDATE"
fi
printf '%s %s\n' "$commit" "$tree"
"#;

/// The paths `$COMMIT` conflicts with `$REF` in. merge-tree writes objects only.
pub(super) const CONFLICTS: &str = r#"
set +e
out=$(g merge-tree --write-tree --name-only --no-messages "$(g rev-parse --verify "$REF^{commit}")" "$COMMIT")
status=$?
set -e
[ "$status" -eq 0 ] && exit 0
[ "$status" -eq 1 ] || exit 74
printf '%s\n' "$out" | tail -n +2
"#;

/// Whether `$COMMIT` is reachable from `$REF`. Reads only; an absent object
/// is reported as absent, never as an error.
pub(super) const CONTAINS: &str = r#"
if g cat-file -e "$COMMIT^{commit}" 2>/dev/null && g merge-base --is-ancestor "$COMMIT" "$REF"; then
  printf 'contained\n'
else
  printf 'absent\n'
fi
"#;

pub(super) const CANDIDATE_VIEW: &str = r#"
[ -d "$CANDIDATE/.git" ] && [ ! -L "$CANDIDATE/.git" ] || exit 50
candidate_meta=$(command git -C "$CANDIDATE" rev-parse --absolute-git-dir)
candidate_common=$(command git -C "$CANDIDATE" rev-parse --path-format=absolute --git-common-dir)
candidate_format=$(command git -C "$CANDIDATE" rev-parse --show-object-format)
case "$candidate_format" in sha1|sha256) ;; *) exit 50;; esac
candidate_view=$(mktemp -d)
trap 'for cleanup_view in "${candidate_view:-}" "${view:-}"; do if [ -n "$cleanup_view" ]; then rm -rf -- "$cleanup_view"; fi; done' EXIT
command git --git-dir="$candidate_view" init --bare --template= --object-format="$candidate_format" >/dev/null
rm -rf -- "$candidate_view/objects" "$candidate_view/refs"
ln -s -- "$candidate_common/objects" "$candidate_view/objects"
ln -s -- "$candidate_common/refs" "$candidate_view/refs"
cp -- "$candidate_meta/HEAD" "$candidate_view/HEAD"
for candidate_part in packed-refs shallow; do
  if [ -f "$candidate_common/$candidate_part" ]; then cp -- "$candidate_common/$candidate_part" "$candidate_view/$candidate_part"; fi
done
candidate_index_git() {
  local use_index="$1"
  shift
  GIT_INDEX_FILE="$use_index" command git --no-replace-objects --git-dir="$candidate_view" --work-tree="$CANDIDATE" -c core.bare=false -c core.fsmonitor=false -c core.hooksPath=/dev/null -c core.attributesFile=/dev/null "$@"
}
cg() { candidate_index_git "$candidate_meta/index" "$@"; }
candidate_worktree_clean() {
  # Never inherit assume-unchanged, skip-worktree or cached stat information
  # from the mutable candidate index. Rebuild on every integrity check so a
  # preceding diff cannot leave trusted stat data for a later verification.
  local integrity_index
  integrity_index=$(mktemp "$candidate_view/integrity-index.XXXXXX")
  rm -f -- "$integrity_index"
  candidate_index_git "$integrity_index" read-tree "$COMMIT"
  candidate_index_git "$integrity_index" diff --quiet --no-ext-diff --no-textconv "$COMMIT" --
}
"#;

pub(super) const VERIFY: &str = r#"
cd -- "$CANDIDATE"
[ "$(cg rev-parse HEAD)" = "$COMMIT" ] || exit 51
candidate_worktree_clean
cg diff --cached --quiet --no-ext-diff --no-textconv HEAD --
exec 8>"$LOG.lock"
flock -x -w 30 8
if [ -e "$LOG" ]; then
  # A completed check is immutable and reusable. A log without its durable
  # checksum has an uncertain exit and must not cause blind command replay.
  [ ! -L "$LOG" ] && [ -f "$LOG.sha256" ] && [ ! -L "$LOG.sha256" ] || exit 54
  have=$(sha256sum -- "$LOG"); have=${have%% *}
  [ "$(cat -- "$LOG.sha256")" = "$have" ] || exit 55
  printf '%s\n' "$have"
  exit 0
fi
# Verification is explicitly authorized code; its private log is retained even
# on failure. It runs in the candidate, never in the home checkout.
set +e
(ulimit -f 8192; bash --noprofile --norc -c "$VERIFY") > "$LOG" 2>&1
status=$?
set -e
sync -f "$LOG"
[ "$status" -eq 0 ] || exit 52
[ "$(cg rev-parse HEAD)" = "$COMMIT" ] || exit 53
candidate_worktree_clean
cg diff --cached --quiet --no-ext-diff --no-textconv HEAD --
have=$(sha256sum -- "$LOG"); have=${have%% *}
checksum=$(mktemp "${LOG}.checksum.XXXXXX")
printf '%s\n' "$have" > "$checksum"
sync -f "$checksum"
ln -- "$checksum" "$LOG.sha256"
rm -f -- "$checksum"
sync -f "$LOG"
printf '%s\n' "$have"
"#;

pub(super) const PUBLISH: &str = r#"
# An OS-owned advisory lock is released on process death, unlike a mkdir lock.
# The PostgreSQL coordinator also serializes this target across control planes.
exec 9>"$common/hearth-fleet-publication.lock"
flock -x -w 30 9
current=$(g rev-parse --verify "$REF^{commit}")
if g merge-base --is-ancestor "$COMMIT" "$current"; then
  printf 'already_published %s\n' "$current"; exit 0
fi
[ "$current" = "$PARENT" ] || exit 60
[ "$(g symbolic-ref HEAD)" = "$REF" ] || exit 61
[ "$(command git -C "$REPO" symbolic-ref HEAD)" = "$REF" ] || exit 62
export GIT_INDEX_FILE="$index"
[ -z "$(g status --porcelain=v1 --untracked-files=no --ignore-submodules=none)" ] || exit 63
[ "$(g rev-parse "$COMMIT^{tree}")" = "$TREE" ] || exit 64
[ "$(g rev-parse "$COMMIT^1")" = "$PARENT" ] || exit 65
[ -f "$LOG" ] && [ ! -L "$LOG" ] || exit 66
have=$(sha256sum -- "$LOG"); have=${have%% *}
[ "$have" = "$LOG_SHA" ] || exit 67
# Bind the verified checkout to the immutable commit immediately before apply.
[ -d "$CANDIDATE/.git" ] && [ ! -L "$CANDIDATE/.git" ] || exit 68
candidate_worktree_clean
cg diff --cached --quiet --no-ext-diff --no-textconv "$COMMIT" --
record=$(mktemp "$DIR/.publication.XXXXXX")
printf '%s\n' "$INTENT" > "$record"
sync -f "$record"
if [ -e "$INTENT_FILE" ]; then
  [ ! -L "$INTENT_FILE" ] && cmp -s -- "$record" "$INTENT_FILE" || exit 69
else
  ln -- "$record" "$INTENT_FILE"
fi
rm -f -- "$record"
sync -f "$DIR"
# No hard reset or direct ref update: Git refuses collisions with local files.
# Fast-forward publication updates the source index and checked-out files.
export GIT_AUTHOR_NAME="$AUTHOR_NAME" GIT_AUTHOR_EMAIL="$AUTHOR_EMAIL"
export GIT_COMMITTER_NAME="$AUTHOR_NAME" GIT_COMMITTER_EMAIL="$AUTHOR_EMAIL"
g -c merge.autoStash=false merge --ff-only --no-edit "$COMMIT" >/dev/null
[ "$(g rev-parse --verify "$REF^{commit}")" = "$COMMIT" ] || exit 70
[ "$(command git -C "$REPO" symbolic-ref HEAD)" = "$REF" ] || exit 71
sync -f "$common"
sync -f "$REPO"
printf 'published %s\n' "$COMMIT"
"#;

pub(super) const RECONCILE: &str = r#"
exec 9>"$common/hearth-fleet-publication.lock"
flock -x -w 30 9
current=$(g rev-parse --verify "$REF^{commit}")
if g merge-base --is-ancestor "$COMMIT" "$current"; then
  printf 'already_published %s\n' "$current"
elif [ "$current" = "$PARENT" ]; then
  printf 'not_published %s\n' "$current"
else
  printf 'target_moved %s\n' "$current"
fi
"#;
