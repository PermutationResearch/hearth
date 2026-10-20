#!/usr/bin/env bash
# Slice 1 smoke test: the real lifecycle on a real host. Run as root on Linux
# with KVM, ZFS and firecracker installed.
#
#   sudo scripts/smoke-slice1.sh --hearth-host ./hearth-host \
#     --kernel vmlinux --rootfs-squashfs ubuntu-24.04.squashfs \
#     [--nixos-kernel result-1 --nixos-rootfs-ext4 result] [--keep]
#
# The NixOS pair comes from `nix build ./images/nixos#rootfs ./images/nixos#kernel`.
#
# It uses its own state root and a file-backed pool, so it never touches a
# real /var/lib/hearth or pool. Without --keep it removes both at the end.
set -euo pipefail

HH="" KERNEL="" SQUASH="" NIX_KERNEL="" NIX_EXT4="" KEEP=0
while [ $# -gt 0 ]; do
  case "$1" in
    --hearth-host) HH="$2"; shift 2 ;;
    --kernel) KERNEL="$2"; shift 2 ;;
    --rootfs-squashfs) SQUASH="$2"; shift 2 ;;
    --nixos-kernel) NIX_KERNEL="$2"; shift 2 ;;
    --nixos-rootfs-ext4) NIX_EXT4="$2"; shift 2 ;;
    --keep) KEEP=1; shift ;;
    *) echo "unknown argument $1" >&2; exit 2 ;;
  esac
done
[ -n "$HH" ] && [ -n "$KERNEL" ] && [ -n "$SQUASH" ] || { sed -n '2,11p' "$0"; exit 2; }
[ "$(id -u)" = 0 ] || { echo "run as root" >&2; exit 2; }

export HEARTH_ROOT=/var/lib/hearth-smoke
export HEARTH_POOL=hearthsmoke
POOL_FILE=/var/lib/hearthsmoke.img
hh() { "$HH" "$@"; }
fails=0
pass() { echo "PASS  $*"; }
fail() { echo "FAIL  $*"; fails=$((fails + 1)); }
expect() { # expect <description> <expected> <actual>
  if [ "$2" = "$3" ]; then pass "$1"; else fail "$1: expected [$2], got [$3]"; fi
}
field() { hh machine show "$1" | jq -r "$2"; }
on() { local m="$1"; shift; hh machine ssh "$m" -- "$@"; }
hostname_of() { on "$1" cat /proc/sys/kernel/hostname; }

# Certificate login as the control plane will hand it out: a user CA, and
# short-lived certs whose principal names one machine.
CERTS=$(mktemp -d)
ssh-keygen -q -t ed25519 -N '' -C hearth-smoke-ca -f "$CERTS/ca"
mkcert() { # mkcert <keyname> <principal>
  ssh-keygen -q -t ed25519 -N '' -f "$CERTS/$1"
  ssh-keygen -q -s "$CERTS/ca" -I "$1" -n "$2" -V -1m:+5m "$CERTS/$1.pub"
}
cert_ssh() { # cert_ssh <machine> <keyname> <command>
  ssh -i "$CERTS/$2" -o CertificateFile="$CERTS/$2-cert.pub" -o IdentitiesOnly=yes \
    -o UserKnownHostsFile="$HEARTH_ROOT/machines/$1/known_hosts" -o StrictHostKeyChecking=yes \
    -o BatchMode=yes -o ConnectTimeout=5 -o LogLevel=ERROR "root@$(field "$1" .guest_ip)" "$3" 2>/dev/null
}
mkcert for-alpha m-alpha
mkcert for-other m-other
mkcert for-nix1 m-nix1

cleanup() {
  rm -rf "$CERTS"
  [ "$KEEP" = 1 ] && return
  for m in $(ls "$HEARTH_ROOT/machines" 2>/dev/null); do hh machine stop "$m" >/dev/null 2>&1 || true; done
  zpool destroy "$HEARTH_POOL" 2>/dev/null || true
  rm -rf "$HEARTH_ROOT" "$POOL_FILE"
}
trap cleanup EXIT

if ! zpool list "$HEARTH_POOL" >/dev/null 2>&1; then
  truncate -s 8G "$POOL_FILE"
  zpool create -f "$HEARTH_POOL" "$POOL_FILE"
fi

echo "== image"
hh image import ubuntu --kernel "$KERNEL" --rootfs-squashfs "$SQUASH" --size-gib 2

echo "== create, start, write"
hh machine create alpha --image ubuntu --vcpus 2 --mem-mib 512 --user-ca "$CERTS/ca.pub" --principal m-alpha
ip_before=$(field alpha .guest_ip)
hh machine start alpha
expect "hostname is the machine name" alpha "$(hostname_of alpha)"
on alpha 'echo persisted > /root/marker && sync'

echo "== certificate login"
expect "cert with the machine's principal logs in" alpha "$(cert_ssh alpha for-alpha 'cat /proc/sys/kernel/hostname')"
expect "cert for another principal is refused" refused "$(cert_ssh alpha for-other true && echo accepted || echo refused)"
expect "rpc show reports the address" "$ip_before" "$(echo '{"op":"show","name":"alpha"}' | hh rpc | jq -r .result.guest_ip)"
expect "rpc refuses unknown fields" false "$(echo '{"op":"show","name":"alpha","x":1}' | hh rpc | jq -r .ok)"

