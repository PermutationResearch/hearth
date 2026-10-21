#!/usr/bin/env bash
# Red proof for the content-based sync: give it back the Mac's file times
# (rsync -rlpt: keep times, compare by size and time, as the old tar
# replacement effectively did), expect scripts/check-lima-sync-rebuilds.sh to
# report STALE (exit 1), put the real sync back, clear the stale build the
# proof leaves, and expect the check to pass again (exit 0).
set -uo pipefail
ROOT="$(cd "$(dirname "$0")/../../.." && pwd)"
SCRIPT="$ROOT/scripts/lima-dev.sh"
cp "$SCRIPT" /tmp/lima-dev.sh.real
restore() { cp /tmp/lima-dev.sh.real "$SCRIPT"; }
trap restore EXIT
grep -q 'rsync -rlpc ' "$SCRIPT" || { echo "the sync's rsync line is not there" >&2; exit 2; }
sed -i '' 's/rsync -rlpc /rsync -rlpt /' "$SCRIPT"
"$ROOT/scripts/check-lima-sync-rebuilds.sh"
mutant=$?
restore
trap - EXIT
# The proof leaves the mutant's build cached for a file with an old time.
limactl shell "${HEARTH_LIMA_VM:-fcnest}" -- bash -lc 'touch ~/hearth/crates/hearth-provider-registry/src/lib.rs'
"$ROOT/scripts/check-lima-sync-rebuilds.sh"
real=$?
echo "{\"mutant_exit\": $mutant, \"real_exit\": $real, \"red\": $([ $mutant = 1 ] && echo true || echo false), \"green\": $([ $real = 0 ] && echo true || echo false)}"
[ "$mutant" = 1 ] && [ "$real" = 0 ]
