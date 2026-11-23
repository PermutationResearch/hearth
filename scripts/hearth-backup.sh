#!/usr/bin/env bash
# Back up one Hearth installation into a self-checking, encrypted set of files
# that can be copied off the host (C14).
#
#   scripts/hearth-backup.sh --database-url URL --pool POOL --out DIR \
#       --passphrase-file FILE [--control-state DIR] [--host-root DIR] \
#       [--config FILE]... [--keep-snapshot]
#
# What it takes, in this order:
#   1. PostgreSQL: one consistent `pg_dump --format=custom` of the control
#      plane (threads, approvals, ledger, people, grants, audit).
#   2. ZFS: one recursive, atomic snapshot `POOL@hearth-backup-<id>`, then a
#      replication stream each of POOL/images and POOL/machines. Running
#      machines are captured crash-consistent, as after a power loss.
#   3. Files: the control plane's state directory (CA, agent and control keys,
#      hosts), the host root's records and keys (not mnt/, tmp/, jails/), and
#      each --config file.
# Every artifact is encrypted with GnuPG (AES-256, passphrase from the file)
# and listed with its SHA-256 in manifest.json, which is checked again before
# the script reports success. Plain copies never stay on disk.
#
# PostgreSQL and ZFS share no transaction: the dump is taken before the
# snapshot, so a lifecycle operation between them can leave a machine whose
# disk is newer than its record. No machine runs after a restore. A record
# that still says running is corrected the next time the control plane asks
# its host (a start, a connection, the idle sweep); nothing is replayed.
#
# manifest.json also records the audit chain head as `audit_anchor`
# (SEQ:HEX). Keep a copy of it somewhere the database's owner cannot write:
# `hearth-control audit verify --anchor SEQ:HEX` then proves that nothing up
# to that row was rewritten. Run `hearth-control audit checkpoint` first (the
# systemd unit does) so the anchor fixes every thread's journal as well.
#
# Copy the whole output directory off the host (rsync, scp, object storage);
# this script does not send it anywhere. Keep the passphrase elsewhere.
set -euo pipefail

# A running machine's device cache is flushed before the snapshot, so the
# backup holds writes the guest was told were finished (scripts/lib/flush-devices.sh).
. "$(dirname "$0")/lib/flush-devices.sh"

usage() { sed -n '2,35p' "$0"; exit 2; }

DB="" POOL="" OUT="" PASS="" CONTROL="" HOST="" KEEP=0
CONFIGS=()
while [ $# -gt 0 ]; do
  case "$1" in
    --database-url) DB="$2"; shift 2 ;;
    --pool) POOL="$2"; shift 2 ;;
    --out) OUT="$2"; shift 2 ;;
    --passphrase-file) PASS="$2"; shift 2 ;;
    --control-state) CONTROL="$2"; shift 2 ;;
    --host-root) HOST="$2"; shift 2 ;;
    --config) CONFIGS+=("$2"); shift 2 ;;
    --keep-snapshot) KEEP=1; shift ;;
    *) usage ;;
  esac
done
[ -n "$DB" ] && [ -n "$POOL" ] && [ -n "$OUT" ] && [ -n "$PASS" ] || usage
[ -r "$PASS" ] && [ -s "$PASS" ] || { echo "hearth-backup: passphrase file $PASS is missing or empty" >&2; exit 2; }
for tool in pg_dump psql zfs gpg sha256sum tar python3; do
  command -v "$tool" >/dev/null || { echo "hearth-backup: $tool is required" >&2; exit 2; }
done

id=$(date -u +%Y%m%dT%H%M%SZ)
snap="hearth-backup-$id"
dest="$OUT/hearth-backup-$id"
umask 077
mkdir -p "$OUT"
mkdir "$dest"
plain=$(mktemp -d "$dest/.plain-XXXXXX")
snapshotted=0
finish() {
  status=$?
  rm -rf "$plain"
  if [ "$snapshotted" = 1 ] && [ "$KEEP" = 0 ]; then
    zfs destroy -r "$POOL@$snap" 2>/dev/null || echo "hearth-backup: could not remove snapshot $POOL@$snap" >&2
  fi
  if [ "$status" != 0 ]; then
    echo "hearth-backup: failed; $dest is incomplete and must not be used" >&2
    : > "$dest/INCOMPLETE"
  fi
}
trap finish EXIT

encrypt() { # encrypt <plain file> <name>
  gpg --batch --yes --quiet --pinentry-mode loopback --passphrase-file "$PASS" \
    --symmetric --cipher-algo AES256 --output "$dest/$2.gpg" "$1"
  rm -f "$1"
}

