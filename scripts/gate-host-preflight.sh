#!/usr/bin/env bash
# Read-only check of a host for the real-stack gate (docs/operations/real-stack-host.md):
# x86_64, KVM, systemd 257+ with PrivatePIDs=, cgroup v2 delegation, ZFS, the
# FHS tool paths hearth-host requires, capacity and a free reserved ID range.
#
#   sudo bash gate-host-preflight.sh [--id-base N]
#
# It installs and changes nothing. One check starts a transient no-op unit
# (`systemd-run --property=PrivatePIDs=yes /bin/true`), the only reliable test
# of that setting. Exit 0 when nothing FAILed; WARN lines are advisory.
set -uo pipefail

# The filesystem helper takes ID_BASE; jail slots take the 65536 after it.
ID_BASE=1999999
while [ $# -gt 0 ]; do
  case "$1" in
    --id-base) ID_BASE="$2"; shift 2 ;;
    *) echo "unknown argument $1" >&2; exit 2 ;;
  esac
done
[ "$(id -u)" = 0 ] || { echo "run as root (sudo): KVM, cgroup and unit checks need it" >&2; exit 2; }

fails=0 warns=0
pass() { printf 'PASS  %s\n' "$*"; }
warn() { printf 'WARN  %s\n' "$*"; warns=$((warns + 1)); }
fail() { printf 'FAIL  %s\n' "$*"; fails=$((fails + 1)); }
have() { command -v "$1" >/dev/null 2>&1; }

# Architecture and virtualization.
arch=$(uname -m)
if [ "$arch" = x86_64 ]; then pass "architecture x86_64"; else fail "architecture is $arch, the gate needs x86_64"; fi
if grep -qwE 'vmx|svm' /proc/cpuinfo; then pass "CPU virtualization flags (vmx/svm)"; else fail "no vmx/svm flag: hardware virtualization is off or not passed through"; fi
if [ -c /dev/kvm ]; then
  if python3 - <<'PY'
import fcntl, os
fd = os.open("/dev/kvm", os.O_RDWR)
version = fcntl.ioctl(fd, 0xAE00)  # KVM_GET_API_VERSION
raise SystemExit(0 if version == 12 else 1)
PY
  then pass "/dev/kvm answers KVM_GET_API_VERSION (12)"; else fail "/dev/kvm exists but does not answer"; fi
else
  fail "/dev/kvm missing (load kvm_intel/kvm_amd; on a cloud VM enable nested virtualization)"
fi
virt=$(systemd-detect-virt 2>/dev/null || true)
case "$virt" in
  none|"") pass "bare metal (systemd-detect-virt: none)" ;;
  *) warn "running under $virt: nested KVM works but guest I/O is slower; record it with the results" ;;
esac

# systemd and cgroup v2.
sd=$(systemctl --version 2>/dev/null | awk 'NR == 1 { print $2 }')
if [[ "$sd" =~ ^[0-9]+$ ]] && [ "$sd" -ge 257 ]; then pass "systemd $sd (257+ has PrivatePIDs=)"; else fail "systemd ${sd:-unknown}: PrivatePIDs= needs 257 or later"; fi
if systemd-run --quiet --wait --collect --property=PrivatePIDs=yes /bin/true 2>/dev/null; then
  pass "a transient unit with PrivatePIDs=yes runs"
else
  fail "systemd-run --property=PrivatePIDs=yes failed (the filesystem appliance cannot start)"
fi
if [ -f /sys/fs/cgroup/cgroup.controllers ]; then pass "cgroup v2 unified hierarchy"; else fail "cgroup v2 is not the unified hierarchy"; fi
for c in memory pids; do
  if grep -qw "$c" /sys/fs/cgroup/cgroup.controllers 2>/dev/null; then pass "cgroup controller $c available"; else fail "cgroup controller $c not available"; fi
  if grep -qw "$c" /sys/fs/cgroup/system.slice/cgroup.subtree_control 2>/dev/null; then pass "system.slice delegates $c"; else fail "system.slice does not delegate $c (the appliance needs it)"; fi
done

# The fixed paths hearth-host runs, canonicalized, must be root-owned and not
# group/world-writable all the way up (as sys/filesystem.rs checks).
trusted() {
  python3 - "$1" <<'PY'
import os, stat, sys
path = os.path.realpath(sys.argv[1])
if not os.path.isfile(path):
    sys.exit(1)
current = "/"
for part in [p for p in path.split("/") if p]:
    current = os.path.join(current, part)
    st = os.lstat(current)
    if stat.S_ISLNK(st.st_mode) or st.st_uid != 0 or st.st_mode & 0o022:
        sys.exit(1)
PY
}
for bin in /usr/bin/systemd-run /usr/bin/systemctl /usr/bin/python3 /usr/bin/mknod /usr/bin/kill; do
  if [ -e "$bin" ] && trusted "$bin"; then pass "$bin present with trusted ancestry"; else fail "$bin missing or not root-owned all the way up (NixOS needs these links)"; fi
