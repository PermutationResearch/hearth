#!/usr/bin/env bash
# Slice 1 smoke test: the real lifecycle on a real host. Run as root on Linux
# with KVM, ZFS and firecracker installed.
#
#   sudo scripts/smoke-slice1.sh --hearth-host ./hearth-host \
#     --kernel vmlinux --rootfs-squashfs ubuntu-24.04.squashfs \
#     [--nixos-kernel result-1 --nixos-rootfs-ext4 result] [--keep] [--qualify]
#
# The NixOS pair comes from `nix build ./images/nixos#rootfs ./images/nixos#kernel`.
#
# It reserves a fresh state root and file-backed pool for each invocation.
# Without --keep, proven-owned resources are removed; uncertain state is retained.
# Guest commands use a per-person certificate and the fixed unprivileged dispatcher.
# Physical-host identity qualification still requires the complete acceptance gate.
# --qualify is for a qualification run: it refuses to start without the NixOS
# pair, so a run can never pass with the NixOS machines skipped.
set -euo pipefail

HH="" KERNEL="" SQUASH="" NIX_KERNEL="" NIX_EXT4="" KEEP=0 QUALIFY=0
while [ $# -gt 0 ]; do
  case "$1" in
    --hearth-host) HH="$2"; shift 2 ;;
    --kernel) KERNEL="$2"; shift 2 ;;
    --rootfs-squashfs) SQUASH="$2"; shift 2 ;;
    --nixos-kernel) NIX_KERNEL="$2"; shift 2 ;;
    --nixos-rootfs-ext4) NIX_EXT4="$2"; shift 2 ;;
    --keep) KEEP=1; shift ;;
    --qualify) QUALIFY=1; shift ;;
    *) echo "unknown argument $1" >&2; exit 2 ;;
  esac
done
[ -n "$HH" ] && [ -n "$KERNEL" ] && [ -n "$SQUASH" ] || { sed -n '2,11p' "$0"; exit 2; }
if [ "$QUALIFY" = 1 ] && { [ -z "$NIX_KERNEL" ] || [ -z "$NIX_EXT4" ]; }; then
  echo "--qualify needs --nixos-kernel and --nixos-rootfs-ext4: a qualification run never skips the NixOS machines" >&2
  exit 2
fi
[ "$(id -u)" = 0 ] || { echo "run as root" >&2; exit 2; }

# Each invocation owns fresh resources. Never adopt a pool or state left by
# another run; an uncertain creation or cleanup is retained for reconciliation.
umask 077
SMOKE_TOKEN=$(python3 -c 'import secrets; print(secrets.token_hex(12))')
export HEARTH_ROOT="${HEARTH_SMOKE_ROOT:-/var/lib/hearth-smoke-$SMOKE_TOKEN}"
export HEARTH_POOL="${HEARTH_SMOKE_POOL:-hearthsmoke$SMOKE_TOKEN}"
POOL_FILE="${HEARTH_SMOKE_POOL_FILE:-/var/lib/hearthsmoke-$SMOKE_TOKEN.img}"
ROOT_CREATED=0 FILE_CREATED=0 POOL_ATTEMPTED=0 POOL_CREATED=0
ROOT_ID="" FILE_ID="" POOL_GUID="" CERTS=""
if ! python3 - "$HEARTH_ROOT" "$POOL_FILE" "$HEARTH_POOL" <<'PY'
import os, re, sys
for path in sys.argv[1:3]:
    if not os.path.isabs(path) or os.path.normpath(path) != path or path == "/":
        sys.exit("refusing non-normalized smoke resource path")
    if os.path.lexists(path):
        sys.exit("refusing pre-existing smoke resource: " + path)
if sys.argv[1] == sys.argv[2] or not re.fullmatch(r"[a-z][a-z0-9_-]{0,62}", sys.argv[3]):
    sys.exit("refusing invalid smoke resource identity")
PY
then exit 2; fi
if ! SMOKE_POOLS=$(zpool list -H -o name); then
  echo "cannot inventory ZFS pools; refusing smoke allocation" >&2
  exit 2
