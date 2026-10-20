#!/usr/bin/env bash
# PostgreSQL base backup for point-in-time recovery, with retention.
#
#   hearth-pg-basebackup.sh --dbname CONNINFO --out DIR [--passphrase-file FILE]
#       [--keep N] [--archive DIR] [--bindir DIR]
#
# Takes a base backup of the whole cluster (pg_basebackup, plain format,
# with the WAL it needs streamed alongside, so the backup is restorable
# even without the archive), then checks it with pg_verifybackup. It packs
# it as DIR/base-<UTC id>.tar.zst (.gpg with a passphrase) next to
# base-<id>.json, which records the start WAL segment, start time, timeline,
# system identifier and the file's SHA-256, and reads the file back before
# calling it done.
#
# Retention (--keep, default 7): the newest N backups stay. With --archive,
# WAL segments older than the oldest kept backup's start are then removed
# from the archive. That is exactly what the kept backups no longer need;
# there is never an age cutoff.
#
# CONNINFO needs a role with REPLICATION (e.g. the postgres superuser over
# the local socket). Restore with hearth-pitr-restore.sh.
set -euo pipefail

usage() { sed -n '2,21p' "$0"; exit 2; }

CONN="" OUT="" PASS="" KEEP=7 ARCHIVE="" BINDIR=""
while [ $# -gt 0 ]; do
  case "$1" in
    --dbname) CONN="$2"; shift 2 ;;
    --out) OUT="$2"; shift 2 ;;
    --passphrase-file) PASS="$2"; shift 2 ;;
    --keep) KEEP="$2"; shift 2 ;;
    --archive) ARCHIVE="$2"; shift 2 ;;
    --bindir) BINDIR="$2"; shift 2 ;;
    *) usage ;;
  esac
done
[ -n "$CONN" ] && [ -n "$OUT" ] || usage
case "$KEEP" in *[!0-9]* | '' | 0) echo "hearth-pg-basebackup: --keep must be a positive number" >&2; exit 2 ;; esac
fail() { echo "hearth-pg-basebackup: $*" >&2; exit 1; }
if [ -z "$BINDIR" ]; then
  BINDIR=$(pg_config --bindir 2>/dev/null || true)
  [ -x "$BINDIR/pg_verifybackup" ] || BINDIR=$(ls -d /usr/lib/postgresql/*/bin 2>/dev/null | sort -V | tail -1)
fi
for tool in "$BINDIR/pg_basebackup" "$BINDIR/pg_verifybackup" "$BINDIR/psql"; do
  [ -x "$tool" ] || fail "$tool not found (give --bindir)"
done
for tool in zstd tar sha256sum python3; do command -v "$tool" >/dev/null || fail "$tool is required"; done
if [ -n "$PASS" ]; then
  command -v gpg >/dev/null || fail "gpg is required for --passphrase-file"
  [ -r "$PASS" ] && [ -s "$PASS" ] || fail "passphrase file $PASS is missing or empty"
fi

id=$(date -u +%Y%m%dT%H%M%SZ)
umask 077
mkdir -p "$OUT"
plain=$(mktemp -d "$OUT/.base-$id-XXXXXX")
packed="$OUT/base-$id.tar.zst${PASS:+.gpg}"
finish() { status=$?; rm -rf "$plain"; [ "$status" = 0 ] || rm -f "$packed" "$packed.tmp"; }
trap finish EXIT

system_id=$("$BINDIR/psql" "$CONN" -XAtc "SELECT system_identifier FROM pg_control_system()")
version=$("$BINDIR/psql" "$CONN" -XAtc "SHOW server_version_num")
"$BINDIR/pg_basebackup" --dbname "$CONN" -D "$plain/data" -Fp -X stream --checkpoint=fast \
  --manifest-checksums=SHA256 --label "hearth-base-$id" --no-password
"$BINDIR/pg_verifybackup" --quiet "$plain/data" || fail "pg_verifybackup refused the new backup"

# backup_label: "START WAL LOCATION: 0/2000028 (file 000000010000000000000002)".
read -r start_file timeline start_time < <(python3 - "$plain/data/backup_label" <<'PY'
import re, sys
label = open(sys.argv[1]).read()
segment = re.search(r"START WAL LOCATION: \S+ \(file ([0-9A-F]{24})\)", label).group(1)
timeline = re.search(r"START TIMELINE: (\d+)", label).group(1)
when = re.search(r"START TIME: (.+)", label).group(1).strip().replace(" ", "_")
print(segment, timeline, when)
PY
)

if [ -n "$PASS" ]; then
  tar -C "$plain/data" -cf - . | zstd -q -T0 -3 -c |
    gpg --batch --quiet --pinentry-mode loopback --yes --passphrase-file "$PASS" \
      --symmetric --cipher-algo AES256 --compress-algo none --output "$packed.tmp"
else
  tar -C "$plain/data" -cf - . | zstd -q -T0 -3 -c > "$packed.tmp"
fi
sync "$packed.tmp"
mv -T "$packed.tmp" "$packed"
rm -rf "$plain/data"
sum=$(sha256sum "$packed" | cut -d' ' -f1)
python3 - "$OUT/base-$id.json" "$id" "$(basename "$packed")" "$sum" "$(stat -c %s "$packed")" \
  "$start_file" "$timeline" "${start_time//_/ }" "$system_id" "$version" "${PASS:+gpg-symmetric-aes256}" <<'PY'
import json, sys
path, backup_id, name, sha, size, start, timeline, when, system_id, version, encryption = sys.argv[1:]
json.dump({
    "format": "hearth-pg-base/1", "id": backup_id, "file": name, "sha256": sha, "bytes": int(size),
    "start_wal_file": start, "timeline": int(timeline), "start_time": when,
    "system_identifier": system_id, "server_version_num": int(version),
    "encryption": encryption or None, "verified_with": "pg_verifybackup",
}, open(path + ".tmp", "w"), indent=2, sort_keys=True)
PY
sync "$OUT/base-$id.json.tmp"
mv -T "$OUT/base-$id.json.tmp" "$OUT/base-$id.json"
# Read it back before calling it done.
[ "$(sha256sum "$packed" | cut -d' ' -f1)" = "$sum" ] || fail "$packed does not read back"
echo "hearth-pg-basebackup: $packed ($(du -h "$packed" | cut -f1)), start $start_file, timeline $timeline"

# Retention: newest first; everything after the first KEEP goes.
mapfile -t backups < <(ls -1 "$OUT"/base-*.json 2>/dev/null | sort -r)
for ((i = KEEP; i < ${#backups[@]}; i++)); do
  old=${backups[$i]}
  file=$(python3 -c 'import json,sys; print(json.load(open(sys.argv[1]))["file"])' "$old")
  rm -f -- "$OUT/$file" "$old"
  echo "hearth-pg-basebackup: removed $(basename "$old" .json) (keeping $KEEP)"
done
if [ -n "$ARCHIVE" ]; then
  oldest=$(python3 - "$OUT" <<'PY'
import glob, json, os, sys
starts = []
for path in glob.glob(os.path.join(sys.argv[1], "base-*.json")):
    meta = json.load(open(path))
    if os.path.exists(os.path.join(sys.argv[1], meta["file"])):
        starts.append(meta["start_wal_file"])
print(min(starts) if starts else "")
PY
)
  [ -n "$oldest" ] || fail "no kept backup found; not cleaning the archive"
  "$(dirname "$0")/hearth-wal-archive.sh" cleanup --archive "$ARCHIVE" --keep-from "$oldest"
fi