echo "== stop and start keep disk, name and address"
expect "stop is clean" "stopped alpha" "$(hh machine stop alpha)"
expect "state after stop" stopped "$(field alpha .power.state)"
hh machine start alpha
expect "address unchanged" "$ip_before" "$(field alpha .guest_ip)"
expect "marker survived stop/start" persisted "$(on alpha cat /root/marker)"
hh machine stop alpha >/dev/null

echo "== resize while stopped"
hh machine resize alpha --vcpus 4 --mem-mib 1024 --disk-gib 3
hh machine start alpha
expect "vcpus after resize" 4 "$(on alpha nproc)"
mem_kib=$(on alpha "awk '/MemTotal/ {print \$2}' /proc/meminfo")
[ "$mem_kib" -gt 900000 ] && pass "memory after resize (${mem_kib} KiB)" || fail "memory after resize: ${mem_kib} KiB"
root_kib=$(on alpha "df -k --output=size / | tail -1 | tr -d ' '")
[ "$root_kib" -gt 2900000 ] && pass "root filesystem grew (${root_kib} KiB)" || fail "root filesystem size ${root_kib} KiB"
expect "marker survived resize" persisted "$(on alpha cat /root/marker)"
refused=$(hh machine resize alpha --vcpus 2 2>&1 || true)
case "$refused" in *"stop it before resizing"*) pass "resize refused while running" ;; *) fail "resize while running: $refused" ;; esac
hh machine stop alpha >/dev/null

echo "== clone diverges and gets its own identity"
hh machine clone alpha beta
hh machine start alpha
hh machine start beta
expect "clone hostname" beta "$(hostname_of beta)"
expect "source's cert does not open the clone" refused "$(cert_ssh beta for-alpha true && echo accepted || echo refused)"
expect "source's cert still opens the source" alpha "$(cert_ssh alpha for-alpha 'cat /proc/sys/kernel/hostname')"
expect "clone inherited data" persisted "$(on beta cat /root/marker)"
on beta 'echo beta-only > /root/beta-only && sync'
expect "source does not see clone writes" absent "$(on alpha 'cat /root/beta-only 2>/dev/null || echo absent')"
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
hh machine start beta
expect "clone data after source deletion" beta-only "$(on beta cat /root/beta-only)"
hh machine stop beta >/dev/null
hh machine delete beta
expect "no machines left" "" "$(ls "$HEARTH_ROOT/machines")"

if [ -n "$NIX_KERNEL$NIX_EXT4" ]; then
  [ -n "$NIX_KERNEL" ] && [ -n "$NIX_EXT4" ] || { echo "--nixos-kernel and --nixos-rootfs-ext4 go together" >&2; exit 2; }
  echo "== NixOS image from the flake"
  hh image import nixos --os nixos --kernel "$NIX_KERNEL" --rootfs-ext4 "$NIX_EXT4" --size-gib 4
  hh machine create nix1 --image nixos --vcpus 2 --mem-mib 1024 --user-ca "$CERTS/ca.pub" --principal m-nix1
  hh machine start nix1
  expect "NixOS hostname is the machine name" nix1 "$(hostname_of nix1)"
  expect "NixOS accepts its cert" nix1 "$(cert_ssh nix1 for-nix1 'cat /proc/sys/kernel/hostname')"
  expect "NixOS refuses another principal" refused "$(cert_ssh nix1 for-other true && echo accepted || echo refused)"
  expect "it is NixOS" yes "$(on nix1 'test -e /etc/NIXOS && nixos-version >/dev/null && echo yes')"
  expect "no failed systemd units" 0 "$(on nix1 'systemctl --failed --no-legend --plain | wc -l')"
  expect "store registered on first boot" ok "$(on nix1 'nix-store --verify-path /run/current-system >/dev/null 2>&1 && echo ok')"
  root_kib=$(on nix1 "df -k --output=size / | tail -1 | tr -d ' '")
  [ "$root_kib" -gt 3800000 ] && pass "root filesystem fills the 4 GiB volume (${root_kib} KiB)" || fail "root filesystem ${root_kib} KiB"
  on nix1 'echo nix-persisted > /root/marker && sync'
  expect "NixOS stop is clean" "stopped nix1" "$(hh machine stop nix1)"
  hh machine start nix1
  expect "NixOS marker survived stop/start" nix-persisted "$(on nix1 cat /root/marker)"
  hh machine stop nix1 >/dev/null
  hh machine clone nix1 nix2
  hh machine start nix2
  expect "NixOS clone hostname" nix2 "$(hostname_of nix2)"
  expect "NixOS clone inherited data" nix-persisted "$(on nix2 cat /root/marker)"
  hh machine stop nix2 >/dev/null
  hh machine delete nix1
  hh machine delete nix2
fi

echo
if [ "$fails" = 0 ]; then echo "SMOKE PASSED"; else echo "SMOKE FAILED: $fails check(s)"; exit 1; fi
