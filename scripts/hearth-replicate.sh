#!/usr/bin/env bash
# Off-host ZFS replication of every image and machine disk.
#
#   scripts/hearth-replicate.sh --pool POOL --target DATASET [--ssh USER@HOST]
#       [--keep-source N] [--keep-target N] [--raw] [--verify-data]
#       [--status FILE]
#   scripts/hearth-replicate.sh --prune-replica --target DATASET --keep-target N
#
# Each run takes one atomic snapshot of POOL/images and POOL/machines
# (@hearth-repl-<UTC>), then, disk by disk, sends what changed since the
# newest snapshot the target already has (matched by guid) to
# DATASET/images/<name> and DATASET/machines/<name> on the target. That is
# another host over SSH, or a local pool when --ssh is not given.
#
# - First sends of a machine cloned from an image already on the target
#   are received as clones of it, so a machine costs only what it changed.
# - Streams are resumable: an interrupted send leaves the target's partial
#   state, and the next run resumes it.
# - Nothing on the target is overwritten. A disk changed there, or one with
#   no snapshot in common, is reported and skipped.
# - Disks deleted here are kept on the target and listed.
# - Afterwards each disk's new snapshot is checked by guid on both sides.
#   With --verify-data, its bytes are hashed on both sides too (reads every
#   disk; run it less often).
# - Retention: here, the newest --keep-source (default 2) replication
#   snapshots stay; there, the newest --keep-target (default 14), the
#   off-host restore points. --keep-target 0 never deletes anything there:
#   the account there then needs no destroy right, so a compromise of this
#   host cannot erase the replica. Run --prune-replica on the replica host
#   itself (as a timer there) to apply retention locally.
#
# --raw sends encrypted datasets without their keys (zfs send -w).
# --status writes a JSON summary for monitoring. Exits non-zero when any
# disk failed; the others are still replicated.
set -euo pipefail

# Flush every running disk's device cache before the snapshot, so a replica
# holds writes the guest was told were finished (scripts/lib/flush-devices.sh).
. "$(dirname "$0")/lib/flush-devices.sh"

usage() { sed -n '2,35p' "$0"; exit 2; }

POOL="" TARGET="" SSH="" KEEP_SOURCE=2 KEEP_TARGET=14 RAW=0 VERIFY=0 STATUS="" PRUNE_ONLY=0
while [ $# -gt 0 ]; do
  case "$1" in
    --prune-replica) PRUNE_ONLY=1; shift ;;
    --pool) POOL="$2"; shift 2 ;;
    --target) TARGET="$2"; shift 2 ;;
    --ssh) SSH="$2"; shift 2 ;;
    --keep-source) KEEP_SOURCE="$2"; shift 2 ;;
    --keep-target) KEEP_TARGET="$2"; shift 2 ;;
    --raw) RAW=1; shift ;;
    --verify-data) VERIFY=1; shift ;;
    --status) STATUS="$2"; shift 2 ;;
    *) usage ;;
  esac
