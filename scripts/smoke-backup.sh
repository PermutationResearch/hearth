#!/usr/bin/env bash
# C14 acceptance on one Linux host: back up a populated Hearth and restore it
# into empty targets, then compare everything.
#
#   scripts/smoke-backup.sh --hearth-control PATH
#
# Source: the real schema (hearth-control migrate) in a fresh database with
# people, a team, a host and a machine; a file-backed ZFS pool laid out as
# hearth-host does it (images/<name> with @base, machines/<name> cloned from
# it, then written); control and host state directories with key files.
# Checks: zvol bytes, database schema and data, files and their modes all
# match after restore; a second restore into the now-populated targets is
# refused; a wrong passphrase, a changed artifact and a dump that differs from
# the manifest's audit anchor all fail before anything is written; the
# restored hash chains verify against that anchor. Needs passwordless sudo
# for zpool/zfs, Postgres with a CREATEDB role on its local socket, gpg. Every
# pool, database and directory it creates is disposable and removed at the end.
set -euo pipefail

BIN=""
while [ $# -gt 0 ]; do
  case "$1" in
    --hearth-control) BIN="$2"; shift 2 ;;
    *) sed -n '2,17p' "$0"; exit 2 ;;
  esac
done
[ -x "$BIN" ] || { sed -n '2,17p' "$0"; exit 2; }
here="$(cd "$(dirname "$0")" && pwd)"
tag=$(od -An -N4 -tx1 /dev/urandom | tr -d ' \n')
src="hbsrc$tag" dst="hbdst$tag"
dbs=("hb_src_$tag" "hb_dst_$tag" "hb_alt_$tag" "hb_schema_$tag")
work=$(mktemp -d)
pass=0 failed=0
check() { # check <description> <command...>
  if "${@:2}"; then echo "ok   $1"; pass=$((pass + 1)); else echo "FAIL $1"; failed=$((failed + 1)); fi
}
cleanup() {
  for p in "$src" "$dst"; do sudo -n zpool destroy -f "$p" 2>/dev/null || true; done
  for d in "${dbs[@]}"; do dropdb --if-exists "$d" 2>/dev/null || true; done
  sudo -n rm -rf "$work"
}
trap cleanup EXIT

# The scripts call zfs/zpool plainly; here they run through sudo.
mkdir "$work/bin"
for tool in zfs zpool; do
  printf '#!/bin/sh\nexec sudo -n %s "$@"\n' "$(command -v $tool)" > "$work/bin/$tool"
  chmod 755 "$work/bin/$tool"
done
export PATH="$work/bin:$PATH"
url() { echo "host=/var/run/postgresql dbname=$1"; }

# Source pool: an image with @base and a machine cloned from it, then written.
truncate -s 512M "$work/src.img" "$work/dst.img"
zpool create -o ashift=12 "$src" "$work/src.img"
zpool create -o ashift=12 "$dst" "$work/dst.img"
zfs create "$src/images"
zfs create "$src/machines"
zfs create -s -V 64M "$src/images/ubuntu"
udevadm settle
python3 -c 'import random,sys; r=random.Random(7); sys.stdout.buffer.write(bytes(r.getrandbits(8) for _ in range(8<<20)))' > "$work/image.bin"
sudo -n dd if="$work/image.bin" of="/dev/zvol/$src/images/ubuntu" bs=1M conv=fsync status=none
zfs snapshot "$src/images/ubuntu@base"
zfs clone "$src/images/ubuntu@base" "$src/machines/m-0123456789ab"
udevadm settle
python3 -c 'import random,sys; r=random.Random(11); sys.stdout.buffer.write(bytes(r.getrandbits(8) for _ in range(2<<20)))' > "$work/machine.bin"
sudo -n dd if="$work/machine.bin" of="/dev/zvol/$src/machines/m-0123456789ab" bs=1M seek=3 conv=fsync status=none
zvol_sum() { sudo -n sha256sum "/dev/zvol/$1" | cut -d' ' -f1; }
image_sum=$(zvol_sum "$src/images/ubuntu")
machine_sum=$(zvol_sum "$src/machines/m-0123456789ab")

# Source database: the real schema and a few real rows.
createdb "${dbs[0]}"
printf 'state_dir = "%s"\ndatabase_url = "%s"\n' "$work/control" "$(url "${dbs[0]}")" > "$work/control.toml"
"$BIN" --config "$work/control.toml" migrate > /dev/null
psql "$(url "${dbs[0]}")" -Xq -v ON_ERROR_STOP=1 <<'SQL'
INSERT INTO users (id, oidc_issuer, oidc_subject, email, email_verified, unix_name, unix_uid)
VALUES ('11111111-1111-4111-8111-111111111111', 'https://idp.test', 'alice', 'alice@example.test', true, 'alice', 2000);
INSERT INTO teams (id, slug, name) VALUES ('22222222-2222-4222-8222-222222222222', 'acme', 'Acme');
INSERT INTO team_members (team_id, user_id, role)
VALUES ('22222222-2222-4222-8222-222222222222', '11111111-1111-4111-8111-111111111111', 'owner');
INSERT INTO hosts (id, name, ssh_user, ssh_address, ssh_port, ssh_host_key, region, arch)
VALUES ('33333333-3333-4333-8333-333333333333', 'host', 'operator', 'localhost', 22, 'fixture-key', 'test', 'aarch64');
INSERT INTO machines (id, team_id, name, host_id, host_machine_name, image, vcpus, mem_mib, state)
VALUES ('44444444-4444-4444-8444-444444444444', '22222222-2222-4222-8222-222222222222', 'dev',
        '33333333-3333-4333-8333-333333333333', 'm-0123456789ab', 'ubuntu', 1, 512, 'stopped');