fi
case $'\n'"$SMOKE_POOLS"$'\n' in
  *$'\n'"$HEARTH_POOL"$'\n'*) echo "refusing pre-existing smoke pool: $HEARTH_POOL" >&2; exit 2 ;;
esac
# The sparse pool can ultimately consume 8 GiB. Require that budget plus
# the 8 GiB image-work reserve on both resource filesystems before allocating.
# This is an admission check, not a reservation against other host workloads.
check_capacity() {
  local report free_kib
  if ! report=$(df -Pk "$1"); then
    echo "cannot measure smoke capacity at $1; refusing allocation" >&2
    return 1
  fi
  free_kib=$(awk 'NR == 2 { print $4 }' <<< "$report")
  if [[ ! "$free_kib" =~ ^[0-9]{1,15}$ ]]; then
    echo "invalid smoke capacity at $1; refusing allocation" >&2
    return 1
  fi
  if (( 10#$free_kib < 16 * 1024 * 1024 )); then
    echo "insufficient smoke capacity at $1: need 16 GiB (8 GiB pool plus 8 GiB reserve)" >&2
    return 1
  fi
}
for resource in "$HEARTH_ROOT" "$POOL_FILE"; do
  parent=${resource%/*}
  check_capacity "${parent:-/}" || exit 2
done

hh() { "$HH" "$@"; }
fails=0
pass() { echo "PASS  $*"; }
fail() { echo "FAIL  $*"; fails=$((fails + 1)); }
expect() { # expect <description> <expected> <actual>
  if [ "$2" = "$3" ]; then pass "$1"; else fail "$1: expected [$2], got [$3]"; fi
}
field() { hh machine show "$1" | jq -r "$2"; }
clock_matches_host() { # clock_matches_host <machine> <description>
  # Read between two host readings, so a slow login cannot look like clock skew.
  local before guest after
  before=$(date -u +%s)
  guest=$(on "$1" 'date -u +%s') || guest=""
  after=$(date -u +%s)
  case "$guest" in
    "" | *[!0-9]*) fail "$2: the guest gave no time: [$guest]"; return 0 ;;
  esac
  if [ "$guest" -ge $((before - 2)) ] && [ "$guest" -le $((after + 2)) ]; then
    pass "$2"
  else
    fail "$2: guest $guest, host between $before and $after"
  fi
}
on() {
  local m="$1" command; shift
  if [ "$#" = 1 ]; then command="$1"; else printf -v command '%q ' "$@"; fi
  cert_ssh "$m" "for-$m" "$command"
}
start() {
  local reply
  reply=$(jq -nc --arg name "$1" '{op:"start",name:$name,accounts:[{name:"alice",uid:2000}]}' | hh rpc)
  jq -e '.ok == true and .result.accounts.policy == "unprivileged-v1" and .result.accounts.active == ["alice"]' <<< "$reply" >/dev/null || {
    echo "unqualified account start: $reply" >&2; return 1;
  }
}
hostname_of() { on "$1" cat /proc/sys/kernel/hostname; }

owned_resources() {
  python3 - "$HEARTH_ROOT" "$ROOT_ID" "$POOL_FILE" "$FILE_ID" "$FILE_CREATED" "$SMOKE_TOKEN" <<'PY'
import os, stat, sys
root, root_id, backing, file_id, file_created, token = sys.argv[1:]
def identity(path, expected, directory):
    st = os.lstat(path)
    kind = stat.S_ISDIR(st.st_mode) if directory else stat.S_ISREG(st.st_mode)
    return kind and st.st_uid == os.geteuid() and not st.st_mode & 0o022 and f"{st.st_dev}:{st.st_ino}" == expected
try:
    # This durable intent means an appliance may still own a block device.
    # Even a broken link or malformed marker requires operator reconciliation.
    try:
        os.lstat(root + "/filesystem-incomplete.json")
    except FileNotFoundError:
        pass
    else:
        sys.exit(1)
    marker = root + "/.hearth-smoke-owner"
    st = os.lstat(marker)
    valid = identity(root, root_id, True) and stat.S_ISREG(st.st_mode) and st.st_nlink == 1 and st.st_uid == os.geteuid() and not st.st_mode & 0o077
    if valid:
        with open(marker, "rb") as stream:
            valid = stream.read(65) == (token + "\n").encode()
    if file_created == "1":
        valid = valid and identity(backing, file_id, False)
    sys.exit(0 if valid else 1)
except OSError:
    sys.exit(1)
PY
}

cleanup() {
  local status=$? safe=1 guid="" machine
  trap - EXIT
  trap '' INT TERM HUP
  if [ -n "$CERTS" ]; then rm -rf -- "$CERTS" || status=1; fi
  if [ "$KEEP" = 1 ]; then
    echo "retained smoke resources: root=$HEARTH_ROOT pool=$HEARTH_POOL backing=$POOL_FILE" >&2
    exit "$status"
  fi
  if [ "$ROOT_CREATED" = 1 ]; then
    if ! owned_resources; then
      echo "smoke cleanup ownership or filesystem-helper state uncertain; preserving state, pool and backing" >&2
      safe=0
    elif [ "$POOL_ATTEMPTED" = 1 ] && { [ "$POOL_CREATED" != 1 ] || [ -z "$POOL_GUID" ]; }; then
      echo "smoke pool creation identity uncertain; preserving resources" >&2
      safe=0
    fi
    if [ "$safe" = 1 ]; then
      for machine in "$HEARTH_ROOT"/machines/*; do
        [ -d "$machine" ] || continue
        if ! hh machine stop "${machine##*/}" >/dev/null 2>&1; then
          echo "smoke guest stop is uncertain; preserving resources" >&2
          safe=0
        fi
      done
    fi
    if [ "$safe" = 1 ] && [ "$POOL_CREATED" = 1 ]; then
      guid=$(zpool get -H -o value guid "$HEARTH_POOL") || safe=0
      if [ "$guid" != "$POOL_GUID" ]; then
        echo "smoke pool GUID changed; preserving resources" >&2
        safe=0
      elif [ "$safe" = 1 ]; then
        # Stopping guests may take time: recheck filesystem ownership at the
        # destructive boundary, not only before issuing the stop requests.
        if owned_resources; then
          zpool destroy "$HEARTH_POOL" || safe=0
        else
          echo "smoke cleanup ownership or filesystem-helper state changed during stop; preserving resources" >&2
          safe=0
        fi
      fi
    fi
    if [ "$safe" = 1 ] && owned_resources; then
      if [ "$FILE_CREATED" = 1 ]; then rm -- "$POOL_FILE" || safe=0; fi
      if [ "$safe" = 1 ]; then rm -rf -- "$HEARTH_ROOT" || safe=0; fi
    else
      safe=0
    fi
    if [ "$safe" != 1 ]; then
      echo "smoke cleanup incomplete; owned state retained for reconciliation" >&2
      if [ "$status" = 0 ]; then status=1; fi
    fi
  fi
  exit "$status"
}
trap cleanup EXIT
trap 'exit 130' INT
trap 'exit 143' TERM
trap 'exit 129' HUP
# Atomic claims close the gap between the read-only inventory and allocation.
mkdir -- "$HEARTH_ROOT"
ROOT_CREATED=1
ROOT_ID=$(python3 -c 'import os,sys; s=os.lstat(sys.argv[1]); print(f"{s.st_dev}:{s.st_ino}")' "$HEARTH_ROOT")
printf '%s\n' "$SMOKE_TOKEN" > "$HEARTH_ROOT/.hearth-smoke-owner"
FILE_ID=$(python3 - "$POOL_FILE" <<'PY'
import os, sys
fd = os.open(sys.argv[1], os.O_WRONLY | os.O_CREAT | os.O_EXCL | os.O_NOFOLLOW, 0o600)
try:
    os.ftruncate(fd, 8 * 1024**3)
    st = os.fstat(fd)
    print(f"{st.st_dev}:{st.st_ino}")
finally:
    os.close(fd)
PY
)
FILE_CREATED=1
POOL_ATTEMPTED=1
zpool create "$HEARTH_POOL" "$POOL_FILE"
POOL_CREATED=1
POOL_GUID=$(zpool get -H -o value guid "$HEARTH_POOL")
[ -n "$POOL_GUID" ] || { echo "missing smoke pool GUID" >&2; exit 1; }

# Certificate login as the control plane will hand it out: a user CA, and
# short-lived certs whose principal names one machine. The one-minute clock
# skew allowance is included in the five-minute total validity interval.
CERTS=$(mktemp -d)
ssh-keygen -q -t ed25519 -N '' -C hearth-smoke-ca -f "$CERTS/ca"
mkcert() { # mkcert <keyname> <principal>
  ssh-keygen -q -t ed25519 -N '' -f "$CERTS/$1"
  printf '%s\n' "$2" > "$CERTS/$1.principal"
  ssh-keygen -q -s "$CERTS/ca" -I "$1" -n "$2" -V -1m:+4m "$CERTS/$1.pub"
}
cert_ssh_as() { # cert_ssh_as <machine> <keyname> <login> <command> [vsock]
  local -a transport_options=()
  if [ "${5:-tcp}" = vsock ]; then
    local proxy
    printf -v proxy '%q ' "$HH" machine connect "$1" 22
    transport_options=(-o "ProxyCommand=$proxy")
  fi
  # Image import and appliance work can outlast an earlier certificate. Each
  # probe gets the same short validity and the key's original principal.
  ssh-keygen -q -s "$CERTS/ca" -I "$2" -n "$(cat "$CERTS/$2.principal")" -V -1m:+4m "$CERTS/$2.pub"
  ssh "${transport_options[@]}" -i "$CERTS/$2" -o CertificateFile="$CERTS/$2-cert.pub" -o IdentitiesOnly=yes \
    -o UserKnownHostsFile="$HEARTH_ROOT/machines/$1/known_hosts" -o StrictHostKeyChecking=yes \
    -o BatchMode=yes -o ConnectTimeout=5 -o LogLevel=ERROR "$3@$(field "$1" .guest_ip)" "$4" 2>/dev/null
}
cert_ssh() { # cert_ssh <machine> <keyname> <command> [vsock]: as alice, the admitted person
  cert_ssh_as "$1" "$2" alice "$3" "${4:-tcp}"
}
for machine in alpha beta nix1 nix2; do mkcert "for-$machine" "$machine.alice"; done
mkcert for-other other.alice
# Another person's certificate for the same machine. Only alice is admitted.
mkcert for-bob alpha.bob

echo "== image"
hh image import ubuntu --kernel "$KERNEL" --rootfs-squashfs "$SQUASH" --size-gib 2

echo "== create, start, write"
hh machine create alpha --image ubuntu --vcpus 2 --mem-mib 512 --user-ca "$CERTS/ca.pub"
ip_before=$(field alpha .guest_ip)
start alpha
expect "hostname is the machine name" alpha "$(hostname_of alpha)"
clock_matches_host alpha "the guest's clock matches the host's at boot"
on alpha 'echo persisted > /home/alice/marker && sync'

echo "== certificate login"
expect "cert with the machine-person principal logs in" alpha "$(cert_ssh alpha for-alpha 'cat /proc/sys/kernel/hostname')"
expect "cert for another principal is refused" refused "$(cert_ssh alpha for-other true && echo accepted || echo refused)"
# The check above refuses a certificate naming another machine. These refuse
# another person's certificate for this machine: alice's account accepts only
# alpha.alice, and bob is not admitted here. Alice's own certificate logging in
# (two lines up) shows SSH and the CA work, so a refusal is about the principal.
expect "another person's cert cannot log in as alice" refused \
  "$(cert_ssh_as alpha for-bob alice true && echo accepted || echo refused)"
expect "another person's cert opens no account on a machine they are not admitted to" refused \
  "$(cert_ssh_as alpha for-bob bob true && echo accepted || echo refused)"
expect "rpc show reports the address" "$ip_before" "$(echo '{"op":"show","name":"alpha"}' | hh rpc | jq -r .result.guest_ip)"
expect "rpc refuses unknown fields" false "$(echo '{"op":"show","name":"alpha","x":1}' | hh rpc | jq -r .ok)"

echo "== stop and start keep disk, name and address"
expect "stop is clean" "stopped alpha" "$(hh machine stop alpha)"
expect "state after stop" stopped "$(field alpha .power.state)"
start alpha
expect "address unchanged" "$ip_before" "$(field alpha .guest_ip)"
clock_matches_host alpha "the guest's clock matches the host's after stop and start"
expect "marker survived stop/start" persisted "$(on alpha cat /home/alice/marker)"
hh machine stop alpha >/dev/null

echo "== resize while stopped"
hh machine resize alpha --vcpus 4 --mem-mib 1024 --disk-gib 3
start alpha
expect "vcpus after resize" 4 "$(on alpha nproc)"
mem_kib=$(on alpha "awk '/MemTotal/ {print \$2}' /proc/meminfo")
[ "$mem_kib" -gt 900000 ] && pass "memory after resize (${mem_kib} KiB)" || fail "memory after resize: ${mem_kib} KiB"
root_kib=$(on alpha "df -k --output=size / | tail -1 | tr -d ' '")
[ "$root_kib" -gt 2900000 ] && pass "root filesystem grew (${root_kib} KiB)" || fail "root filesystem size ${root_kib} KiB"
expect "marker survived resize" persisted "$(on alpha cat /home/alice/marker)"
refused=$(hh machine resize alpha --vcpus 2 2>&1 || true)
case "$refused" in *"stop it before resizing"*) pass "resize refused while running" ;; *) fail "resize while running: $refused" ;; esac
hh machine stop alpha >/dev/null

