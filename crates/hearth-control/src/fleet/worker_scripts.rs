//! Fixed scripts for authorized canonical and disposable execution contexts.
//! All interpolated values are quoted by worker.rs. No project Git config is
//! used for snapshot, transfer, checkout or artifact collection operations.
pub(super) const ENV: &str = r#"set -euo pipefail
umask 077
unset GIT_CONFIG_COUNT GIT_CONFIG_PARAMETERS GIT_DIR GIT_WORK_TREE GIT_INDEX_FILE GIT_COMMON_DIR GIT_OBJECT_DIRECTORY GIT_ALTERNATE_OBJECT_DIRECTORIES
export GIT_CONFIG_NOSYSTEM=1 GIT_CONFIG_GLOBAL=/dev/null GIT_CONFIG_SYSTEM=/dev/null GIT_TERMINAL_PROMPT=0 GIT_PAGER=cat LC_ALL=C
"#;

pub(super) const VIEW: &str = r#"
top=$(command git -C "$WD" rev-parse --show-toplevel)
[ "$top" = "$WD" ] || exit 20
common=$(command git -C "$WD" rev-parse --path-format=absolute --git-common-dir)
meta=$(command git -C "$WD" rev-parse --absolute-git-dir)
source_index=$(command git -C "$WD" rev-parse --path-format=absolute --git-path index)
format=$(command git -C "$WD" rev-parse --show-object-format)
case "$format" in sha1|sha256) ;; *) exit 21;; esac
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
g() { command git --no-replace-objects --git-dir="$view" --work-tree="$WD" -c core.bare=false -c core.fsmonitor=false -c core.hooksPath=/dev/null -c core.attributesFile=/dev/null "$@"; }
bundle_commit() {
  # git bundle requires a named positive ref. Keep this synthetic ref entirely
  # inside the private view so exporting never writes a canonical repository ref.
  local destination="$1" included="$2" excluded="$3"
  local bundle_meta="$view/bundle-meta"
  command git --git-dir="$bundle_meta" init --bare --template= --object-format="$format" >/dev/null
  rm -rf -- "$bundle_meta/objects"
  ln -s -- "$common/objects" "$bundle_meta/objects"
  command git --git-dir="$bundle_meta" update-ref refs/heads/hearth-transfer "$included"
  if [ -n "$excluded" ]; then
    command git --no-replace-objects --git-dir="$bundle_meta" -c core.hooksPath=/dev/null bundle create "$destination" refs/heads/hearth-transfer "^$excluded" >/dev/null
  else
    command git --no-replace-objects --git-dir="$bundle_meta" -c core.hooksPath=/dev/null bundle create "$destination" refs/heads/hearth-transfer >/dev/null
  fi
}
"#;

pub(super) const READ_HEAD: &str = r#"
command git check-ref-format "$REF"
[ "$(g symbolic-ref HEAD)" = "$REF" ] || exit 22
g rev-parse --verify "$REF^{commit}"
"#;

pub(super) const EXPORT_SEED: &str = r#"
g cat-file -e "$BASE^{commit}"
g merge-base --is-ancestor "$SEED" "$BASE"
mkdir -p -- "$DIR"
[ ! -L "$DIR" ] || exit 23
[ ! -e "$DIR/seed.bundle" ] || exit 24
bundle_commit "$DIR/seed.bundle" "$BASE" ""
bytes=$(wc -c < "$DIR/seed.bundle")
[ "$bytes" -gt 0 ] && [ "$bytes" -le "$LIMIT" ] || exit 25
sync -f "$DIR"
have=$(sha256sum -- "$DIR/seed.bundle"); have=${have%% *}
printf '%s\n%s\n' "${bytes//[[:space:]]/}" "$have"
"#;

