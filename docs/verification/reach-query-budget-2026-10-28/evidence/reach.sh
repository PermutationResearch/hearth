#!/usr/bin/env bash
# Runs inside fcnest for the reach query budget fix. Own build directory and
# PostgreSQL; the Postgres thread's toolroot is only read.
#   reach.sh setup             # registry copy and private PostgreSQL 18
#   reach.sh test ARGS         # cargo test -p hearth-control ARGS
#   reach.sh apply PATCH       # apply a patch to the source and touch its files
#   reach.sh revert PATCH      # reverse it
#   reach.sh clean             # stop PostgreSQL and delete $D
set -uo pipefail
D=$HOME/reach-budget-verify
T=$HOME/hearth-durable-01a17e45/toolroot
PG=$T/usr/lib/postgresql/18/bin
export PATH="$PG:$T/usr/bin:$PATH"
export LD_LIBRARY_PATH="$T/usr/lib/aarch64-linux-gnu:$T/usr/lib/rust-1.93/lib:$T/lib/aarch64-linux-gnu:$T/usr/lib"
export CC="$T/usr/bin/gcc" CARGO_TARGET_AARCH64_UNKNOWN_LINUX_GNU_LINKER="$T/usr/bin/gcc"
export CARGO_HOME=$D/cargo CARGO_TARGET_DIR=$D/target
export CARGO_INCREMENTAL=0 CARGO_PROFILE_DEV_DEBUG=0 CARGO_PROFILE_TEST_DEBUG=0
export CARGO_CACHE_AUTO_CLEAN_FREQUENCY=never
export HEARTH_TEST_DATABASE_URL="host=$D/sock port=5432 user=hearth_verify dbname=postgres"
export HEARTH_TEST_DATABASE_ROLE=hearth_app
files() { grep '^+++ b/' "$1" | cut -c7-; }
case "${1:-}" in
  setup)
    mkdir -p "$D/sock" "$D/src/web/console/dist"
    [ -d "$D/cargo/registry" ] || { mkdir -p "$D/cargo"; cp -a "$HOME/hearth-durable-01a17e45/cargo/registry" "$D/cargo/registry"; }
    [ -d "$D/pg" ] || "$PG/initdb" -D "$D/pg" -A trust -U hearth_verify --no-locale --encoding=UTF8 >/dev/null
    "$PG/pg_ctl" -D "$D/pg" status >/dev/null 2>&1 || "$PG/pg_ctl" -D "$D/pg" -l "$D/pg.log" \
      -o "-c listen_addresses='' -c unix_socket_directories='$D/sock' -c fsync=off -c shared_buffers=32MB -c max_connections=40" start >/dev/null
    sleep 1
    "$PG/psql" -h "$D/sock" -U hearth_verify -d postgres -Atqc \
      "DO \$\$BEGIN IF NOT EXISTS (SELECT 1 FROM pg_roles WHERE rolname='hearth_app') THEN CREATE ROLE hearth_app NOLOGIN; END IF; END\$\$; SELECT version();" | cut -c1-40
    rustc --version; df -h "$D" | tail -1 ;;
  test)
    shift; cd "$D/src" && cargo test --locked --offline -j 1 -p hearth-control "$@" ;;
  apply)
    cd "$D/src" && git apply "$2" && touch $(files "$2") ;;
  revert)
    cd "$D/src" && git apply -R "$2" && touch $(files "$2") ;;
  clean)
    "$PG/pg_ctl" -D "$D/pg" stop -m fast 2>/dev/null
    rm -rf "$D"; df -h "$HOME" | tail -1 ;;
  *) echo "usage: $0 setup|test ARGS|apply PATCH|revert PATCH|clean" >&2; exit 64 ;;
esac
