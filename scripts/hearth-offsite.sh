#!/usr/bin/env bash
# Copy Hearth's recovery artifacts off the host, append-only, and check them
# where they land.
#
#   scripts/hearth-offsite.sh --dest PATH [--ssh USER@HOST]
#       [--backups DIR] [--pg-base DIR] [--wal DIR]
#       [--keep-backups N] [--keep-pg-base N] [--verify-all] [--status FILE]
#
# What goes, into DEST/backups, DEST/pg-base and DEST/wal:
#   --backups  finished hearth-backup.sh sets (any marked INCOMPLETE stay)
#   --pg-base  hearth-pg-basebackup.sh backups (.json plus its packed file)
#   --wal      the hearth-wal-archive.sh archive
# Temporary files of a run still writing are skipped.
#
# Append-only: a file already at the destination is never replaced. A file
# corrupted or replaced here therefore cannot spoil the copy there. Each
# file sent is read back at the destination and must match. A backup set
# also has to match its own manifest; only then does the set get
# DEST/backups/<set>/.offsite-verified. --verify-all checks everything
# already at the destination the same way.
#
# Retention at the destination is off unless asked for: --keep-backups and
# --keep-pg-base keep the newest N there. With --keep-pg-base, WAL older
# than the oldest base backup kept there is removed there too. Give the
# destination account no right to delete when you rely on it as the copy
# an attacker on this host cannot reach.
#
# Over --ssh it needs rsync, sha256sum and python3 on the other host.
# Exits non-zero if anything failed to copy or verify.
set -euo pipefail

usage() { sed -n '2,30p' "$0"; exit 2; }

DEST="" SSH="" BACKUPS="" PGBASE="" WAL="" KEEP_BACKUPS="" KEEP_PGBASE="" VERIFY_ALL=0 STATUS=""
while [ $# -gt 0 ]; do
  case "$1" in
    --dest) DEST="$2"; shift 2 ;;
    --ssh) SSH="$2"; shift 2 ;;
    --backups) BACKUPS="$2"; shift 2 ;;
    --pg-base) PGBASE="$2"; shift 2 ;;
    --wal) WAL="$2"; shift 2 ;;
    --keep-backups) KEEP_BACKUPS="$2"; shift 2 ;;
    --keep-pg-base) KEEP_PGBASE="$2"; shift 2 ;;
    --verify-all) VERIFY_ALL=1; shift ;;
    --status) STATUS="$2"; shift 2 ;;
    *) usage ;;
  esac
done
[ -n "$DEST" ] || usage
[ -n "$BACKUPS$PGBASE$WAL" ] || { echo "hearth-offsite: give at least one of --backups, --pg-base, --wal" >&2; exit 2; }
for n in "$KEEP_BACKUPS" "$KEEP_PGBASE"; do
  case "$n" in '') ;; *[!0-9]* | 0) echo "hearth-offsite: --keep-* must be positive numbers" >&2; exit 2 ;; esac
done
for tool in rsync sha256sum python3 flock; do
  command -v "$tool" >/dev/null || { echo "hearth-offsite: $tool is required" >&2; exit 2; }
done

remote() { # remote <command...> on the destination host
  if [ -n "$SSH" ]; then ssh -o BatchMode=yes "$SSH" -- "$(printf '%q ' "$@")"; else "$@"; fi
}
target() { if [ -n "$SSH" ]; then echo "$SSH:$1"; else echo "$1"; fi; }
rsync_ssh=()
[ -z "$SSH" ] || rsync_ssh=(-e "ssh -o BatchMode=yes")

lock="${TMPDIR:-/tmp}/hearth-offsite-$(printf '%s' "$SSH:$DEST" | sha256sum | cut -c1-16).lock"
exec 9>"$lock"
flock -n 9 || { echo "hearth-offsite: another copy to $DEST is in progress" >&2; exit 0; }

work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
failed=0 sent=0 checked=0
problem() { echo "hearth-offsite: $*" >&2; failed=$((failed + 1)); }