done
case "$KEEP_SOURCE" in *[!0-9]* | '' | 0) echo "hearth-replicate: --keep-source must be a positive number" >&2; exit 2 ;; esac
case "$KEEP_TARGET" in *[!0-9]* | '') echo "hearth-replicate: --keep-target must be a number" >&2; exit 2 ;; esac
if [ "$PRUNE_ONLY" = 1 ]; then
  # On the replica host: keep the newest N replication snapshots per disk.
  [ -n "$TARGET" ] && [ "$KEEP_TARGET" -gt 0 ] && [ -z "$POOL" ] && [ -z "$SSH" ] || usage
  removed=0
  while IFS= read -r dataset; do
    mapfile -t snaps < <(zfs list -H -p -t snapshot -d 1 -o name -s createtxg "$dataset" |
      awk -v p="$dataset@hearth-repl-" 'index($0, p) == 1')
    for ((i = 0; i < ${#snaps[@]} - KEEP_TARGET; i++)); do
      if zfs destroy "${snaps[$i]}"; then removed=$((removed + 1)); fi
    done
  done < <(zfs list -H -o name -t volume -r "$TARGET")
  echo "hearth-replicate: pruned $removed restore points under $TARGET, keeping $KEEP_TARGET per disk"
  exit 0
fi
[ -n "$POOL" ] && [ -n "$TARGET" ] || usage
for tool in zfs flock python3 sha256sum; do
  command -v "$tool" >/dev/null || { echo "hearth-replicate: $tool is required" >&2; exit 2; }
done

# remote <command...>: run on the target, quoted for its shell.
remote() {
  if [ -n "$SSH" ]; then
    ssh -o BatchMode=yes "$SSH" -- "$(printf '%q ' "$@")"
  else
    "$@"
  fi
}

lock="/run/lock/hearth-replicate-$(printf '%s' "$POOL" | tr '/' '_').lock"
[ -w "$(dirname "$lock")" ] || lock="${TMPDIR:-/tmp}/$(basename "$lock")"
exec 9>"$lock"
flock -n 9 || { echo "hearth-replicate: another replication of $POOL is in progress" >&2; exit 0; }

trees=()
for tree in images machines; do
  if zfs list -H -o name "$POOL/$tree" >/dev/null 2>&1; then trees+=("$tree"); fi
done
[ "${#trees[@]}" -gt 0 ] || { echo "hearth-replicate: $POOL has neither images/ nor machines/" >&2; exit 1; }

for tree in "${trees[@]}"; do
  if ! remote zfs list -H -o name "$TARGET/$tree" >/dev/null 2>&1; then
    remote zfs create -p -o canmount=off "$TARGET/$tree"
  fi
done

id=$(date -u +%Y%m%dT%H%M%SZ)
snap="hearth-repl-$id"
snapshots=()
for tree in "${trees[@]}"; do snapshots+=("$POOL/$tree@$snap"); done
# One command: every disk at the same instant.
for tree in "${trees[@]}"; do flush_device_tree "$POOL/$tree"; done
zfs snapshot -r "${snapshots[@]}"

send_flags=(-c)
[ "$RAW" = 1 ] && send_flags=(-w)

results="$(mktemp)"
trap 'rm -f "$results"' EXIT
record() { printf '%s\t%s\t%s\n' "$1" "$2" "$3" >> "$results"; }

guid() { zfs get -H -p -o value guid "$1" 2>/dev/null || true; }
remote_guid() { remote zfs get -H -p -o value guid "$1" 2>/dev/null || true; }

# prune <side: here|there> <dataset> <keep>: oldest replication snapshots first.
prune() {
  local side=$1 dataset=$2 keep=$3 list snaps excess i
  if [ "$side" = here ]; then
    list=$(zfs list -H -p -t snapshot -d 1 -o name -s createtxg "$dataset")
  else
    list=$(remote zfs list -H -p -t snapshot -d 1 -o name -s createtxg "$dataset")
  fi
  mapfile -t snaps < <(awk -v p="$dataset@hearth-repl-" 'index($0, p) == 1' <<< "$list")
  excess=$(( ${#snaps[@]} - keep ))
  for ((i = 0; i < excess; i++)); do
    if [ "$side" = here ]; then
      zfs destroy "${snaps[$i]}" 2>/dev/null || echo "hearth-replicate: kept ${snaps[$i]} (could not destroy)" >&2
    else
      remote zfs destroy "${snaps[$i]}" 2>/dev/null || echo "hearth-replicate: kept ${snaps[$i]} on the target (could not destroy)" >&2
    fi
  done
}

# disk_hash <side> <snapshot>: sha256 of a volume snapshot's bytes.
disk_hash() {
  local side=$1 snapshot=$2 dataset=${2%@*} script
  script='set -e; ds=$1; snap=$2
    value=$(zfs get -H -o value snapdev "$ds"); from=$(zfs get -H -o source snapdev "$ds")
    zfs set snapdev=visible "$ds"; udevadm settle 2>/dev/null || true
    for _ in $(seq 50); do [ -e "/dev/zvol/$snap" ] && break; sleep 0.2; done
    sum=$(sha256sum "/dev/zvol/$snap" | cut -d" " -f1)
    if [ "$from" = local ]; then zfs set snapdev="$value" "$ds"; else zfs inherit snapdev "$ds"; fi
    echo "$sum"'
  if [ "$side" = here ]; then
    bash -c "$script" _ "$dataset" "$snapshot"
  else
    remote bash -c "$script" _ "$dataset" "$snapshot"
  fi
}

failed=0
replicate() { # replicate <source dataset>
  local src=$1 dst="$TARGET/${1#"$POOL"/}" new="$1@$snap" token base="" origin remote_origin out
  # 1. A partial receive left by an interrupted run is resumed first.
  token=$(remote zfs get -H -o value receive_resume_token "$dst" 2>/dev/null || echo -)
  if [ -n "$token" ] && [ "$token" != - ]; then
    if out=$( { zfs send -t "$token" | remote zfs receive -s -u "$dst"; } 2>&1); then
      echo "hearth-replicate: resumed the interrupted receive of $dst"
    else
      echo "hearth-replicate: could not resume $dst ($out); discarding its partial state" >&2
      remote zfs receive -A "$dst" 2>/dev/null || true
    fi
  fi
  # 2. The newest snapshot both sides have, by guid.
  local there
  there=$(remote zfs list -H -p -t snapshot -d 1 -o guid "$dst" 2>/dev/null || true)
  if [ -n "$there" ]; then
    while IFS=$'\t' read -r name g; do
      if grep -qxF "$g" <<< "$there"; then base=${name#*@}; fi
    done < <(zfs list -H -p -t snapshot -d 1 -o name,guid -s createtxg "$src")
  fi
  # 3. Send, in order: every snapshot newer than the common one that a
  #    clone was made from (an image's @base, a machine's @clone-*), so
  #    clones can be received as clones; then this run's snapshot.
  local exists=0 after=0 steps=() name clones previous=""
  remote zfs list -H -o name "$dst" >/dev/null 2>&1 && exists=1
  if [ "$exists" = 1 ] && [ -z "$base" ]; then
    record "$src" failed "the target $dst has no snapshot in common with it; rename or remove the target copy"
    return 1
  fi
  [ -n "$base" ] && previous="$src@$base"
  [ -z "$base" ] && after=1
  while IFS=$'\t' read -r name clones; do
    if [ "$after" = 0 ]; then
      [ "$name" = "$src@$base" ] && after=1
      continue
    fi
    if [ "$name" != "$new" ] && [ -n "$clones" ] && [ "$clones" != - ]; then steps+=("$name"); fi
  done < <(zfs list -H -p -t snapshot -d 1 -o name,clones -s createtxg "$src")
  [ "$base" = "$snap" ] || steps+=("$new")
  for step in ${steps[@]+"${steps[@]}"}; do
    if [ -n "$previous" ]; then
      out=$( { zfs send "${send_flags[@]}" -i "$previous" "$step" | remote zfs receive -s -u "$dst"; } 2>&1) ||
        { record "$src" failed "incremental to @${step#*@}: $(tr '\n' ' ' <<< "$out")"; return 1; }
    else
      origin=$(zfs get -H -o value origin "$src")
      remote_origin="$TARGET/${origin#"$POOL"/}"
      if [ "$origin" != - ] && [ "${origin#"$POOL"/}" != "$origin" ] &&
        [ -n "$(guid "$origin")" ] && [ "$(guid "$origin")" = "$(remote_guid "$remote_origin")" ]; then
        out=$( { zfs send "${send_flags[@]}" -i "$origin" "$step" |
          remote zfs receive -s -u -o origin="$remote_origin" "$dst"; } 2>&1) ||
          { record "$src" failed "first send as a clone of $origin: $(tr '\n' ' ' <<< "$out")"; return 1; }
      else
        out=$( { zfs send "${send_flags[@]}" "$step" | remote zfs receive -s -u "$dst"; } 2>&1) ||
          { record "$src" failed "first full send: $(tr '\n' ' ' <<< "$out")"; return 1; }
      fi
    fi
    previous=$step
  done
  # 4. Check, then prune.
  if [ "$(guid "$new")" != "$(remote_guid "$dst@$snap")" ]; then
    record "$src" failed "the target's $dst@$snap does not match by guid"
    return 1
  fi
  if [ "$VERIFY" = 1 ] && [ "$(zfs get -H -o value type "$src")" = volume ]; then
    local here_sum there_sum
    here_sum=$(disk_hash here "$new")
    there_sum=$(disk_hash there "$dst@$snap")
    if [ -z "$here_sum" ] || [ "$here_sum" != "$there_sum" ]; then
      record "$src" failed "the target's bytes differ (here $here_sum, there $there_sum)"
      return 1
    fi
  fi
  prune here "$src" "$KEEP_SOURCE"
  [ "$KEEP_TARGET" = 0 ] || prune there "$dst" "$KEEP_TARGET"
  if [ -n "$base" ]; then record "$src" ok "incremental from @$base"; else record "$src" ok "first send"; fi
}

for tree in "${trees[@]}"; do
  # Oldest first, so an origin is on the target before its clones.
  while IFS= read -r dataset; do
    replicate "$dataset" || failed=$((failed + 1))
  done < <(zfs list -H -o name -t volume -r -s createtxg "$POOL/$tree")
  prune here "$POOL/$tree" "$KEEP_SOURCE"
done

# Disks only on the target: deleted here, kept there.
orphans=()
for tree in "${trees[@]}"; do
  while IFS= read -r dataset; do
    [ -n "$dataset" ] || continue
    zfs list -H -o name "$POOL/${dataset#"$TARGET"/}" >/dev/null 2>&1 || orphans+=("$dataset")
  done < <(remote zfs list -H -o name -t volume -r "$TARGET/$tree" 2>/dev/null || true)
done

python3 - "$results" "$id" "$POOL" "$TARGET" "$SSH" "${orphans[@]+"${orphans[@]}"}" <<'PY' > "${STATUS:-/dev/null}"
import json, sys
results, run, pool, target, ssh, *orphans = sys.argv[1:]
disks = []
for line in open(results):
    name, outcome, detail = line.rstrip("\n").split("\t", 2)
    disks.append({"dataset": name, "outcome": outcome, "detail": detail})
print(json.dumps({"run": run, "pool": pool, "target": target, "ssh": ssh or None,
                  "snapshot": f"hearth-repl-{run}", "disks": disks,
                  "only_on_target": orphans}, indent=2, sort_keys=True))
PY
while IFS=$'\t' read -r name outcome detail; do
  echo "hearth-replicate: $outcome $name: $detail"
done < "$results"
[ "${#orphans[@]}" = 0 ] || echo "hearth-replicate: kept on the target only (deleted here): ${orphans[*]}"
total=$(wc -l < "$results" | tr -d ' ')
echo "hearth-replicate: @$snap to ${SSH:+$SSH:}$TARGET, $((total - failed)) of $total disks replicated"
[ "$failed" = 0 ]
