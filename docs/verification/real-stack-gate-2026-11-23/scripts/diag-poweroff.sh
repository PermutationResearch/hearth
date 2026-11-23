#!/usr/bin/env bash
# A/B on x86_64: does Hearth's forced guest poweroff end Firecracker, and does
# Firecracker's SendCtrlAltDel (guest reboot -> CPU reset -> VMM exit) end it?
# Run as root with host.env. Own root and pool; both removed at the end.
set -uo pipefail
G=/var/lib/hearth-gate
HH=/usr/local/bin/hearth-host
export HEARTH_ROOT=$G/diag2 HEARTH_POOL=hearthdiag2
POOL_FILE=$G/diag2.img
[ -e "$HEARTH_ROOT" ] || [ -e "$POOL_FILE" ] && { echo "refusing pre-existing diag2 state" >&2; exit 2; }
install -d -m 0700 "$HEARTH_ROOT"; truncate -s 8G "$POOL_FILE"; chmod 0600 "$POOL_FILE"
zpool create "$HEARTH_POOL" "$POOL_FILE"
CERTS=$(mktemp -d); ssh-keygen -q -t ed25519 -N '' -f "$CERTS/ca"
"$HH" image import ubuntu --kernel $G/images/vmlinux-6.1.155 --rootfs-squashfs $G/images/ubuntu-24.04.squashfs --size-gib 2 >/dev/null
"$HH" machine create m1 --image ubuntu --vcpus 2 --mem-mib 512 --user-ca "$CERTS/ca.pub" >/dev/null
start() { jq -nc '{op:"start",name:"m1",accounts:[{name:"alice",uid:2000}]}' | "$HH" rpc | jq -c '{ok}'; }
alive() { [ -d "/proc/$1" ] && [ "$(awk '{print $3}' "/proc/$1/stat" 2>/dev/null)" != Z ]; }
wait_exit() { # wait_exit <pid> <label>; up to 40 s
  local t0=$(date +%s.%N) i
  for i in $(seq 1 400); do
    alive "$1" || { echo "$2: VMM exited after $(echo "$(date +%s.%N) - $t0" | bc | cut -c1-5) s"; return 0; }
    sleep 0.1
  done
  echo "$2: VMM still running after 40 s (guest port 22 $(timeout 3 bash -c "</dev/tcp/$ip/22" 2>/dev/null && echo open || echo closed))"
  return 1
}
force_stop() { "$HH" machine stop m1 >/dev/null 2>&1; sleep 1; "$HH" machine stop m1 2>&1 | tail -1; }

echo "== A: the forced root poweroff hearth-host sends"
start
pid=$("$HH" machine show m1 | jq -r .power.pid); ip=$("$HH" machine show m1 | jq -r .guest_ip)
KEY=$(find "$HEARTH_ROOT" -maxdepth 2 -type f -name '*operator*' ! -name '*.pub' | head -1)
echo "vmm $pid, guest $ip, operator key $KEY"
ssh -i "$KEY" -o UserKnownHostsFile="$HEARTH_ROOT/machines/m1/known_hosts" -o StrictHostKeyChecking=yes \
  -o BatchMode=yes -o ConnectTimeout=5 -o LogLevel=ERROR "root@$ip" systemctl poweroff; echo "ssh exit $?"
wait_exit "$pid" "poweroff" || force_stop

echo "== B: Firecracker SendCtrlAltDel"
start
pid=$("$HH" machine show m1 | jq -r .power.pid); ip=$("$HH" machine show m1 | jq -r .guest_ip)
sock=$(find /srv/hearth-jail -type s 2>/dev/null | head -1)
echo "vmm $pid, api socket $sock"
curl -sS --unix-socket "$sock" -X PUT http://localhost/actions -H 'Content-Type: application/json' \
  -d '{"action_type":"SendCtrlAltDel"}' -w 'http %{http_code}\n'
wait_exit "$pid" "ctrl-alt-del" || force_stop
echo "m1 after B: $("$HH" machine show m1 2>&1 | jq -c .power 2>/dev/null)"

echo "== cleanup"
"$HH" machine stop m1 >/dev/null 2>&1
"$HH" machine delete m1 && zpool destroy "$HEARTH_POOL" && rm -f "$POOL_FILE" && rm -rf "$HEARTH_ROOT" "$CERTS" && echo "diag2 state removed"
