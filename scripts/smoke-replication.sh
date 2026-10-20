#!/usr/bin/env bash
# Snapshot schedule and off-host replication acceptance on one Linux host,
# with two disposable file-backed pools standing in for this host and the
# replica (the same commands run over --ssh against another host).
#
#   scripts/smoke-replication.sh
#
# Checks: scheduled snapshots keep N per class and never touch @base or
# other classes; a held snapshot is kept and reported; first sends arrive,
# a machine as a clone of its image, a machine cloned from a machine as a
# clone of that machine; incremental sends carry new writes;
# bytes match on both sides (--verify-data); an interrupted stream is
# resumed; a disk changed on the target is refused, the others still
# replicate, and the run fails; a disk deleted here stays on the target and
# is reported; retention holds on both sides; --keep-target 0 deletes
# nothing there, and --prune-replica prunes there locally. Needs
# passwordless sudo for zpool/zfs/udevadm, python3. Everything it creates
# is removed at the end.
set -euo pipefail

[ $# = 0 ] || { sed -n '2,18p' "$0"; exit 2; }
here="$(cd "$(dirname "$0")" && pwd)"
tag=$(od -An -N4 -tx1 /dev/urandom | tr -d ' \n')
src="hrsrc$tag" dst="hrdst$tag"
work=$(mktemp -d)
pass=0 failed=0
check() { # check <description> <command...>
  if "${@:2}"; then echo "ok   $1"; pass=$((pass + 1)); else echo "FAIL $1"; failed=$((failed + 1)); fi
}
cleanup() {
  for p in "$src" "$dst"; do sudo -n zpool destroy -f "$p" 2>/dev/null || true; done
  sudo -n rm -rf "$work"
}
trap cleanup EXIT

mkdir "$work/bin"
for tool in zfs zpool udevadm; do
  printf '#!/bin/sh\nexec sudo -n %s "$@"\n' "$(command -v $tool)" > "$work/bin/$tool"
  chmod 755 "$work/bin/$tool"
done
# sha256sum of a zvol device needs root too.
printf '#!/bin/sh\nexec sudo -n %s "$@"\n' "$(command -v sha256sum)" > "$work/bin/sha256sum"
chmod 755 "$work/bin/sha256sum"
export PATH="$work/bin:$PATH" TMPDIR="$work"

truncate -s 512M "$work/src.img" "$work/dst.img"
zpool create -o ashift=12 "$src" "$work/src.img"
zpool create -o ashift=12 "$dst" "$work/dst.img"
zfs create "$src/images"
zfs create "$src/machines"
random() { python3 -c 'import random,sys; r=random.Random(int(sys.argv[1])); sys.stdout.buffer.write(bytes(r.getrandbits(8) for _ in range(int(sys.argv[2]) << 20)))' "$1" "$2"; }
write() { # write <dataset> <seed> <MiB> <offset MiB>
  udevadm settle
  random "$2" "$3" | sudo -n dd of="/dev/zvol/$1" bs=1M seek="$4" conv=fsync status=none
}
zfs create -s -V 64M "$src/images/ubuntu"
write "$src/images/ubuntu" 1 8 0
zfs snapshot "$src/images/ubuntu@base"
zfs clone "$src/images/ubuntu@base" "$src/machines/m-a"
zfs create -s -V 64M "$src/machines/m-b"
write "$src/machines/m-a" 2 2 3
write "$src/machines/m-b" 3 4 0

count() { # count <dataset> <snapshot prefix>
  zfs list -H -t snapshot -d 1 -o name "$1" | grep -c "^$1@$2" || true
}

# --- Snapshot schedule ---
for _ in 1 2 3; do "$here/hearth-snapshots.sh" --pool "$src" --class hourly --keep 2 > /dev/null; sleep 1; done
"$here/hearth-snapshots.sh" --pool "$src" --class daily --keep 3 > /dev/null
keeps_per_class() {
  [ "$(count "$src/machines/m-a" hearth-auto-hourly-)" = 2 ] &&
    [ "$(count "$src/machines/m-b" hearth-auto-hourly-)" = 2 ] &&
    [ "$(count "$src/machines/m-a" hearth-auto-daily-)" = 1 ]
}
check "scheduled snapshots keep N per class on every disk" keeps_per_class
check "the image's @base is untouched" zfs list -H "$src/images/ubuntu@base"
oldest=$(zfs list -H -t snapshot -d 1 -o name -s createtxg "$src/machines/m-b" | grep hearth-auto-hourly- | head -1)
zfs hold smoke "$oldest"
out=$("$here/hearth-snapshots.sh" --pool "$src" --class hourly --keep 1 2>&1)
held_is_kept() {
  zfs list -H "$oldest" >/dev/null && grep -q "kept $oldest" <<< "$out" &&
    grep -q '1 could not be removed' <<< "$out"
}
check "a held snapshot is kept and reported" held_is_kept
zfs release smoke "$oldest"

# --- Replication ---
replicate() { "$here/hearth-replicate.sh" --pool "$src" --target "$dst/replica" --keep-target 2 --status "$work/status.json" "$@"; }
status() {
  python3 -c 'import json, sys
s = json.load(open(sys.argv[1]))
print(" ".join(d["dataset"].split("/")[-1] + "=" + d["outcome"] for d in s["disks"]))' "$work/status.json"
}
replicate --verify-data > "$work/run1.log"
first_sends() {
  grep -q 'ok .*/m-a: first send' "$work/run1.log" && [ "$(status)" = "ubuntu=ok m-a=ok m-b=ok" ]
}
check "first run sends every disk, bytes verified on both sides" first_sends
arrives_as_clone() {
  local origin
  origin=$(zfs get -H -o value origin "$dst/replica/machines/m-a")
  [ "$origin" = "$dst/replica/images/ubuntu@base" ] || { echo "origin: $origin" >&2; return 1; }
}
check "a machine arrives as a clone of its image" arrives_as_clone
check "nothing on the target is mounted" test "$(zfs get -H -o value canmount "$dst/replica/machines")" = off

write "$src/machines/m-a" 4 3 20
# A machine cloned from a machine, as hearth-host clone makes it.
zfs snapshot "$src/machines/m-a@clone-m-c"
zfs clone "$src/machines/m-a@clone-m-c" "$src/machines/m-c"
write "$src/machines/m-c" 8 1 50
sleep 1
replicate --verify-data > "$work/run2.log"
check "new writes go as an incremental, bytes verified" grep -q 'ok .*/m-a: incremental from @hearth-repl-' "$work/run2.log"
machine_clone() {
  [ "$(zfs get -H -o value origin "$dst/replica/machines/m-c")" = "$dst/replica/machines/m-a@clone-m-c" ] &&
    grep -q 'ok .*/m-c: first send' "$work/run2.log"
}
check "a machine cloned from a machine arrives as a clone of it" machine_clone

# An interrupted stream: cut a send short by hand, as a dropped link would.
write "$src/machines/m-b" 5 6 8
zfs snapshot "$src/machines/m-b@hearth-repl-19700101T000000Z"
base=$(zfs list -H -t snapshot -d 1 -o name -s createtxg "$src/machines/m-b" | grep @hearth-repl-2 | tail -1)
zfs send -c -i "$base" "$src/machines/m-b@hearth-repl-19700101T000000Z" | head -c 300000 |
  zfs receive -s -u "$dst/replica/machines/m-b" 2>/dev/null || true
has_token() { [ "$(zfs get -H -o value receive_resume_token "$dst/replica/machines/m-b")" != - ]; }
check "the cut stream left a resumable partial receive" has_token
sleep 1
replicate --verify-data > "$work/run3.log"
resumed() {
  grep -q 'resumed the interrupted receive' "$work/run3.log" && ! has_token &&
    grep -q 'ok .*/m-b: incremental from @hearth-repl-19700101T000000Z' "$work/run3.log"
}
check "the next run resumes it, then sends the rest" resumed

# A disk changed on the target is refused; the others still go.
write "$dst/replica/machines/m-a" 6 1 40
write "$src/machines/m-b" 7 1 30
sleep 1
if replicate > "$work/run4.log" 2>&1; then run4=0; else run4=$?; fi
refuses_changed() {
  [ "$run4" != 0 ] && [ "$(status)" = "ubuntu=ok m-a=failed m-b=ok m-c=ok" ] &&
    grep -q 'failed .*/m-a: incremental' "$work/run4.log"
}
check "a disk changed on the target is refused, the others replicate, the run fails" refuses_changed
zfs rollback "$(zfs list -H -t snapshot -d 1 -o name -s createtxg "$dst/replica/machines/m-a" | tail -1)"

# A machine deleted here stays there.
zfs destroy -r "$src/machines/m-b"
sleep 1
replicate --verify-data > "$work/run5.log"
kept_there() {
  zfs list -H "$dst/replica/machines/m-b" >/dev/null &&
    grep -q "kept on the target only (deleted here): $dst/replica/machines/m-b" "$work/run5.log" &&
    [ "$(status)" = "ubuntu=ok m-a=ok m-c=ok" ]
}
check "a disk deleted here stays on the target and is reported" kept_there
retention() {
  [ "$(count "$src/machines/m-a" hearth-repl-)" = 2 ] && [ "$(count "$dst/replica/machines/m-a" hearth-repl-)" = 2 ]
}
check "retention: 2 replication snapshots here, --keep-target 2 there" retention
restore_point() {
  # The newest restore point there is the disk as it is here.
  local there here
  there=$(zfs list -H -t snapshot -d 1 -o name -s createtxg "$dst/replica/machines/m-a" | tail -1)
  zfs set snapdev=visible "$dst/replica/machines/m-a"; zfs set snapdev=visible "$src/machines/m-a"
  udevadm settle; sleep 1
  here=$(sha256sum "/dev/zvol/$src/machines/m-a@${there#*@}" | cut -d' ' -f1)
  [ "$here" = "$(sha256sum "/dev/zvol/$there" | cut -d' ' -f1)" ]
}
check "the target's newest restore point has this host's bytes" restore_point
sleep 1
"$here/hearth-replicate.sh" --pool "$src" --target "$dst/replica" --keep-target 0 > /dev/null
check "--keep-target 0 deletes nothing on the target" test "$(count "$dst/replica/machines/m-a" hearth-repl-)" = 3
"$here/hearth-replicate.sh" --prune-replica --target "$dst/replica" --keep-target 1 > "$work/prune.log"
pruned_there() {
  [ "$(count "$dst/replica/machines/m-a" hearth-repl-)" = 1 ] && [ "$(count "$dst/replica/images/ubuntu" hearth-repl-)" = 1 ] &&
    zfs list -H "$dst/replica/images/ubuntu@base" >/dev/null
}
check "--prune-replica applies retention on the replica host itself, never @base" pruned_there

echo "smoke-replication: $pass passed, $failed failed"
[ "$failed" = 0 ]