INSERT INTO audit_events (actor_kind, action, outcome, detail)
VALUES ('system', 'smoke.one', 'ok', '{}'), ('system', 'smoke.two', 'ok', '{"n": 2}');
SQL
# As the backup unit does: fix every journal head in the audit chain first.
"$BIN" --config "$work/control.toml" audit checkpoint > "$work/checkpoint-head"
dump() { # dump <db> schema: comparable text, without pg_dump's random restrict keys
  pg_dump --no-owner "--$2-only" "$(url "$1")" | grep -v '^\\\(un\)\?restrict '
}

# State directories, as the services keep them.
mkdir -p "$work/control/hosts" "$work/host/images" "$work/host/machines" "$work/host/keys" "$work/host/mnt/m-0123456789ab"
head -c 64 /dev/urandom > "$work/control/user_ca_ed25519"; chmod 600 "$work/control/user_ca_ed25519"
head -c 64 /dev/urandom > "$work/control/agent_ed25519"; chmod 600 "$work/control/agent_ed25519"
echo '{"name":"host"}' > "$work/control/hosts/host.json"
echo '{"name":"m-0123456789ab","image":"ubuntu"}' > "$work/host/machines/m-0123456789ab.json"
head -c 64 /dev/urandom > "$work/host/keys/operator_ed25519"; chmod 600 "$work/host/keys/operator_ed25519"
echo 'a mount, never backed up' > "$work/host/mnt/m-0123456789ab/scratch"
head -c 32 /dev/urandom | base64 > "$work/pass"; chmod 600 "$work/pass"
echo 'not the passphrase' > "$work/wrong-pass"

# Back up.
"$here/hearth-backup.sh" --database-url "$(url "${dbs[0]}")" --pool "$src" --out "$work/out" \
  --passphrase-file "$work/pass" --control-state "$work/control" --host-root "$work/host" \
  --config "$work/control.toml"
set -- "$work"/out/hearth-backup-*
backup="$1"
only_encrypted() {
  local entry others=0
  for entry in "$backup"/* "$backup"/.[!.]*; do
    [ -e "$entry" ] || continue
    case "$entry" in *.gpg | */manifest.json) ;; *) others=$((others + 1)) ;; esac
  done
  [ "$others" = 0 ] && [ -f "$backup/manifest.json" ]
}
no_plain_rows() { ! grep -rqa 'alice@example.test' "$backup"; }
snapshot_removed() { ! zfs list -H -t snapshot -o name -r "$src" | grep -q hearth-backup; }
check "the backup holds only encrypted artifacts and its manifest" only_encrypted
check "no plain database row is readable in the backup" no_plain_rows
check "the backup snapshot was removed from the source pool" snapshot_removed
anchor=$(python3 -c 'import json,sys; print(json.load(open(sys.argv[1]))["audit_anchor"] or "")' "$backup/manifest.json")
keeps_anchor() {
  [ -n "$anchor" ] && [ "$anchor" = "$(cat "$work/checkpoint-head")" ] &&
    [ "$anchor" = "$("$BIN" --config "$work/control.toml" audit head)" ]
}
check "the manifest keeps the audit chain head, checkpoint included" keeps_anchor