echo "== clone diverges and gets its own identity"
hh machine clone alpha beta --user-ca "$CERTS/ca.pub"
start alpha
start beta
expect "clone hostname" beta "$(hostname_of beta)"
expect "source's cert does not open the clone" refused "$(cert_ssh beta for-alpha true && echo accepted || echo refused)"
expect "source's cert still opens the source" alpha "$(cert_ssh alpha for-alpha 'cat /proc/sys/kernel/hostname')"
expect "clone inherited data" persisted "$(on beta cat /home/alice/marker)"
on beta 'echo beta-only > /home/alice/beta-only && sync'
expect "source does not see clone writes" absent "$(on alpha 'cat /home/alice/beta-only 2>/dev/null || echo absent')"
[ "$(field alpha .guest_ip)" != "$(field beta .guest_ip)" ] && pass "distinct addresses" || fail "clone shares an address"
[ "$(on alpha cat /etc/machine-id)" != "$(on beta cat /etc/machine-id)" ] && pass "distinct machine-id" || fail "clone shares machine-id"
[ "$(awk '{print $3}' "$HEARTH_ROOT/machines/alpha/known_hosts")" != "$(awk '{print $3}' "$HEARTH_ROOT/machines/beta/known_hosts")" ] \
  && pass "distinct SSH host keys" || fail "clone shares SSH host key"