# copy <local dir> <dest subdir> <rsync filter args...>: sends what is not
# there yet, prints the relative paths it sent.
copy() {
  local from=$1 to=$2; shift 2
  remote mkdir -p "$DEST/$to"
  rsync -rt --ignore-existing --partial-dir=.rsync-partial --chmod=Du=rwx,Dgo=,Fu=rw,Fgo= \
    --out-format='%n' ${rsync_ssh[@]+"${rsync_ssh[@]}"} "$@" "$from/" "$(target "$DEST/$to/")" |
    grep -v '/$' || true
}

# verify <dest subdir> <local dir> <relative paths file>: the destination's
# bytes must equal this host's.
verify_same() {
  local to=$1 from=$2 list=$3 sums
  [ -s "$list" ] || return 0
  sums="$work/sums"
  (cd "$from" && tr '\n' '\0' < "$list" | xargs -0 sha256sum) > "$sums"
  if ! remote bash -c 'cd "$1" && sha256sum --quiet -c -' _ "$DEST/$to" < "$sums" > "$work/verify.out" 2>&1; then
    problem "$to: the destination differs from this host: $(tr '\n' ' ' < "$work/verify.out")"
    return 1
  fi
  checked=$((checked + $(wc -l < "$list")))
}

# A backup set at the destination must match its own manifest.
verify_set() { # verify_set <set name>
  local set=$1
  if remote python3 - "$DEST/backups/$set" <<'PY'
import hashlib, json, os, sys
dest = sys.argv[1]
manifest = json.load(open(os.path.join(dest, "manifest.json")))
for name, want in manifest["artifacts"].items():
    h = hashlib.sha256()
    with open(os.path.join(dest, name), "rb") as f:
        for block in iter(lambda: f.read(1 << 20), b""):
            h.update(block)
    if h.hexdigest() != want["sha256"]:
        sys.exit(f"{name} does not match the manifest")
present = sorted(n for n in os.listdir(dest) if n.endswith(".gpg"))
if present != sorted(manifest["artifacts"]):
    sys.exit(f"artifacts {present} differ from the manifest")
open(os.path.join(dest, ".offsite-verified"), "w").write(manifest["id"] + "\n")
PY
  then
    checked=$((checked + 1))
  else
    problem "backups/$set does not match its manifest at the destination"
  fi
}

if [ -n "$BACKUPS" ]; then
  : > "$work/backups.exclude"
  for dir in "$BACKUPS"/hearth-backup-*/; do
    [ -d "$dir" ] || continue
    name=$(basename "$dir")
    if [ -e "$dir/INCOMPLETE" ] || [ ! -f "$dir/manifest.json" ]; then echo "/$name/" >> "$work/backups.exclude"; fi
  done
  # rsync takes the first matching rule: unfinished sets are excluded first.
  copy "$BACKUPS" backups --exclude-from="$work/backups.exclude" --include='/hearth-backup-*/' \
    --include='/hearth-backup-*/*.gpg' --include='/hearth-backup-*/manifest.json' --exclude='*' \
    > "$work/backups.sent"
  sent=$((sent + $(wc -l < "$work/backups.sent")))
  verify_same backups "$BACKUPS" "$work/backups.sent" || true
  if [ "$VERIFY_ALL" = 1 ]; then
    mapfile -t sets < <(remote bash -c 'cd "$1" && ls -d hearth-backup-*/ 2>/dev/null | tr -d /' _ "$DEST/backups")
  else
    mapfile -t sets < <(cut -d/ -f1 "$work/backups.sent" | sort -u)
  fi
  for set in ${sets[@]+"${sets[@]}"}; do verify_set "$set"; done
fi

