#!/usr/bin/env bash
# Off-host artifact copy acceptance (hearth-offsite.sh) against a local
# destination directory standing in for the other host.
#
#   scripts/smoke-offsite.sh
#
# Artifacts have the real layouts: backup sets with manifest.json (one
# finished, one INCOMPLETE, one still writing), pg base backups with their
# .json, WAL archive files plus a temporary one. Checks: only finished
# artifacts are sent, owner-only modes, each set verified against its
# manifest and marked; a second run sends nothing; a file corrupted here
# is not copied over the good one there, and --verify-all reports it; a
# file corrupted there is reported; destination retention keeps N and
# removes only the WAL older than the oldest kept base backup. Needs
# rsync, sha256sum, python3. Everything is removed at the end.
set -euo pipefail

[ $# = 0 ] || { sed -n '2,15p' "$0"; exit 2; }
here="$(cd "$(dirname "$0")" && pwd)"
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
pass=0 failed=0
check() { if "${@:2}"; then echo "ok   $1"; pass=$((pass + 1)); else echo "FAIL $1"; failed=$((failed + 1)); fi; }
umask 077
b="$work/backups" p="$work/pg" w="$work/wal" d="$work/dest"
mkdir -p "$b" "$p" "$w"

backup_set() { # backup_set <id> [INCOMPLETE]
  local dir="$b/hearth-backup-$1"
  mkdir "$dir"
  head -c 70000 /dev/urandom > "$dir/database.dump.gpg"
  head -c 90000 /dev/urandom > "$dir/machines.zstream.gpg"
  python3 - "$dir" "$1" <<'PY'
import hashlib, json, os, sys
dest, backup_id = sys.argv[1:]
arts = {n: {"sha256": hashlib.sha256(open(os.path.join(dest, n), "rb").read()).hexdigest(),
            "bytes": os.path.getsize(os.path.join(dest, n))} for n in sorted(os.listdir(dest)) if n.endswith(".gpg")}
json.dump({"format": "hearth-backup/1", "id": backup_id, "artifacts": arts}, open(os.path.join(dest, "manifest.json"), "w"))
PY
  [ "${2:-}" != INCOMPLETE ] || : > "$dir/INCOMPLETE"
}
base_backup() { # base_backup <id> <start segment>
  head -c 120000 /dev/urandom > "$p/base-$1.tar.zst.gpg"
  python3 - "$p" "$1" "$2" <<'PY'
import hashlib, json, os, sys
d, i, start = sys.argv[1:]
f = f"base-{i}.tar.zst.gpg"
json.dump({"format": "hearth-pg-base/1", "id": i, "file": f, "start_wal_file": start,
           "sha256": hashlib.sha256(open(os.path.join(d, f), "rb").read()).hexdigest()},
          open(os.path.join(d, f"base-{i}.json"), "w"))
PY
}
backup_set 20261020T010000Z
backup_set 20261020T020000Z INCOMPLETE
mkdir "$b/hearth-backup-20261020T030000Z"; mkdir "$b/hearth-backup-20261020T030000Z/.plain-abc"
head -c 1000 /dev/urandom > "$b/hearth-backup-20261020T030000Z/database.dump.gpg"
base_backup 20261020T010000Z 000000010000000000000003
for n in 1 2 3 4 5 6; do head -c 30000 /dev/urandom > "$w/00000001000000000000000$n.zst.gpg"; done
head -c 30000 /dev/urandom > "$w/00000002.history.zst.gpg"
head -c 100 /dev/urandom > "$w/.incoming-000000010000000000000007.abc.zst.gpg"

offsite() { "$here/hearth-offsite.sh" --dest "$d" --backups "$b" --pg-base "$p" --wal "$w" "$@"; }
if offsite --status "$work/status.json" > "$work/run1.log" 2>&1; then run1=0; else run1=$?; fi
only_finished() {
  [ "$run1" = 0 ] && [ -f "$d/backups/hearth-backup-20261020T010000Z/.offsite-verified" ] &&
    [ ! -e "$d/backups/hearth-backup-20261020T020000Z" ] && [ ! -e "$d/backups/hearth-backup-20261020T030000Z" ] &&
    [ -f "$d/pg-base/base-20261020T010000Z.tar.zst.gpg" ] && [ "$(ls "$d/wal" | wc -l)" = 7 ] &&
    ! ls -A "$d/wal" | grep -q incoming
}
check "only finished sets, base backups and archived WAL are sent; sets verified and marked" only_finished
modes() { [ -z "$(find "$d" -type f ! -perm 600)" ] && [ -z "$(find "$d" -mindepth 1 -type d ! -perm 700)" ]; }
check "everything at the destination is owner-only" modes
check "the status file counts what was sent and verified" \
  python3 -c 'import json,sys; s=json.load(open(sys.argv[1])); sys.exit(0 if s["sent"] == 12 and s["problems"] == 0 and s["verified"] >= 10 else 1)' "$work/status.json"
check "a second run sends nothing" bash -c '"$@" | grep -q "^hearth-offsite: 0 files sent"' _ "$here/hearth-offsite.sh" --dest "$d" --backups "$b" --pg-base "$p" --wal "$w"

good=$(sha256sum < "$d/wal/000000010000000000000004.zst.gpg")
head -c 30000 /dev/urandom > "$w/000000010000000000000004.zst.gpg"
# Same size; a clearly newer time, so a plain rsync would send it.
touch -d "@$(( $(date +%s) + 3600 ))" "$w/000000010000000000000004.zst.gpg"
if offsite --verify-all > "$work/run3.log" 2>&1; then run3=0; else run3=$?; fi
local_corruption() {
  [ "$run3" != 0 ] && [ "$(sha256sum < "$d/wal/000000010000000000000004.zst.gpg")" = "$good" ] &&
    grep -q 'wal: the destination differs from this host' "$work/run3.log"
}
check "a file changed here never replaces the copy there, and --verify-all reports it" local_corruption

printf '\x00' | dd of="$d/backups/hearth-backup-20261020T010000Z/database.dump.gpg" bs=1 seek=10 conv=notrunc status=none
if "$here/hearth-offsite.sh" --dest "$d" --backups "$b" --verify-all > "$work/run4.log" 2>&1; then run4=0; else run4=$?; fi
check "a set changed at the destination fails --verify-all" \
  bash -c '[ "$1" != 0 ] && grep -q "hearth-backup-20261020T010000Z does not match its manifest" "$2"' _ "$run4" "$work/run4.log"

# Destination retention.
backup_set 20261020T040000Z
base_backup 20261020T040000Z 000000010000000000000005
"$here/hearth-offsite.sh" --dest "$d" --backups "$b" --pg-base "$p" --keep-backups 1 --keep-pg-base 1 > /dev/null
retention() {
  [ "$(ls -d "$d"/backups/hearth-backup-* | wc -l)" = 1 ] && [ -d "$d/backups/hearth-backup-20261020T040000Z" ] &&
    [ "$(ls "$d"/pg-base/base-*.json)" = "$d/pg-base/base-20261020T040000Z.json" ] &&
    [ ! -e "$d/wal/000000010000000000000004.zst.gpg" ] && [ -e "$d/wal/000000010000000000000005.zst.gpg" ] &&
    [ -e "$d/wal/00000002.history.zst.gpg" ]
}
check "destination retention keeps N, and WAL from the oldest kept base backup on" retention

echo "smoke-offsite: $pass passed, $failed failed"
[ "$failed" = 0 ]
