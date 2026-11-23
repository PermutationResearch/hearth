#!/usr/bin/env bash
# Scheduled local ZFS snapshots of every machine disk, with retention.
#
#   scripts/hearth-snapshots.sh --pool POOL --class NAME --keep N [--tree machines]
#
# Takes one atomic recursive snapshot POOL/<tree>@hearth-auto-<class>-<UTC>,
# so every disk is captured at the same instant (crash-consistent, as after a
# power loss). Then, on each dataset under the tree, it destroys the oldest
# hearth-auto-<class>-* snapshots beyond N. Other snapshots (@base,
# @clone-*, replication's @hearth-repl-*, other classes) are never touched.
# A snapshot that cannot be destroyed (a clone was made from it, a hold, a
# send reading it) is kept and reported, and the next run tries again.
#
# Run one timer per class, e.g. hourly --keep 24 and daily --keep 14.
# Snapshots live on the same disks: they recover from mistakes inside a
# machine, not from losing the host. That needs hearth-replicate.sh or
# hearth-backup.sh.
set -euo pipefail

# The snapshot below is of running machines: flush their device caches first,
# or it can miss writes the guest was told were finished (same rule as
# `Host::checkpoint`; see scripts/lib/flush-devices.sh).
. "$(dirname "$0")/lib/flush-devices.sh"

usage() { sed -n '2,17p' "$0"; exit 2; }

POOL="" CLASS="" KEEP="" TREE=machines
while [ $# -gt 0 ]; do
  case "$1" in
    --pool) POOL="$2"; shift 2 ;;
    --class) CLASS="$2"; shift 2 ;;
    --keep) KEEP="$2"; shift 2 ;;
    --tree) TREE="$2"; shift 2 ;;
    *) usage ;;
  esac
done
[ -n "$POOL" ] && [ -n "$CLASS" ] && [ -n "$KEEP" ] || usage
case "$CLASS" in *[!a-z0-9]* | '') echo "hearth-snapshots: --class must be lowercase letters and digits" >&2; exit 2 ;; esac
case "$KEEP" in *[!0-9]* | '' | 0) echo "hearth-snapshots: --keep must be a positive number" >&2; exit 2 ;; esac
command -v zfs >/dev/null || { echo "hearth-snapshots: zfs is required" >&2; exit 2; }

root="$POOL/$TREE"
zfs list -H -o name "$root" >/dev/null 2>&1 || { echo "hearth-snapshots: $root does not exist" >&2; exit 1; }

# One run at a time per tree and class; a run still going is not doubled.
lock="/run/lock/hearth-snapshots-$(printf '%s' "$root-$CLASS" | tr '/' '_').lock"
[ -w "$(dirname "$lock")" ] || lock="${TMPDIR:-/tmp}/$(basename "$lock")"
exec 9>"$lock"
flock -n 9 || { echo "hearth-snapshots: another run for $root ($CLASS) is in progress" >&2; exit 0; }

prefix="hearth-auto-$CLASS-"
name="$prefix$(date -u +%Y%m%dT%H%M%SZ)"
flush_device_tree "$root"
zfs snapshot -r "$root@$name"

kept=0 removed=0 stuck=0
# Every dataset under the tree, the tree itself included.
while IFS= read -r dataset; do
  # This class's snapshots of this dataset only, oldest first.
  mapfile -t snaps < <(zfs list -H -p -t snapshot -d 1 -o name -s createtxg "$dataset" |
    awk -v p="$dataset@$prefix" 'index($0, p) == 1')
  excess=$(( ${#snaps[@]} - KEEP ))
  for ((i = 0; i < ${#snaps[@]}; i++)); do
    if [ "$i" -lt "$excess" ]; then
      if err=$(zfs destroy "${snaps[$i]}" 2>&1); then
        removed=$((removed + 1))
      else
        stuck=$((stuck + 1))
        echo "hearth-snapshots: kept ${snaps[$i]}: $err" >&2
      fi
    else
      kept=$((kept + 1))
    fi
  done
done < <(zfs list -H -r -o name -t filesystem,volume "$root")

echo "hearth-snapshots: $root@$name taken; $kept $CLASS snapshots kept, $removed removed$([ "$stuck" = 0 ] || echo ", $stuck could not be removed")"
