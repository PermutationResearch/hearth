#!/usr/bin/env bash
# Point-in-time recovery acceptance with a throwaway PostgreSQL cluster.
#
#   scripts/smoke-pitr.sh --hearth-control PATH
#
# A cluster archives WAL through hearth-wal-archive.sh (encrypted). It is
# given the Hearth schema and audit rows, a base backup, more rows, then a
# destructive change (the audit table dropped). Recovery to the moment
# before that change must return every row written before it, none of the
# change, a promoted cluster on a new timeline, and hash chains that verify
# against the anchor taken before the disaster.
#
# Also checks: archived WAL is not readable without the passphrase; a
# segment pushed again with the same content succeeds, and with different
# content is refused without changing the archive; a tampered base backup
# and a non-empty target are refused; retention keeps N base backups and
# removes only the WAL older than the oldest kept one.
#
# Runs as an ordinary user with PostgreSQL 16 server binaries, zstd and
# gpg; no root. Everything it creates is removed at the end.
set -euo pipefail

BIN=""
while [ $# -gt 0 ]; do
  case "$1" in
    --hearth-control) BIN="$2"; shift 2 ;;
    *) sed -n '2,20p' "$0"; exit 2 ;;
  esac
done
[ -x "$BIN" ] || { sed -n '2,20p' "$0"; exit 2; }
here="$(cd "$(dirname "$0")" && pwd)"
BINDIR=$(ls -d /usr/lib/postgresql/*/bin 2>/dev/null | sort -V | tail -1)
[ -x "$BINDIR/initdb" ] || BINDIR=$(pg_config --bindir)
export PATH="$BINDIR:$PATH" LC_ALL=C
tag=$(od -An -N3 -tx1 /dev/urandom | tr -d ' \n')
work=$(mktemp -d)
# Unix socket paths are limited to ~103 bytes: keep them short.
sock1="/tmp/hp1-$tag" sock2="/tmp/hp2-$tag"
port1=$((54000 + RANDOM % 900)) port2=$((55000 + RANDOM % 900))
mkdir -p "$sock1" "$sock2"
pass=0 failed=0
check() { if "${@:2}"; then echo "ok   $1"; pass=$((pass + 1)); else echo "FAIL $1"; failed=$((failed + 1)); fi; }
cleanup() {
  pg_ctl -D "$work/live" -m immediate stop >/dev/null 2>&1 || true
  pg_ctl -D "$work/restored" -m immediate stop >/dev/null 2>&1 || true
  rm -rf "$work" "$sock1" "$sock2"
}
trap cleanup EXIT

head -c 32 /dev/urandom | base64 > "$work/pass"; chmod 600 "$work/pass"
archive="$work/wal" bases="$work/base"
initdb -D "$work/live" -A trust -U "$(id -un)" > /dev/null
cat >> "$work/live/postgresql.auto.conf" <<CONF
port = $port1
listen_addresses = ''
unix_socket_directories = '$sock1'
wal_level = replica
archive_mode = on
archive_command = '$here/hearth-wal-archive.sh push --archive $archive --passphrase-file $work/pass %p %f'
CONF
pg_ctl -D "$work/live" -l "$work/live.log" -w start > /dev/null
live="host=$sock1 port=$port1"
sql() { psql "$live dbname=hearth" -XAtqc "$1"; }
createdb -h "$sock1" -p "$port1" hearth
printf 'state_dir = "%s"\ndatabase_url = "%s dbname=hearth"\n' "$work/state" "$live" > "$work/live.toml"
"$BIN" --config "$work/live.toml" migrate > /dev/null
sql "INSERT INTO audit_events (actor_kind, action, outcome, detail)
     SELECT 'system', 'smoke.before-base', 'ok', jsonb_build_object('n', g) FROM generate_series(1, 50) g"
archived() { # wait until the current segment is in the archive
  local seg
  seg=$(psql "$live dbname=postgres" -XAtqc "SELECT pg_walfile_name(pg_switch_wal())")
  for _ in $(seq 100); do
    [ -e "$archive/$seg.zst.gpg" ] && return 0
    sleep 0.2
  done
  echo "segment $seg was never archived" >&2; return 1
}
archived

"$here/hearth-pg-basebackup.sh" --dbname "$live dbname=postgres" --out "$bases" \
  --passphrase-file "$work/pass" --keep 2 --archive "$archive" > "$work/base1.log"
first_base=$(ls "$bases"/base-*.json)
check "a base backup is taken and verified with pg_verifybackup" grep -q 'hearth-pg-basebackup: .*base-.*start' "$work/base1.log"

sql "INSERT INTO audit_events (actor_kind, action, outcome, detail)
     SELECT 'system', 'smoke.after-base', 'ok', jsonb_build_object('n', g) FROM generate_series(1, 25) g"
anchor=$("$BIN" --config "$work/live.toml" audit checkpoint)
good=$(psql "$live dbname=postgres" -XAtqc "SELECT to_char(clock_timestamp() AT TIME ZONE 'UTC', 'YYYY-MM-DD HH24:MI:SS.US') || '+00'")
sleep 1.2
# The disaster: an owner drops the audit log.
sql "SET client_min_messages = warning; DROP TABLE audit_events CASCADE"
archived

no_plaintext() { ! zstd -q -d -c "$archive"/*.zst.gpg >/dev/null 2>&1 && ! grep -rqa 'smoke.after-base' "$archive"; }
check "archived WAL is encrypted (no readable rows, not plain zstd)" no_plaintext
seg=$(ls "$archive" | grep -E '^[0-9A-F]{24}\.zst\.gpg$' | head -1); seg=${seg%.zst.gpg}
"$here/hearth-wal-archive.sh" fetch --archive "$archive" --passphrase-file "$work/pass" "$seg" "$work/seg"
same_again() { "$here/hearth-wal-archive.sh" push --archive "$archive" --passphrase-file "$work/pass" "$work/seg" "$seg"; }
check "pushing an archived segment again with the same content succeeds" same_again
before=$(sha256sum "$archive/$seg.zst.gpg")
head -c 16777216 /dev/urandom > "$work/other"
refuses_other() {
  ! "$here/hearth-wal-archive.sh" push --archive "$archive" --passphrase-file "$work/pass" "$work/other" "$seg" 2>/dev/null &&
    [ "$(sha256sum "$archive/$seg.zst.gpg")" = "$before" ]
}
check "different content under an archived name is refused, the archive unchanged" refuses_other
check "a missing segment fetches as 'not found' (exit 1)" \
  bash -c '! "$1" fetch --archive "$2" FFFFFFFFFFFFFFFFFFFFFFFF "$3/x"' _ "$here/hearth-wal-archive.sh" "$archive" "$work"

# Refusals before anything is written.
mkdir -p "$work/tampered"
cp "$bases"/* "$work/tampered/"
tampered_file="$work/tampered/$(basename "$(ls "$bases"/base-*.tar.zst.gpg)")"
printf '\x00' | dd of="$tampered_file" bs=1 seek=4096 conv=notrunc status=none
refuses_tampered() {
  ! "$here/hearth-pitr-restore.sh" --base "$work/tampered/$(basename "$first_base")" --archive "$archive" \
    --data-dir "$work/never" --target-latest --passphrase-file "$work/pass" 2>/dev/null && [ ! -e "$work/never" ]
}
check "a tampered base backup is refused before unpacking" refuses_tampered
mkdir -p "$work/occupied"; echo x > "$work/occupied/file"
check "a non-empty target directory is refused" \
  bash -c '! "$1" --base "$2" --archive "$3" --data-dir "$4" --target-latest --passphrase-file "$5" 2>/dev/null' \
  _ "$here/hearth-pitr-restore.sh" "$first_base" "$archive" "$work/occupied" "$work/pass"

# Recover to the moment before the disaster.
"$here/hearth-pitr-restore.sh" --base "$first_base" --archive "$archive" --data-dir "$work/restored" \
  --target-time "$good" --passphrase-file "$work/pass" --port "$port2" --socket-dir "$sock2" \
  --no-archive --start > "$work/restore.log"
restored="host=$sock2 port=$port2"
rsql() { psql "$restored dbname=hearth" -XAtqc "$1"; }
check "recovery stopped before the disaster and promoted" grep -q 'recovered and promoted: recovery stopping before commit' "$work/restore.log"
rows_back() {
  [ "$(rsql "SELECT count(*) FROM audit_events WHERE action = 'smoke.before-base'")" = 50 ] &&
    [ "$(rsql "SELECT count(*) FROM audit_events WHERE action = 'smoke.after-base'")" = 25 ]
}
check "every row written before the target is back, including those after the base backup" rows_back
check "the restored cluster accepts writes on a new timeline" \
  test "$(psql "$restored dbname=postgres" -XAtqc "SELECT pg_is_in_recovery()::text || ' ' || substr(pg_walfile_name(pg_current_wal_lsn()), 1, 8)")" = "false 00000002"
printf 'state_dir = "%s"\ndatabase_url = "%s dbname=hearth"\n' "$work/state2" "$restored" > "$work/restored.toml"
check "the restored hash chains verify against the anchor taken before the disaster" \
  bash -c '"$1" --config "$2" audit verify --anchor "$3" | grep -q "both chains verified"' _ "$BIN" "$work/restored.toml" "$anchor"
check "the drill wrote nothing into the archive (archiving off in the restored cluster)" \
  bash -c '! ls "$1" | grep -q "^00000002"' _ "$archive"

# Retention: three backups with --keep 2.
for n in 2 3; do
  sleep 1
  sql "SELECT 1" > /dev/null 2>&1 || true
  psql "$live dbname=postgres" -XAtqc "CREATE TABLE IF NOT EXISTS churn$n AS SELECT g FROM generate_series(1, 20000) g" > /dev/null
  archived
  "$here/hearth-pg-basebackup.sh" --dbname "$live dbname=postgres" --out "$bases" \
    --passphrase-file "$work/pass" --keep 2 --archive "$archive" > "$work/base$n.log"
done
retention() {
  local kept oldest older
  kept=$(ls "$bases"/base-*.json | wc -l)
  oldest=$(python3 -c 'import glob,json,sys; print(min(json.load(open(p))["start_wal_file"] for p in glob.glob(sys.argv[1] + "/base-*.json")))' "$bases")
  older=$(ls "$archive" | grep -E '^[0-9A-F]{24}\.zst\.gpg$' | awk -v o="$oldest" 'substr($0, 1, 24) < o' | wc -l)
  [ "$kept" = 2 ] && [ ! -e "$first_base" ] && [ "$older" = 0 ] && [ -e "$archive/$oldest.zst.gpg" ]
}
check "retention keeps 2 base backups and removes only WAL older than the oldest kept" retention

echo "smoke-pitr: $pass passed, $failed failed"
[ "$failed" = 0 ]
