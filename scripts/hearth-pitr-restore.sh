#!/usr/bin/env bash
# Point-in-time recovery of the PostgreSQL cluster into a new data directory.
#
#   hearth-pitr-restore.sh --base DIR/base-<id>.json --archive DIR --data-dir NEW
#       [--target-time 'YYYY-MM-DD HH:MM:SS+00' | --target-latest]
#       [--passphrase-file FILE] [--bindir DIR]
#       [--port N --socket-dir DIR] [--no-archive] [--start]
#
# Refuses unless NEW is empty or absent. Checks the packed backup against
# its .json before decrypting, unpacks it, runs pg_verifybackup on the
# result, then configures recovery: restore_command fetches WAL with
# hearth-wal-archive.sh; recovery stops at --target-time (the last
# transaction committed at or before it) or replays everything with
# --target-latest; recovery_target_action = promote. A target the archive
# does not reach fails recovery rather than stopping early.
#
# --port/--socket-dir run the restored cluster beside the live one (local
# socket only), for a drill or to copy rows out. --no-archive turns WAL
# archiving off in the restored cluster, so a drill never writes into the
# archive. --start starts it with pg_ctl and waits until recovery ends and
# the cluster accepts writes.
#
# To replace a lost cluster, restore into the cluster's data directory
# path with neither --port nor --no-archive, start it as the postgres
# service, then run `hearth-control audit verify --anchor` with the newest
# anchor you hold.
set -euo pipefail

usage() { sed -n '2,25p' "$0"; exit 2; }

BASE="" ARCHIVE="" DATA="" TARGET="" LATEST=0 PASS="" BINDIR="" PORT="" SOCK="" NOARCHIVE=0 START=0
while [ $# -gt 0 ]; do
  case "$1" in
    --base) BASE="$2"; shift 2 ;;
    --archive) ARCHIVE="$2"; shift 2 ;;
    --data-dir) DATA="$2"; shift 2 ;;
    --target-time) TARGET="$2"; shift 2 ;;
    --target-latest) LATEST=1; shift ;;
    --passphrase-file) PASS="$2"; shift 2 ;;
    --bindir) BINDIR="$2"; shift 2 ;;
    --port) PORT="$2"; shift 2 ;;
    --socket-dir) SOCK="$2"; shift 2 ;;
    --no-archive) NOARCHIVE=1; shift ;;
    --start) START=1; shift ;;
    *) usage ;;
  esac
done
[ -n "$BASE" ] && [ -n "$ARCHIVE" ] && [ -n "$DATA" ] || usage
{ [ -n "$TARGET" ] && [ "$LATEST" = 0 ]; } || { [ -z "$TARGET" ] && [ "$LATEST" = 1 ]; } ||
  { echo "hearth-pitr-restore: give exactly one of --target-time and --target-latest" >&2; exit 2; }
{ [ -n "$PORT" ] && [ -n "$SOCK" ]; } || { [ -z "$PORT" ] && [ -z "$SOCK" ]; } ||
  { echo "hearth-pitr-restore: --port and --socket-dir go together" >&2; exit 2; }
