#!/usr/bin/env bash
# Build and test Hearth natively inside a Lima VM (Linux, KVM, ZFS) from a
# checkout on the Mac. The Mac tree stays the source of truth: every command
# first replaces the VM copy with the current working tree (tracked and
# untracked files, minus .gitignore'd ones). Build output stays in the VM.
#
#   scripts/lima-dev.sh sync              copy the working tree into the VM
#   scripts/lima-dev.sh cargo <args...>   sync, then run cargo in the VM copy
#   scripts/lima-dev.sh install           sync, release build of everything, install hearth-host
#   scripts/lima-dev.sh shell <cmd...>    sync, then run a command in the VM copy
#
# HEARTH_LIMA_VM (default fcnest) picks the VM; the copy lives at ~/hearth and
# build output at ~/hearth-target inside it. Control plane DB tests use the VM's
# Postgres over its local socket. Incremental compilation is off: its caches
# grew the VM's disk (a sparse file on the Mac) by gigabytes per day.
set -euo pipefail

VM="${HEARTH_LIMA_VM:-fcnest}"
ROOT="$(cd "$(dirname "$0")/.." && pwd)"

in_vm() { # in_vm <shell snippet>
  # The control plane's DB tests create throwaway databases here (role with CREATEDB).
  limactl shell "$VM" -- bash -lc ". ~/.cargo/env && export CARGO_TARGET_DIR=\$HOME/hearth-target CARGO_INCREMENTAL=0 \
    HEARTH_TEST_DATABASE_URL='host=/var/run/postgresql dbname=postgres' && $1"
}

ensure_running() {
  if [ "$(limactl list --format '{{.Status}}' "$VM" 2>/dev/null)" != Running ]; then
    limactl start "$VM" >/dev/null
  fi
}

sync() {
  ensure_running
  # The VM copy is replaced whole so files deleted on the Mac disappear too.
  (cd "$ROOT" && git ls-files -z --cached --others --exclude-standard \
    | COPYFILE_DISABLE=1 tar --no-xattrs --no-mac-metadata --null -T - -czf -) \
    | limactl shell "$VM" -- bash -c \
      'rm -rf ~/hearth.new && mkdir ~/hearth.new && tar -xzf - -C ~/hearth.new && rm -rf ~/hearth && mv ~/hearth.new ~/hearth'
}

quote() { printf '%q ' "$@"; }

# Cargo resolves and updates Cargo.lock inside the VM copy; bring it back so
# the lockfile in the repo is the one the builds and tests used.
pull_lock() {
  limactl copy "$VM:hearth/Cargo.lock" "$ROOT/Cargo.lock"
}

cmd="${1:-}"
[ $# -gt 0 ] && shift
case "$cmd" in
  sync) sync ;;
  cargo) sync; status=0; in_vm "cd ~/hearth && cargo $(quote "$@")" || status=$?; pull_lock; exit $status ;;
  shell) sync; in_vm "cd ~/hearth && $(quote "$@")" ;;
  install)
    sync
    in_vm "cd ~/hearth && cargo build --release && sudo install -m 755 \$CARGO_TARGET_DIR/release/hearth-host /usr/local/bin/hearth-host && hearth-host --help | head -1"
    pull_lock
    ;;
  *) sed -n '2,14p' "$0"; exit 2 ;;
esac
