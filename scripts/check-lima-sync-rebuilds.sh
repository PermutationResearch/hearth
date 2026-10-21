#!/usr/bin/env bash
# A source file a mutant run changed in the VM copy and put back must be
# rebuilt after the next `lima-dev.sh sync`, never served from the mutant's
# build. Cargo decides by file times; a sync that gave the file back an older
# time than the mutant's build made it reuse the mutant
# (docs/verification/lima-sync-rebuilds-2026-10-20).
#
#   scripts/check-lima-sync-rebuilds.sh
#
# Plays a mutant runner on a small crate (hearth-provider-registry): mutate
# its decoder in the VM copy, build and see its round-trip test fail, put the
# file back, sync from the Mac, build again. Exit 0: rebuilt. Exit 1: the
# mutant's build was reused. Exit 2: the check could not run as intended.
set -euo pipefail

ROOT="$(cd "$(dirname "$0")/.." && pwd)"
VM="${HEARTH_LIMA_VM:-fcnest}"
FILE=crates/hearth-provider-registry/src/lib.rs

in_vm() {
  limactl shell "$VM" -- bash -lc ". ~/.cargo/env && export CARGO_TARGET_DIR=\$HOME/hearth-target CARGO_INCREMENTAL=0 && cd ~/hearth && $1"
}

the_test_passes() {
  in_vm "cargo test --release --locked --offline -j2 -p hearth-provider-registry --test selection \
    absent_selection_preserves_builtin_and_pins_a_stable_binding >/dev/null 2>&1"
}

# mutate | restore, inside the VM copy, the way run_mutants.py does: the file
# is rewritten, so it gets a fresh time.
edit() {
  limactl shell "$VM" -- python3 - "$FILE" "$1" <<'EOF'
import os, sys
path = os.path.expanduser("~/hearth/" + sys.argv[1])
keep = "/tmp/hearth-sync-check.orig"
old = "        if stored.snapshot.version != 1 || stored.snapshot.registry_version != 1 {"
new = "        if true {"
if sys.argv[2] == "mutate":
    source = open(path).read()
    assert source.count(old) == 1, "the mutant's target is not in the file"
    open(keep, "w").write(source)
    open(path, "w").write(source.replace(old, new))
else:
    open(path, "w").write(open(keep).read())
EOF
}

"$ROOT/scripts/lima-dev.sh" sync
if ! the_test_passes; then
  echo "check: the test fails before any mutant; fix that first" >&2
  exit 2
fi
edit mutate
trap 'edit restore || true' EXIT
if the_test_passes; then
  echo "check: the mutant did not fail the test" >&2
  exit 2
fi
edit restore
trap - EXIT
"$ROOT/scripts/lima-dev.sh" sync
if the_test_passes; then
  echo "rebuilt: after the sync the build matches the source"
else
  echo "STALE: after the sync, the mutant's build was used for a file that was put back" >&2
  exit 1
fi