fail() { echo "hearth-pitr-restore: $*" >&2; exit 1; }
if [ -z "$BINDIR" ]; then
  BINDIR=$(pg_config --bindir 2>/dev/null || true)
  [ -x "$BINDIR/pg_ctl" ] || BINDIR=$(ls -d /usr/lib/postgresql/*/bin 2>/dev/null | sort -V | tail -1)
fi
for tool in pg_verifybackup pg_ctl psql; do [ -x "$BINDIR/$tool" ] || fail "$BINDIR/$tool not found (give --bindir)"; done
for tool in zstd tar sha256sum python3; do command -v "$tool" >/dev/null || fail "$tool is required"; done
[ -f "$BASE" ] || fail "$BASE does not exist"
[ ! -e "$DATA" ] || [ -z "$(ls -A "$DATA")" ] || fail "$DATA is not empty"
here="$(cd "$(dirname "$0")" && pwd)"

read -r file want encrypted timeline start < <(python3 - "$BASE" <<'PY'
import json, sys
m = json.load(open(sys.argv[1]))
if m.get("format") != "hearth-pg-base/1":
    sys.exit(f"hearth-pitr-restore: unknown base backup format {m.get('format')!r}")
print(m["file"], m["sha256"], "1" if m.get("encryption") else "0", m["timeline"], m["start_wal_file"])
PY
)
[ -n "${file:-}" ] || fail "could not read $BASE"
packed="$(dirname "$BASE")/$file"
[ -f "$packed" ] || fail "$packed is missing"
[ "$(sha256sum "$packed" | cut -d' ' -f1)" = "$want" ] || fail "$packed does not match its manifest; refusing to restore"
if [ "$encrypted" = 1 ]; then [ -n "$PASS" ] || fail "the backup is encrypted; give --passphrase-file"; fi

umask 077
mkdir -p "$DATA"
chmod 700 "$DATA"
if [ "$encrypted" = 1 ]; then
  gpg --batch --quiet --pinentry-mode loopback --passphrase-file "$PASS" --decrypt "$packed" |
    zstd -q -d -c | tar -C "$DATA" -xf -
else
  zstd -q -d -c "$packed" | tar -C "$DATA" -xf -
fi
"$BINDIR/pg_verifybackup" --quiet "$DATA" || fail "pg_verifybackup refused the unpacked backup in $DATA"

fetch="$(printf '%q' "$here/hearth-wal-archive.sh") fetch --archive $(printf '%q' "$ARCHIVE")"
[ -z "$PASS" ] || fetch+=" --passphrase-file $(printf '%q' "$PASS")"
sq() { printf "'%s'" "${1//\'/\'\'}"; } # a postgresql.conf string
{
  echo
  echo "# Added by hearth-pitr-restore.sh from $(basename "$BASE")"
  echo "restore_command = $(sq "$fetch %f %p")"
  if [ -n "$TARGET" ]; then
    echo "recovery_target_time = $(sq "$TARGET")"
  fi
  echo "recovery_target_timeline = 'latest'"
  echo "recovery_target_action = 'promote'"
  if [ -n "$PORT" ]; then
    echo "port = $PORT"
    echo "listen_addresses = ''"
    echo "unix_socket_directories = $(sq "$SOCK")"
  fi
  [ "$NOARCHIVE" = 0 ] || echo "archive_mode = 'off'"
} >> "$DATA/postgresql.auto.conf"
: > "$DATA/recovery.signal"
# Packaged clusters (Debian/Ubuntu) keep their configuration outside the data
# directory, so the backup has none. Never copy it: it names the live data
# directory. A minimal local-only one lets the restored cluster start.
if [ ! -f "$DATA/postgresql.conf" ]; then
  echo "# Written by hearth-pitr-restore.sh: the backup had no postgresql.conf." > "$DATA/postgresql.conf"
  printf 'local all all peer\nlocal replication all peer\n' > "$DATA/pg_hba.conf"
  : > "$DATA/pg_ident.conf"
  echo "hearth-pitr-restore: the backup had no postgresql.conf; wrote a minimal local-only one (peer authentication)"
fi
echo "hearth-pitr-restore: $DATA holds base backup $(basename "$BASE" .json) (timeline $timeline, from $start), set to recover to ${TARGET:-the end of the archive}"

[ "$START" = 1 ] || exit 0
mkdir -p "$SOCK" 2>/dev/null || true
LC_ALL=C "$BINDIR/pg_ctl" -D "$DATA" -l "$DATA/restore.log" -w -t 600 start > /dev/null ||
  fail "the restored cluster did not start; see $DATA/restore.log"
conn="dbname=postgres${PORT:+ port=$PORT host=$SOCK}"
for _ in $(seq 600); do
  if [ "$("$BINDIR/psql" "$conn" -XAtc 'SELECT pg_is_in_recovery()' 2>/dev/null)" = f ]; then
    # PostgreSQL logs where it stopped, then the last transaction it kept.
    stop=$(grep -E 'recovery stopping' "$DATA/restore.log" | tail -1 | sed 's/^.*LOG: *//')
    [ -n "$stop" ] || stop=$(grep -E 'last completed transaction' "$DATA/restore.log" | tail -1 | sed 's/^.*LOG: *//')
    echo "hearth-pitr-restore: recovered and promoted${stop:+: $stop}"
    exit 0
  fi
  if ! "$BINDIR/pg_ctl" -D "$DATA" status > /dev/null 2>&1; then
    fail "recovery failed: $(grep -E 'FATAL|PANIC' "$DATA/restore.log" | grep -v 'not yet accepting connections' | tail -1)"
  fi
  sleep 1
done
fail "recovery did not finish within 10 minutes; see $DATA/restore.log"
