#!/usr/bin/env bash
# Restore a hearth-backup.sh set onto a clean host (C14).
#
#   scripts/hearth-restore.sh --backup DIR --database-url URL --pool POOL \
#       --passphrase-file FILE [--control-state DIR] [--host-root DIR] \
#       [--config-dir DIR]
#
# Refuses unless every target is empty: the database has no tables, POOL has
# no images/ or machines/, and each directory is empty or absent. It checks
# every artifact against manifest.json before decrypting anything, then
# restores the database, receives the ZFS streams (unmounted), and unpacks the
# files. Plain copies are removed as it goes.
#
# Afterwards, configure hearth-host with POOL and the host root, and the
# control plane with the database URL and state directory, then start them.
# No machine is running on the new host: start each one when you choose. The
# machine records keep the state they had at the dump. One that says running
# is corrected the next time the control plane asks its host (a start, a
# connection, the idle sweep); there is no separate reconciler. Nothing is
# replayed.
set -euo pipefail

usage() { sed -n '2,20p' "$0"; exit 2; }

BACKUP="" DB="" POOL="" PASS="" CONTROL="" HOST="" CONFIG=""
while [ $# -gt 0 ]; do
  case "$1" in
    --backup) BACKUP="$2"; shift 2 ;;
    --database-url) DB="$2"; shift 2 ;;
    --pool) POOL="$2"; shift 2 ;;
    --passphrase-file) PASS="$2"; shift 2 ;;
    --control-state) CONTROL="$2"; shift 2 ;;
    --host-root) HOST="$2"; shift 2 ;;
    --config-dir) CONFIG="$2"; shift 2 ;;
    *) usage ;;
  esac
done
[ -n "$BACKUP" ] && [ -n "$DB" ] && [ -n "$POOL" ] && [ -n "$PASS" ] || usage
for tool in pg_restore psql zfs gpg tar python3; do
  command -v "$tool" >/dev/null || { echo "hearth-restore: $tool is required" >&2; exit 2; }
done
fail() { echo "hearth-restore: $*" >&2; exit 1; }
[ -f "$BACKUP/manifest.json" ] || fail "$BACKUP has no manifest.json"
[ ! -e "$BACKUP/INCOMPLETE" ] || fail "$BACKUP is marked INCOMPLETE: its backup did not finish"

# Every artifact must match before anything is decrypted or written.
python3 - "$BACKUP" <<'PY'
import hashlib, json, os, sys
dest = sys.argv[1]
manifest = json.load(open(os.path.join(dest, "manifest.json")))
if manifest.get("format") != "hearth-backup/1":
    sys.exit(f"hearth-restore: unknown backup format {manifest.get('format')!r}")
present = sorted(n for n in os.listdir(dest) if n.endswith(".gpg"))
if present != sorted(manifest["artifacts"]):
    sys.exit(f"hearth-restore: artifacts {present} differ from the manifest {sorted(manifest['artifacts'])}")
for name, want in manifest["artifacts"].items():
    h = hashlib.sha256()
    with open(os.path.join(dest, name), "rb") as f:
        for block in iter(lambda: f.read(1 << 20), b""):
            h.update(block)
    if h.hexdigest() != want["sha256"]:
        sys.exit(f"hearth-restore: {name} does not match its manifest entry; refusing to restore")
PY
has() { [ -f "$BACKUP/$1.gpg" ]; }

# Targets must be empty: a restore never merges into, or overwrites, a live install.
tables=$(psql "$DB" -XAtc "SELECT count(*) FROM pg_tables WHERE schemaname = 'public'")
[ "$tables" = 0 ] || fail "the target database already has $tables tables"
zpool list -H -o name "${POOL%%/*}" >/dev/null 2>&1 || fail "pool ${POOL%%/*} does not exist"
for tree in images machines; do
  ! zfs list -H -o name "$POOL/$tree" >/dev/null 2>&1 || fail "$POOL/$tree already exists"
done
empty_dir() { [ ! -e "$1" ] || [ -z "$(ls -A "$1")" ]; }
for pair in "control-state:$CONTROL" "host-root:$HOST" "config:$CONFIG"; do
  name=${pair%%:*} dir=${pair#*:}
  if has "$name.tar"; then
    [ -n "$dir" ] || fail "the backup has $name; give its target directory"
    empty_dir "$dir" || fail "$dir is not empty"
  fi
done

umask 077
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
decrypt() { # decrypt <artifact> -> path of the plain copy
  gpg --batch --quiet --pinentry-mode loopback --passphrase-file "$PASS" \
    --output "$work/$1" --decrypt "$BACKUP/$1.gpg" || fail "could not decrypt $1 (wrong passphrase?)"
  echo "$work/$1"
}

plain=$(decrypt database.dump)
# The anchored audit row must be in the dump with the hash the manifest kept
# (migration 27), checked before anything is written. `hearth-control audit
# verify --anchor` afterwards recomputes the whole chain.
anchor=$(python3 -c 'import json,sys; print(json.load(open(sys.argv[1])).get("audit_anchor") or "")' "$BACKUP/manifest.json")
if [ -n "$anchor" ]; then
  pg_restore --data-only --table=audit_events --file=- "$plain" | python3 -c '
import re, sys
seq, want = sys.argv[1].split(":", 1)
if not seq.isdigit() or not re.fullmatch("[0-9a-f]{64}", want):
    sys.exit(f"hearth-restore: manifest audit_anchor {sys.argv[1]} is malformed")
if seq == "0":
    found = "0" * 64  # an empty log: the genesis hash
else:
    found, columns, done = None, None, False
    for line in sys.stdin:  # read to the end: pg_restore must not see a closed pipe
        line = line.rstrip("\n")
        if done:
            continue
        if columns is None:
            m = re.match(r"COPY public\.audit_events \((.*)\) FROM stdin;$", line)
            if m:
                columns = [c.strip().strip(chr(34)) for c in m.group(1).split(",")]
            continue
        if line == "\\.":
            done = True
            continue
        row = dict(zip(columns, line.split("\t")))
        if row.get("chain_seq") == seq:
            found = row["hash"].removeprefix("\\\\x")
if found != want:
    sys.exit(f"hearth-restore: audit row {seq} in the dump does not match the manifest anchor; refusing to restore")
' "$anchor" || { rm -f "$plain"; exit 1; }
fi
pg_restore --no-owner --exit-on-error --dbname "$DB" "$plain"
rm -f "$plain"
restored=$(psql "$DB" -XAtc "SELECT coalesce(max(version), 0) FROM schema_migrations")
want=$(python3 -c 'import json,sys; print(json.load(open(sys.argv[1]))["schema_version"])' "$BACKUP/manifest.json")
[ "$restored" = "$want" ] || fail "restored schema $restored, the backup says $want"

for tree in images machines; do
  has "$tree.zstream" || continue
  plain=$(decrypt "$tree.zstream")
  zfs receive -u "$POOL/$tree" < "$plain"
  rm -f "$plain"
done

for pair in "control-state:$CONTROL" "host-root:$HOST" "config:$CONFIG"; do
  name=${pair%%:*} dir=${pair#*:}
  has "$name.tar" || continue
  plain=$(decrypt "$name.tar")
  mkdir -p "$dir"
  tar -C "$dir" -xpf "$plain"
  rm -f "$plain"
done

echo "hearth-restore: restored backup $(python3 -c 'import json,sys; print(json.load(open(sys.argv[1]))["id"])' "$BACKUP/manifest.json"), schema $restored, into $POOL"
[ -z "$anchor" ] || echo "hearth-restore: verify the history with: hearth-control audit verify --anchor $anchor"