if [ -n "$PGBASE" ]; then
  copy "$PGBASE" pg-base --include='/base-*.json' --include='/base-*.tar.zst' --include='/base-*.tar.zst.gpg' \
    --exclude='*' > "$work/pgbase.sent"
  sent=$((sent + $(wc -l < "$work/pgbase.sent")))
  verify_same pg-base "$PGBASE" "$work/pgbase.sent" || true
  # Each base backup's packed file must match the sha256 in its .json.
  # One argument per sent .json name (fixed-format names, split on purpose).
  # shellcheck disable=SC2046
  if ! remote python3 - "$DEST/pg-base" "$VERIFY_ALL" $(grep '\.json$' "$work/pgbase.sent" || true) > "$work/pgbase.verify" 2>&1 <<'PY'
import hashlib, json, os, sys
dest, everything, *names = sys.argv[1:]
if everything == "1":
    names = sorted(n for n in os.listdir(dest) if n.startswith("base-") and n.endswith(".json"))
bad = []
for name in names:
    meta = json.load(open(os.path.join(dest, name)))
    path = os.path.join(dest, meta["file"])
    h = hashlib.sha256()
    with open(path, "rb") as f:
        for block in iter(lambda: f.read(1 << 20), b""):
            h.update(block)
    if h.hexdigest() != meta["sha256"]:
        bad.append(meta["file"])
print(len(names))
if bad:
    sys.exit("does not match its .json: " + " ".join(bad))
PY
  then
    problem "pg-base: $(tr '\n' ' ' < "$work/pgbase.verify")"
  else
    checked=$((checked + $(head -1 "$work/pgbase.verify")))
  fi
fi

if [ -n "$WAL" ]; then
  copy "$WAL" wal --exclude='.incoming-*' --exclude='*.hearth-fetch' \
    --include='/*.zst' --include='/*.zst.gpg' --exclude='*' > "$work/wal.sent"
  sent=$((sent + $(wc -l < "$work/wal.sent")))
  if [ "$VERIFY_ALL" = 1 ]; then
    (cd "$WAL" && ls -1 | grep -E '\.zst(\.gpg)?$' || true) > "$work/wal.check"
  else
    cp "$work/wal.sent" "$work/wal.check"
  fi
  verify_same wal "$WAL" "$work/wal.check" || true
fi

# Retention at the destination, only when asked for.
if [ -n "$KEEP_BACKUPS" ]; then
  remote bash -c 'cd "$1" && ls -1d hearth-backup-*/ 2>/dev/null | sort -r | tail -n +"$(($2 + 1))" | xargs -r rm -rf --' \
    _ "$DEST/backups" "$KEEP_BACKUPS"
fi
if [ -n "$KEEP_PGBASE" ]; then
  remote python3 - "$DEST/pg-base" "$DEST/wal" "$KEEP_PGBASE" <<'PY'
import glob, json, os, sys
base, wal, keep = sys.argv[1], sys.argv[2], int(sys.argv[3])
backups = sorted(glob.glob(os.path.join(base, "base-*.json")), reverse=True)
for old in backups[keep:]:
    meta = json.load(open(old))
    for path in (os.path.join(base, meta["file"]), old):
        if os.path.exists(path):
            os.remove(path)
kept = [json.load(open(p))["start_wal_file"] for p in backups[:keep]]
if kept and os.path.isdir(wal):
    oldest = min(kept)
    for name in os.listdir(wal):
        segment = name.split(".")[0]
        if len(segment) == 24 and ".history" not in name and segment < oldest:
            os.remove(os.path.join(wal, name))
PY
fi

[ -z "$STATUS" ] || python3 -c 'import json,sys; json.dump({"dest": sys.argv[1], "ssh": sys.argv[2] or None, "sent": int(sys.argv[3]), "verified": int(sys.argv[4]), "problems": int(sys.argv[5])}, open(sys.argv[6], "w"), indent=2)' \
  "$DEST" "$SSH" "$sent" "$checked" "$failed" "$STATUS"
echo "hearth-offsite: $sent files sent to $(target "$DEST"), $checked verified there, $failed problems"
[ "$failed" = 0 ]
