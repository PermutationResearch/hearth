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
  command git --no-replace-objects --git-dir="$bundle_meta" -c core.hooksPath=/dev/null bundle create "$destination" refs/heads/hearth-transfer "^$excluded" >/dev/null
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
bundle_commit "$DIR/seed.bundle" "$BASE" "$SEED"
bytes=$(wc -c < "$DIR/seed.bundle")
[ "$bytes" -gt 0 ] && [ "$bytes" -le "$LIMIT" ] || exit 25
sync -f "$DIR"
have=$(sha256sum -- "$DIR/seed.bundle"); have=${have%% *}
printf '%s\n%s\n' "${bytes//[[:space:]]/}" "$have"
"#;

pub(super) const INITIALIZE: &str = r#"
[ "$(g rev-parse --verify HEAD)" = "$SEED" ] || exit 26
branch=$(g symbolic-ref HEAD)
case "$branch" in refs/heads/agentbox/*) ;; *) exit 27;; esac
mkdir -p -- "$HOME/.hearth/fleet/$KEY"
[ ! -L "$HOME/.hearth/fleet/$KEY" ] || exit 28
# The admitted UID receives a new personal identity file, never imported
# subscription settings. Existing nonmatching configuration is not replaced.
identity=$(mktemp "$HOME/.hearth/fleet/$KEY/identity.XXXXXX")
printf '[user]\n\tname = %s\n\temail = %s\n' "$AUTHOR_NAME" "$AUTHOR_EMAIL" > "$identity"
if [ -e "$HOME/.gitconfig" ]; then
  [ ! -L "$HOME/.gitconfig" ] && cmp -s -- "$identity" "$HOME/.gitconfig" || exit 29
else
  ln -- "$identity" "$HOME/.gitconfig"
fi
rm -f -- "$identity"
# Verify the actual committed bytes using a fresh index; staging flags cannot
# conceal a dirty seed. Keep the original index check separate.
fresh="$view/seed-index"
GIT_INDEX_FILE="$fresh" g read-tree "$SEED"
GIT_INDEX_FILE="$fresh" g diff --quiet --no-ext-diff --no-textconv "$SEED" --
GIT_INDEX_FILE="$source_index" g diff --cached --quiet --no-ext-diff --no-textconv "$SEED" --
if [ "$BASE" != "$SEED" ]; then
  bundle="$HOME/.hearth/fleet/$KEY/base.bundle"
  [ ! -e "$bundle" ] || exit 30
  (set -C; cat > "$bundle")
  [ "$(wc -c < "$bundle")" -le "$LIMIT" ] || exit 31
  have=$(sha256sum -- "$bundle"); have=${have%% *}
  [ "$have" = "$SEED_SHA" ] || exit 32
  g bundle verify "$bundle" >/dev/null
  g bundle unbundle "$bundle" >/dev/null
  g merge-base --is-ancestor "$SEED" "$BASE"
  # Update only the fresh worker's dedicated AgentBox branch. Two-tree
  # read-tree refuses overwriting local files; no hard reset is used.
  GIT_INDEX_FILE="$source_index" g read-tree -m -u "$SEED" "$BASE"
  g update-ref "$branch" "$BASE" "$SEED"
  sync -f "$common"
fi
[ "$(g rev-parse --verify HEAD)" = "$BASE" ] || exit 33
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