# Refusals before anything is written.
createdb "${dbs[2]}"
zfs create "$dst/alt"
restore_alt() { # restore_alt <backup> <passphrase file>
  "$here/hearth-restore.sh" --backup "$1" --database-url "$(url "${dbs[2]}")" --pool "$dst/alt" \
    --passphrase-file "$2" --control-state "$work/alt-control" --host-root "$work/alt-host" \
    --config-dir "$work/alt-config"
}
cp -r "$backup" "$work/tampered"
printf '\x00' | dd of="$work/tampered/machines.zstream.gpg" bs=1 seek=100 conv=notrunc status=none
refuses_tampered() {
  local out
  if out=$(restore_alt "$work/tampered" "$work/pass" 2>&1); then return 1; fi
  grep -q 'does not match its manifest' <<< "$out"
}
refuses_wrong_passphrase() {
  local out
  if out=$(restore_alt "$backup" "$work/wrong-pass" 2>&1); then return 1; fi
  grep -q 'could not decrypt' <<< "$out"
}
cp -r "$backup" "$work/re-anchored"
python3 - "$work/re-anchored/manifest.json" <<'PY2'
import json, sys
path = sys.argv[1]
manifest = json.load(open(path))
seq, digest = manifest["audit_anchor"].split(":")
manifest["audit_anchor"] = f"{seq}:{digest[:-1]}{'0' if digest[-1] != '0' else '1'}"
json.dump(manifest, open(path, "w"))
PY2
refuses_other_anchor() {
  local out
  if out=$(restore_alt "$work/re-anchored" "$work/pass" 2>&1); then return 1; fi
  grep -q 'does not match the manifest anchor' <<< "$out"
}
alt_untouched() {
  [ "$(psql "$(url "${dbs[2]}")" -XAtc "SELECT count(*) FROM pg_tables WHERE schemaname = 'public'")" = 0 ] &&
    ! zfs list "$dst/alt/images" >/dev/null 2>&1 && [ ! -e "$work/alt-control" ]
}
check "a changed artifact is refused before decrypting" refuses_tampered
check "a wrong passphrase is refused" refuses_wrong_passphrase
check "a dump that differs from the manifest's audit anchor is refused" refuses_other_anchor
check "after every refusal the alternate targets are still empty" alt_untouched

# Restore onto empty targets and compare.
createdb "${dbs[1]}"
"$here/hearth-restore.sh" --backup "$backup" --database-url "$(url "${dbs[1]}")" --pool "$dst" \
  --passphrase-file "$work/pass" --control-state "$work/new-control" --host-root "$work/new-host" \
  --config-dir "$work/new-config"
udevadm settle
rows() { # rows <db>: every table's rows in key order, then every sequence's value
  local t
  for t in $(psql "$(url "$1")" -XAtc "SELECT tablename FROM pg_tables WHERE schemaname = 'public' ORDER BY 1"); do
    echo "== $t"
    psql "$(url "$1")" -XAtc "COPY (SELECT * FROM public.\"$t\" ORDER BY 1) TO STDOUT"
  done
  psql "$(url "$1")" -XAtc "SELECT sequencename, last_value FROM pg_sequences WHERE schemaname = 'public' ORDER BY 1"
}
# PostgreSQL can flatten nested CHECK expressions when it parses a dump.
# Round-trip the source DDL independently before comparing it with the restore.
createdb "${dbs[3]}"
dump "${dbs[0]}" schema | psql "$(url "${dbs[3]}")" -Xq -v ON_ERROR_STOP=1
dump "${dbs[3]}" schema > "$work/src-schema.sql"
dump "${dbs[1]}" schema > "$work/dst-schema.sql"
rows "${dbs[0]}" > "$work/src-data.sql"
rows "${dbs[1]}" > "$work/dst-data.sql"
image_matches() { [ "$(zvol_sum "$dst/images/ubuntu")" = "$image_sum" ]; }
machine_matches() { [ "$(zvol_sum "$dst/machines/m-0123456789ab")" = "$machine_sum" ]; }
mode_600() { [ "$(stat -c %a "$1")" = 600 ]; }
control_matches() { diff -r "$work/control" "$work/new-control" && mode_600 "$work/new-control/user_ca_ed25519"; }
host_matches() {
  diff -r --exclude=mnt "$work/host" "$work/new-host" && [ ! -e "$work/new-host/mnt" ] &&
    mode_600 "$work/new-host/keys/operator_ed25519"
}
refuses_populated() {
  ! "$here/hearth-restore.sh" --backup "$backup" --database-url "$(url "${dbs[1]}")" --pool "$dst" \
    --passphrase-file "$work/pass" --control-state "$work/new-control" --host-root "$work/new-host" \
    --config-dir "$work/new-config" 2>/dev/null
}
printf 'state_dir = "%s"\ndatabase_url = "%s"\n' "$work/new-control" "$(url "${dbs[1]}")" > "$work/new.toml"
reopens() { "$BIN" --config "$work/new.toml" migrate | grep -q 'up to date'; }
history_verifies() {
  "$BIN" --config "$work/new.toml" audit verify --anchor "$anchor" | grep -q 'both chains verified'
}
check "the image zvol's bytes match" image_matches
check "the machine zvol's bytes match" machine_matches
check "the image keeps its @base snapshot" zfs list -H "$dst/images/ubuntu@base"
check "the database schema matches" cmp -s "$work/src-schema.sql" "$work/dst-schema.sql"
rows_match() {
  grep -q 'alice@example.test' "$work/src-data.sql" && cmp -s "$work/src-data.sql" "$work/dst-data.sql"
}
check "the database rows match" rows_match
check "the control state, keys and modes match" control_matches
check "the host records and keys match, without mounts" host_matches
check "the configuration file came back" cmp -s "$work/control.toml" "$work/new-config/control.toml"
check "a second restore into the populated targets is refused" refuses_populated
check "the restored schema opens with hearth-control" reopens
check "the restored audit and journal chains verify against the manifest's anchor" history_verifies

echo "smoke-backup: $pass passed, $failed failed"
[ "$failed" = 0 ]
