#!/usr/bin/env bash
# Private PostgreSQL fixture for Heartbox standalone tests. Never uses live Hearth.
set -euo pipefail
umask 077
task_pg_root=/private/tmp/heartbox-phase1-pg-01a1744e
task_pg_socket=/private/tmp/hb-pg-01a1744e
task_pg_bin=/opt/homebrew/opt/postgresql@16/bin
task_pg_port=55479
task_pg_owner=heartbox-standalone-01a1744e

check_owner() {
  [[ -f "$task_pg_root/OWNER" ]] && [[ "$(cat "$task_pg_root/OWNER")" == "$task_pg_owner" ]] || {
    printf '%s\n' 'Refusing an unowned test-cluster directory.' >&2
    exit 1
  }
}

case "${1:-}" in
  start)
    if [[ ! -e "$task_pg_root" ]]; then
      mkdir "$task_pg_root"
      printf '%s\n' "$task_pg_owner" > "$task_pg_root/OWNER"
    fi
    check_owner
    if [[ ! -d "$task_pg_root/data" ]]; then
      "$task_pg_bin/initdb" -D "$task_pg_root/data" --auth-local=trust --auth-host=reject --encoding=UTF8 --no-locale
    fi
    mkdir -p "$task_pg_socket"
    chmod 700 "$task_pg_socket"
    if ! "$task_pg_bin/pg_ctl" -D "$task_pg_root/data" status >/dev/null 2>&1; then
      "$task_pg_bin/pg_ctl" -D "$task_pg_root/data" -l "$task_pg_root/server.log" \
        -o "-k $task_pg_socket -p $task_pg_port -c listen_addresses='' -c max_connections=40 -c shared_buffers=32MB" \
        -w start
    fi
    "$0" env
    ;;
  env)
    check_owner
    printf 'HEARTH_TEST_DATABASE_URL=host=%s port=%s dbname=postgres user=%s\n' \
      "$task_pg_socket" "$task_pg_port" "$(id -un)"
    ;;
  status)
    check_owner
    "$task_pg_bin/pg_ctl" -D "$task_pg_root/data" status
    ;;
  stop)
    check_owner
    if "$task_pg_bin/pg_ctl" -D "$task_pg_root/data" status >/dev/null 2>&1; then
      "$task_pg_bin/pg_ctl" -D "$task_pg_root/data" -m fast -w stop
    fi
    ;;
  *)
    printf 'Usage: %s start|env|status|stop\n' "$0" >&2
    exit 2
    ;;
esac