echo "== crash is reconciled"
kill -KILL "$(field beta .power.pid)"
sleep 1
expect "crashed VMM shows as stopped" stopped "$(field beta .power.state)"
expect "and records why" crashed "$(field beta .power.last_stop)"
ip link show "hth$(field beta .slot)" >/dev/null 2>&1 && fail "tap left behind after crash" || pass "tap removed after crash"

echo "== delete a clone source; the clone keeps its data"
hh machine stop alpha >/dev/null
hh machine delete alpha
start beta
expect "clone data after source deletion" beta-only "$(on beta cat /home/alice/beta-only)"
hh machine stop beta >/dev/null
hh machine delete beta
expect "no machines left" "" "$(ls "$HEARTH_ROOT/machines")"

if [ -n "$NIX_KERNEL$NIX_EXT4" ]; then
  [ -n "$NIX_KERNEL" ] && [ -n "$NIX_EXT4" ] || { echo "--nixos-kernel and --nixos-rootfs-ext4 go together" >&2; exit 2; }
  echo "== NixOS image from the flake"
  hh image import nixos --os nixos --kernel "$NIX_KERNEL" --rootfs-ext4 "$NIX_EXT4" --size-gib 4
  hh machine create nix1 --image nixos --vcpus 2 --mem-mib 1024 --user-ca "$CERTS/ca.pub"
  start nix1
  expect "NixOS hostname is the machine name" nix1 "$(hostname_of nix1)"
  expect "NixOS accepts its cert" nix1 "$(cert_ssh nix1 for-nix1 'cat /proc/sys/kernel/hostname')"
  expect "NixOS refuses another principal" refused "$(cert_ssh nix1 for-other true && echo accepted || echo refused)"
  expect "it is NixOS" yes "$(on nix1 'test -e /etc/NIXOS && nixos-version >/dev/null && echo yes')"
  clock_matches_host nix1 "the NixOS guest's clock matches the host's at boot"
  expect "timesyncd does not run" inactive "$(on nix1 'systemctl is-active systemd-timesyncd || true')"
  # Firecracker's PL031 exists on aarch64 only; x86_64 has no such line to expect.
  if [ "$(uname -m)" = aarch64 ]; then
    if grep -q 'rtc-pl031 .*setting system clock' "$HEARTH_ROOT/machines/nix1/serial.log"; then
      pass "the kernel set the clock from the PL031"
    else
      fail "no rtc-pl031 line in nix1's serial log"
    fi
  fi
  expect "fleet Python/Git tools run as the admitted person" ok "$(on nix1 python3 -c 'import os, pwd, subprocess; assert os.getuid() == 2000 and pwd.getpwuid(os.getuid()).pw_name == "alice"; subprocess.run(["git", "--version"], check=True, stdout=subprocess.DEVNULL); print("ok")')"
  expect "NixOS vsock accepts its cert" nix1 "$(cert_ssh nix1 for-nix1 'cat /proc/sys/kernel/hostname' vsock)"
  expect "NixOS vsock refuses another principal" refused "$(cert_ssh nix1 for-other true vsock && echo accepted || echo refused)"
  failed_units=$(on nix1 'systemctl --failed --no-legend --plain')
  expect "no failed systemd units" "" "$failed_units"
  if [ -n "$failed_units" ]; then
    on nix1 'systemctl show sshd-vsock.socket sshd-vsock@diagnostic.service -p LoadState -p LoadError -p FragmentPath -p DropInPaths -p Listen -p Result; systemctl cat sshd-vsock.socket sshd-vsock@.service' || true
  fi
  expect "store registered on first boot" ok "$(on nix1 'nix-store --verify-path /run/current-system >/dev/null 2>&1 && echo ok')"
  root_kib=$(on nix1 "df -k --output=size / | tail -1 | tr -d ' '")
  [ "$root_kib" -gt 3800000 ] && pass "root filesystem fills the 4 GiB volume (${root_kib} KiB)" || fail "root filesystem ${root_kib} KiB"
  on nix1 'echo nix-persisted > /home/alice/marker && sync'
  expect "NixOS stop is clean" "stopped nix1" "$(hh machine stop nix1)"
  start nix1
  expect "NixOS marker survived stop/start" nix-persisted "$(on nix1 cat /home/alice/marker)"
  clock_matches_host nix1 "the NixOS guest's clock matches the host's after stop and start"
  hh machine stop nix1 >/dev/null
  hh machine clone nix1 nix2 --user-ca "$CERTS/ca.pub"
  start nix2
  expect "NixOS clone hostname" nix2 "$(hostname_of nix2)"
  expect "NixOS clone inherited data" nix-persisted "$(on nix2 cat /home/alice/marker)"
  hh machine stop nix2 >/dev/null
  hh machine delete nix1
  hh machine delete nix2
fi

echo
if [ "$fails" = 0 ]; then echo "SMOKE PASSED"; else echo "SMOKE FAILED: $fails check(s)"; exit 1; fi
