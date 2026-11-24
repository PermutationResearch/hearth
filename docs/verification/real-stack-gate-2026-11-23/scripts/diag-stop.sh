#!/usr/bin/env bash
# Measure the gap between hearth-host's "VMM exited" and the jail cgroup emptying.
# Run as root with host.env. Uses its own root and pool and removes both.
set -uo pipefail
G=/var/lib/hearth-gate
HH=/usr/local/bin/hearth-host
export HEARTH_ROOT=$G/diag HEARTH_POOL=hearthdiag
POOL_FILE=$G/diag.img
[ -e "$HEARTH_ROOT" ] || [ -e "$POOL_FILE" ] && { echo "refusing pre-existing diag state" >&2; exit 2; }
install -d -m 0700 "$HEARTH_ROOT"; truncate -s 8G "$POOL_FILE"; chmod 0600 "$POOL_FILE"
zpool create "$HEARTH_POOL" "$POOL_FILE"
CERTS=$(mktemp -d); ssh-keygen -q -t ed25519 -N '' -f "$CERTS/ca"
"$HH" image import ubuntu --kernel $G/images/vmlinux-6.1.155 --rootfs-squashfs $G/images/ubuntu-24.04.squashfs --size-gib 2 >/dev/null
"$HH" machine create m1 --image ubuntu --vcpus 2 --mem-mib 512 --user-ca "$CERTS/ca.pub" >/dev/null
jq -nc '{op:"start",name:"m1",accounts:[{name:"alice",uid:2000}]}' | "$HH" rpc | jq -c '{ok}'
CG=/sys/fs/cgroup/hearth.slice/m1
pid=$("$HH" machine show m1 | jq -r .power.pid)
echo "vmm pid $pid; threads in jail cgroup: $(wc -l < $CG/cgroup.threads); procs: $(tr '\n' ' ' < $CG/cgroup.procs)"
( end=$(( $(date +%s) + 60 ))
  while [ "$(date +%s)" -lt "$end" ]; do
    ev=$(grep populated $CG/cgroup.events 2>/dev/null || echo "gone")
    th=$(wc -l < $CG/cgroup.threads 2>/dev/null || echo -)
    cm=$(tr -d '\0' < /proc/$pid/cmdline 2>/dev/null | wc -c)
    st=$(awk '{print $3}' /proc/$pid/stat 2>/dev/null || echo -)
    echo "$(date +%s.%N | cut -c1-14) $ev threads=$th leader_state=$st cmdline_bytes=$cm"
    [ "$ev" = "gone" ] && break
    sleep 0.02
  done ) > $G/diag-sampler.log &
sampler=$!
sleep 0.5
t0=$(date +%s.%N | cut -c1-14)
out=$("$HH" machine stop m1 2>&1); rc=$?
t1=$(date +%s.%N | cut -c1-14)
echo "stop rc=$rc start=$t0 end=$t1: $out"
sleep 3
out2=$("$HH" machine stop m1 2>&1); echo "second stop rc=$?: $out2"
kill "$sampler" 2>/dev/null; wait "$sampler" 2>/dev/null
echo "--- sampler transitions (state changes only)"
awk '{key=$2" "$3" "$4" "$5" "$6; if (key != prev) print; prev=key}' $G/diag-sampler.log
echo "--- cleanup"
"$HH" machine delete m1 && zpool destroy "$HEARTH_POOL" && rm -f "$POOL_FILE" && rm -rf "$HEARTH_ROOT" "$CERTS" && echo "diag state removed"