// A subagent's branch, for landing. Only committed work leaves, and only a clean
// worktree on its own branch exports; the exit codes name each refusal.
pub(super) const EXPORT_BRANCH: &str = r#"
[ "$(g symbolic-ref HEAD)" = "$REF" ] || exit 24
export GIT_INDEX_FILE="$source_index" GIT_OPTIONAL_LOCKS=0
[ -z "$(g status --porcelain=v1 --ignore-submodules=none)" ] || exit 25
head=$(g rev-parse --verify "$REF^{commit}")
[ "$head" != "$BASE" ] || exit 26
g merge-base --is-ancestor "$BASE" "$head" || exit 27
mkdir -p -- "$DIR"
[ ! -L "$DIR" ] || exit 23
[ ! -e "$DIR/branch.bundle" ] || exit 23
bundle_commit "$DIR/branch.bundle" "$head" "$BASE"
bytes=$(wc -c < "$DIR/branch.bundle")
[ "$bytes" -gt 0 ] && [ "$bytes" -le "$LIMIT" ] || exit 28
sync -f "$DIR"
have=$(sha256sum -- "$DIR/branch.bundle"); have=${have%% *}
printf '%s %s\n' "$head" "$have"
"#;

// Receive and verify the full bundle before creating a new working tree. The
// native image provides no repository, host credential or pre-created branch.
pub(super) const PREPARE_WORKSPACE: &str = r#"
DIR="$HOME/.hearth/fleet/$KEY"
python3 - "$DIR" <<'PY_WORKSPACE'
import os, pathlib, stat, sys
p = pathlib.Path(sys.argv[1])
for item in [*reversed(p.parents), p]:
    try:
        st = item.lstat()
    except FileNotFoundError:
        item.mkdir(mode=0o700)
        st = item.lstat()
    if stat.S_ISLNK(st.st_mode) or not stat.S_ISDIR(st.st_mode):
        raise SystemExit('Heartbox state path must contain only real directories')
if p.stat().st_uid != os.getuid() or any(p.iterdir()):
    raise SystemExit('Heartbox attempt state must be a new owned directory')
PY_WORKSPACE
bundle="$DIR/base.bundle"
(set -C; cat > "$bundle")
bytes=$(wc -c < "$bundle")
[ "$bytes" -gt 0 ] && [ "$bytes" -le "$LIMIT" ] || exit 31
have=$(sha256sum -- "$bundle"); have=${have%% *}
[ "$have" = "$SEED_SHA" ] || exit 32
format=$(python3 - "$bundle" <<'PY_BUNDLE'
import sys
with open(sys.argv[1], 'rb') as f:
    header = f.readline(128)
    if header not in (b'# v2 git bundle\n', b'# v3 git bundle\n'):
        raise SystemExit('Heartbox requires a Git bundle')
    fmt = 'sha1'
    while True:
        line = f.readline(4097)
        if len(line) > 4096:
            raise SystemExit('Heartbox bundle header is too large')
        if not line or line == b'\n':
            break
        if line.startswith(b'@object-format='):
            fmt = line.split(b'=', 1)[1].strip().decode('ascii')
        elif line.startswith(b'@'):
            raise SystemExit('Heartbox requires an unfiltered complete bundle')
    if fmt not in ('sha1', 'sha256'):
        raise SystemExit('Heartbox bundle object format is unsupported')
    print(fmt)
PY_BUNDLE
)
python3 - "$WD" <<'PY_WORKSPACE'
import os, pathlib, stat, sys
p = pathlib.Path(sys.argv[1])
for item in [*reversed(p.parents), p]:
    try:
        st = item.lstat()
    except FileNotFoundError:
        item.mkdir(mode=0o700)
        st = item.lstat()
    if stat.S_ISLNK(st.st_mode) or not stat.S_ISDIR(st.st_mode):
        raise SystemExit('Heartbox workspace path must contain only real directories')
if p.stat().st_uid != os.getuid() or any(p.iterdir()):
    raise SystemExit('Heartbox workspace must be empty and owned by the admitted person')
PY_WORKSPACE
command git -C "$WD" init --template= --object-format="$format" >/dev/null
command git -C "$WD" -c core.hooksPath=/dev/null symbolic-ref HEAD "refs/heads/heartbox/$KEY"
"#;