# 1. PostgreSQL. Serializable deferrable: a snapshot no concurrent write can
#    make inconsistent. The audit chain head is read first, so the dump holds
#    the anchored row; the manifest keeps it off the host (migration 27).
schema=$(psql "$DB" -XAtc "SELECT coalesce(max(version), 0) FROM schema_migrations")
anchor=$(psql "$DB" -XAtc "SELECT CASE WHEN to_regclass('public.audit_chain_head') IS NULL THEN ''
  ELSE (SELECT seq || ':' || encode(hash, 'hex') FROM audit_chain_head) END")
pg_dump --format=custom --serializable-deferrable --no-owner --file "$plain/database.dump" "$DB"
encrypt "$plain/database.dump" database.dump

# 2. ZFS: one atomic recursive snapshot, then a stream per tree.
datasets=()
for tree in images machines; do
  if zfs list -H -o name "$POOL/$tree" >/dev/null 2>&1; then datasets+=("$tree"); fi
done
flush_device_tree "$POOL/machines"
zfs snapshot -r "$POOL@$snap"
snapshotted=1
for tree in "${datasets[@]}"; do
  zfs send -R "$POOL/$tree@$snap" > "$plain/$tree.zstream"
  encrypt "$plain/$tree.zstream" "$tree.zstream"
done
zfs list -H -p -r -t volume,filesystem -o name,volsize,used "$POOL" > "$plain/datasets.tsv"

# 3. Files.
if [ -n "$CONTROL" ]; then
  tar -C "$CONTROL" -cf "$plain/control-state.tar" .
  encrypt "$plain/control-state.tar" control-state.tar
fi
if [ -n "$HOST" ]; then
  tar -C "$HOST" --exclude=./mnt --exclude=./tmp --exclude=./jails -cf "$plain/host-root.tar" .
  encrypt "$plain/host-root.tar" host-root.tar
fi
if [ "${#CONFIGS[@]}" -gt 0 ]; then
  mkdir "$plain/config"
  for file in "${CONFIGS[@]}"; do cp -p -- "$file" "$plain/config/$(basename -- "$file")"; done
  tar -C "$plain/config" -cf "$plain/config.tar" .
  rm -rf "$plain/config"
  encrypt "$plain/config.tar" config.tar
fi

# The manifest: what was taken, from where, and every artifact's hash.
python3 - "$dest" "$id" "$POOL" "$schema" "$plain/datasets.tsv" "$anchor" <<'PY'
import hashlib, json, os, socket, subprocess, sys
dest, backup_id, pool, schema, datasets, anchor = sys.argv[1:]
def sha(path):
    h = hashlib.sha256()
    with open(path, "rb") as f:
        for block in iter(lambda: f.read(1 << 20), b""):
            h.update(block)
    return h.hexdigest()
rows = [line.split("\t") for line in open(datasets).read().splitlines() if line]
manifest = {
    "format": "hearth-backup/1",
    "id": backup_id,
    "host": socket.gethostname(),
    "pool": pool,
    "snapshot": f"hearth-backup-{backup_id}",
    "schema_version": int(schema),
    "audit_anchor": anchor or None,
    "encryption": "gpg-symmetric-aes256",
    "datasets": [{"name": r[0], "volsize": r[1], "used": r[2]} for r in rows],
    "artifacts": {
        name: {"sha256": sha(os.path.join(dest, name)), "bytes": os.path.getsize(os.path.join(dest, name))}
        for name in sorted(os.listdir(dest)) if name.endswith(".gpg")
    },
    "tools": {
        "pg_dump": subprocess.run(["pg_dump", "--version"], capture_output=True, text=True).stdout.strip(),
        "zfs": subprocess.run(["zfs", "version"], capture_output=True, text=True).stdout.split("\n")[0],
    },
}
with open(os.path.join(dest, "manifest.json"), "w") as f:
    json.dump(manifest, f, indent=2, sort_keys=True)
    f.write("\n")
PY
rm -f "$plain/datasets.tsv"

# Read everything back before calling it done.
python3 - "$dest" <<'PY'
import hashlib, json, os, sys
dest = sys.argv[1]
manifest = json.load(open(os.path.join(dest, "manifest.json")))
for name, want in manifest["artifacts"].items():
    h = hashlib.sha256()
    with open(os.path.join(dest, name), "rb") as f:
        for block in iter(lambda: f.read(1 << 20), b""):
            h.update(block)
    if h.hexdigest() != want["sha256"]:
        sys.exit(f"hearth-backup: {name} does not match its manifest entry")
PY
echo "hearth-backup: $dest ($(du -sh "$dest" | cut -f1)), schema $schema, audit anchor ${anchor:-none}, snapshot $POOL@$snap$([ "$KEEP" = 1 ] && echo ' kept' || echo ' removed')"
