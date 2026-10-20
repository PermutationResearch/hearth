#!/usr/bin/env bash
# PostgreSQL WAL archive for point-in-time recovery.
#
#   hearth-wal-archive.sh push  --archive DIR [--passphrase-file FILE] PATH NAME
#   hearth-wal-archive.sh fetch --archive DIR [--passphrase-file FILE] NAME PATH
#   hearth-wal-archive.sh cleanup --archive DIR --keep-from SEGMENT
#
# In postgresql.conf (see docs/operations/point-in-time-recovery.md):
#   archive_mode = on
#   archive_timeout = 60
#   archive_command = '/usr/local/lib/hearth/hearth-wal-archive.sh push --archive DIR --passphrase-file FILE %p %f'
# and, when restoring:
#   restore_command = '/usr/local/lib/hearth/hearth-wal-archive.sh fetch --archive DIR --passphrase-file FILE %f %p'
#
# push stores NAME as NAME.zst (zstd, with its content checksum) or, with a
# passphrase, NAME.zst.gpg (AES-256). It writes a temporary file, syncs it,
# renames it into place and syncs the directory, so a crash never leaves a
# partial segment under its real name. A segment already archived with the
# same content succeeds again; different content under the same name is
# refused and never overwritten. Exit 0 means archived, as PostgreSQL
# requires.
#
# fetch exits 1, quietly, for a segment that is not in the archive: the
# normal end of recovery.
#
# cleanup removes segments older than SEGMENT, the oldest still needed by
# a base backup you keep (hearth-pg-basebackup.sh calls it after
# retention).
set -euo pipefail

usage() { sed -n '2,29p' "$0"; exit 2; }
[ $# -ge 1 ] || usage
cmd=$1; shift
ARCHIVE="" PASS="" KEEP=""
args=()
while [ $# -gt 0 ]; do
  case "$1" in
    --archive) ARCHIVE="$2"; shift 2 ;;
    --passphrase-file) PASS="$2"; shift 2 ;;
    --keep-from) KEEP="$2"; shift 2 ;;
    --) shift; args+=("$@"); break ;;
    -*) usage ;;
    *) args+=("$1"); shift ;;
  esac
done
[ -n "$ARCHIVE" ] || usage
fail() { echo "hearth-wal-archive: $*" >&2; exit 1; }
for tool in zstd sha256sum; do command -v "$tool" >/dev/null || fail "$tool is required"; done
if [ -n "$PASS" ]; then
  command -v gpg >/dev/null || fail "gpg is required for --passphrase-file"
  [ -r "$PASS" ] && [ -s "$PASS" ] || fail "passphrase file $PASS is missing or empty"
fi

# A WAL segment, timeline history, backup history or partial segment name.
valid_name() {
  [[ "$1" =~ ^[0-9A-F]{24}(\.partial|\.[0-9A-F]{8}\.backup)?$ || "$1" =~ ^[0-9A-F]{8}\.history$ ]]
}
gpg_args=(--batch --quiet --pinentry-mode loopback)
decode() { # decode <stored file>: the original bytes on stdout
  case "$1" in
    *.zst.gpg)
      [ -n "$PASS" ] || fail "$1 is encrypted; give --passphrase-file"
      gpg "${gpg_args[@]}" --passphrase-file "$PASS" --decrypt "$1" | zstd -q -d -c ;;
    *.zst) zstd -q -d -c "$1" ;;
    *) fail "$1 is not an archive file (.zst or .zst.gpg)" ;;
  esac
}
stored_name() { # stored_name <name>: where it is, or nothing
  local f
  for f in "$ARCHIVE/$1.zst.gpg" "$ARCHIVE/$1.zst"; do
    if [ -f "$f" ]; then echo "$f"; return; fi
  done
}

case "$cmd" in
  push)
    [ "${#args[@]}" = 2 ] || usage
    path=${args[0]} name=${args[1]}
    valid_name "$name" || fail "refusing to archive $name: not a WAL file name"
    [ -f "$path" ] || fail "$path does not exist"
    existing=$(stored_name "$name")
    if [ -n "$existing" ]; then
      # Archived before (PostgreSQL retries after a crash): fine if identical.
      have=$(decode "$existing" | sha256sum | cut -d' ' -f1)
      want=$(sha256sum < "$path" | cut -d' ' -f1)
      [ "$have" = "$want" ] || fail "$name is already archived with different content; refusing to overwrite $existing"
      exit 0
    fi
    mkdir -p "$ARCHIVE"
    if [ -n "$PASS" ]; then out="$ARCHIVE/$name.zst.gpg"; else out="$ARCHIVE/$name.zst"; fi
    tmp=$(mktemp --suffix="${out#"$ARCHIVE/$name"}" "$ARCHIVE/.incoming-$name.XXXXXX")
    trap 'rm -f "$tmp"' EXIT
    if [ -n "$PASS" ]; then
      zstd -q -c -3 "$path" | gpg "${gpg_args[@]}" --yes --passphrase-file "$PASS" \
        --symmetric --cipher-algo AES256 --compress-algo none --output "$tmp"
    else
      zstd -q -c -3 "$path" > "$tmp"
    fi
    # Read it back before it takes the real name.
    [ "$(decode "$tmp" | sha256sum | cut -d' ' -f1)" = "$(sha256sum < "$path" | cut -d' ' -f1)" ] ||
      fail "$name did not read back identically"
    sync "$tmp"
    mv -T "$tmp" "$out"
    trap - EXIT
    sync "$ARCHIVE"
    ;;
  fetch)
    [ "${#args[@]}" = 2 ] || usage
    name=${args[0]} path=${args[1]}
    valid_name "$name" || exit 1
    stored=$(stored_name "$name")
    [ -n "$stored" ] || exit 1
    tmp="$path.hearth-fetch"
    trap 'rm -f "$tmp"' EXIT
    decode "$stored" > "$tmp"
    mv -T "$tmp" "$path"
    trap - EXIT
    ;;
  cleanup)
    [ -n "$KEEP" ] && [ "${#args[@]}" = 0 ] || usage
    [[ "$KEEP" =~ ^[0-9A-F]{24}$ ]] || fail "--keep-from must be a WAL segment name"
    [ -d "$ARCHIVE" ] || exit 0
    removed=0
    for f in "$ARCHIVE"/*.zst "$ARCHIVE"/*.zst.gpg; do
      [ -e "$f" ] || continue
      base=$(basename "$f"); base=${base%.gpg}; base=${base%.zst}
      # Segments and partial segments compare by their 24-digit name, as
      # pg_archivecleanup does; history files are always kept.
      seg=${base:0:24}
      [[ "$seg" =~ ^[0-9A-F]{24}$ ]] || continue
      [[ "$base" == *.history ]] && continue
      if [[ "$seg" < "$KEEP" ]]; then rm -f -- "$f"; removed=$((removed + 1)); fi
    done
    sync "$ARCHIVE"
    echo "hearth-wal-archive: removed $removed archived files older than $KEEP"
    ;;
  *) usage ;;
esac