pub(super) const INITIALIZE: &str = r#"
branch="refs/heads/heartbox/$KEY"
[ "$(g symbolic-ref HEAD)" = "$branch" ] || exit 27
# An empty native repository cannot satisfy incremental-bundle prerequisites.
# Verification here rejects delta bundles before any working-tree checkout.
g bundle verify "$bundle" >/dev/null
g bundle unbundle "$bundle" >/dev/null
g cat-file -e "$SEED^{commit}"
g cat-file -e "$BASE^{commit}"
g merge-base --is-ancestor "$SEED" "$BASE"
g rev-list --objects --missing=error "$BASE" >/dev/null
g update-ref "$branch" "$BASE"
GIT_INDEX_FILE="$source_index" g read-tree -m -u "$BASE"
# The admitted UID receives a new personal identity file, never imported
# subscription settings. Existing nonmatching configuration is not replaced.
identity=$(mktemp "$DIR/identity.XXXXXX")
printf '[user]\n\tname = %s\n\temail = %s\n' "$AUTHOR_NAME" "$AUTHOR_EMAIL" > "$identity"
if [ -e "$HOME/.gitconfig" ] || [ -L "$HOME/.gitconfig" ]; then
  [ -f "$HOME/.gitconfig" ] && [ ! -L "$HOME/.gitconfig" ] && [ -O "$HOME/.gitconfig" ] && cmp -s -- "$identity" "$HOME/.gitconfig" || exit 29
else
  ln -- "$identity" "$HOME/.gitconfig"
fi
rm -f -- "$identity"
[ "$(g rev-parse --verify HEAD)" = "$BASE" ] || exit 33
sync -f "$common"
printf 'ready\n'
"#;

pub(super) const CAPTURE: &str = r#"
head=$(g rev-parse --verify 'HEAD^{commit}')
[ "$head" != "$BASE" ] || exit 34
g merge-base --is-ancestor "$BASE" "$head"
fresh="$view/proposal-index"
GIT_INDEX_FILE="$fresh" g read-tree "$head"
GIT_INDEX_FILE="$fresh" g diff --quiet --no-ext-diff --no-textconv "$head" --
GIT_INDEX_FILE="$source_index" g diff --cached --quiet --no-ext-diff --no-textconv "$head" --
# Build output must be ignored; unexplained untracked work is not silently lost.
[ -z "$(GIT_INDEX_FILE="$source_index" g ls-files --others --exclude-standard)" ] || exit 35
DIR="$HOME/.hearth/fleet/$KEY"
[ -d "$DIR" ] && [ ! -L "$DIR" ] || exit 36
[ ! -e "$DIR/proposal.bundle" ] || exit 37
bundle_commit "$DIR/proposal.bundle" "$head" "$BASE"
bytes=$(wc -c < "$DIR/proposal.bundle")
[ "$bytes" -gt 0 ] && [ "$bytes" -le "$LIMIT" ] || exit 38
have=$(sha256sum -- "$DIR/proposal.bundle"); have=${have%% *}
sync -f "$DIR"
printf '%s\n%s\n%s\n' "$head" "${bytes//[[:space:]]/}" "$have"
"#;

pub(super) const READ_BUNDLE: &str = r#"
FILE="$HOME/.hearth/fleet/$KEY/proposal.bundle"
[ -f "$FILE" ] && [ ! -L "$FILE" ] || exit 39
[ "$(wc -c < "$FILE")" -eq "$BYTES" ] || exit 40
have=$(sha256sum -- "$FILE"); have=${have%% *}
[ "$have" = "$SHA" ] || exit 41
dd if="$FILE" bs=1048576 skip="$CHUNK" count=1 status=none
"#;

pub(super) const RECEIVE: &str = r#"
mkdir -p -- "$DIR"
[ ! -L "$DIR" ] || exit 42
[ ! -e "$FILE" ] || exit 43
incoming=$(mktemp "$DIR/.incoming.XXXXXX")
trap 'rm -f -- "$incoming"' EXIT
cat > "$incoming"
[ "$(wc -c < "$incoming")" -eq "$BYTES" ] || exit 44
have=$(sha256sum -- "$incoming"); have=${have%% *}
[ "$have" = "$SHA" ] || exit 45
sync -f "$incoming"
ln -- "$incoming" "$FILE"
sync -f "$DIR"
printf 'received\n'
"#;

pub(super) const READ_EXPORT: &str = r#"
FILE="$DIR/seed.bundle"
[ -f "$FILE" ] && [ ! -L "$FILE" ] || exit 46
[ "$(wc -c < "$FILE")" -eq "$BYTES" ] || exit 47
have=$(sha256sum -- "$FILE"); have=${have%% *}
[ "$have" = "$SHA" ] || exit 48
dd if="$FILE" bs=1048576 skip="$CHUNK" count=1 status=none
"#;