done

# ZFS and the tools the host and the smoke call.
if [ -d /sys/module/zfs ] || modprobe -n zfs 2>/dev/null; then pass "ZFS kernel module loaded or loadable"; else fail "no ZFS kernel module"; fi
for tool in zfs zpool ip nft jq ssh ssh-keygen stat findmnt curl awk sed; do
  if have "$tool"; then pass "tool $tool"; else fail "tool $tool missing"; fi
done
if ip -j link show >/dev/null 2>&1; then pass "ip supports JSON output"; else fail "ip -j link show failed (iproute2 too old)"; fi
if nft list tables >/dev/null 2>&1; then pass "nftables usable"; else fail "nft list tables failed"; fi
if have zfs; then
  zv=$(zfs version 2>/dev/null | head -1)
  pass "zfs userland: ${zv:-unknown}"
  if zpool list -H -o name 2>/dev/null | grep -q '^hearthsmoke'; then warn "leftover hearthsmoke* pool present"; fi
fi
if nft list tables 2>/dev/null | grep -q 'hearth'; then warn "nftables tables named hearth* already exist"; fi

# Capacity: the smoke admits a run with 16 GiB free on the state and pool
# filesystems (/var/lib); the images and appliance need room besides.
free_kib=$(df -Pk /var/lib | awk 'NR == 2 { print $4 }')
if [ "${free_kib:-0}" -ge $((40 * 1024 * 1024)) ]; then pass "free on /var/lib: $((free_kib / 1048576)) GiB"
elif [ "${free_kib:-0}" -ge $((16 * 1024 * 1024)) ]; then warn "free on /var/lib: $((free_kib / 1048576)) GiB (16 GiB admits the smoke; 40 GiB recommended)"
else fail "free on /var/lib: $((${free_kib:-0} / 1048576)) GiB, the smoke needs 16 GiB"; fi
mem_kib=$(awk '/^MemTotal:/ { print $2 }' /proc/meminfo)
if [ "$mem_kib" -ge $((8 * 1024 * 1024 - 262144)) ]; then pass "memory $((mem_kib / 1024)) MiB"
elif [ "$mem_kib" -ge $((4 * 1024 * 1024 - 262144)) ]; then warn "memory $((mem_kib / 1024)) MiB (8 GiB recommended)"
else fail "memory $((mem_kib / 1024)) MiB, needs at least 4 GiB"; fi
cpus=$(nproc)
if [ "$cpus" -ge 4 ]; then pass "$cpus CPUs"; else warn "$cpus CPUs (4 recommended)"; fi

# A free numeric range for the filesystem helper and jail slots: none of
# ID_BASE..ID_BASE+65537 may belong to an account, group or subordinate range.
if python3 - "$ID_BASE" <<'PY'
import sys
base = int(sys.argv[1]); end = base + 65537
if base < 65536:
    sys.exit(1)
for path in ("/etc/passwd", "/etc/group"):
    for line in open(path):
        fields = line.split(":")
        if len(fields) > 2 and fields[2].isdigit() and base <= int(fields[2]) <= end:
            sys.exit(1)
for path in ("/etc/subuid", "/etc/subgid"):
    try:
        for line in open(path):
            _, start, count = line.strip().split(":")
            if int(start) <= end and base <= int(start) + int(count):
                sys.exit(1)
    except FileNotFoundError:
        pass
PY
then pass "IDs $ID_BASE..$((ID_BASE + 65537)) are unused"; else fail "IDs $ID_BASE..$((ID_BASE + 65537)) overlap an account or subordinate range (pass --id-base)"; fi

# Outbound access for the downloads (or copy the artifacts over instead).
for url in https://github.com https://s3.amazonaws.com/spec.ccfc.min/; do
  if curl -fsSI --max-time 10 "$url" >/dev/null 2>&1; then pass "reaches $url"; else warn "cannot reach $url (artifacts can be copied over SSH instead)"; fi
done

# shellcheck source=/dev/null
. /etc/os-release 2>/dev/null && pass "OS: ${PRETTY_NAME:-unknown}"
echo "---"
echo "summary: $fails failed, $warns warnings"
[ "$fails" = 0 ]
