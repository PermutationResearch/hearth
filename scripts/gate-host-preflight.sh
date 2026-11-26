#!/usr/bin/env bash
# Generic x86_64 capability preflight, NOT physical NixOS qualification:
# x86_64, KVM, systemd 257+ with PrivatePIDs=, cgroup v2 delegation (including
# the jail parent's), ZFS, the configured executable paths, capacity, the
# filesystem helper's account and a free reserved ID range.
#
#   sudo bash -c 'set -a; . /etc/hearth/host.env; set +a; bash gate-host-preflight.sh [--id-base N] [--qualify [--vm-type ID [--candidate]]]'
#
# Without /etc/hearth/host.env it checks hearth-host's default paths.
#
# It installs and changes nothing. One check starts a transient no-op unit
# (`systemd-run --property=PrivatePIDs=yes /bin/true`), the only reliable test
# of that setting. Exit 0 when nothing FAILed; WARN lines are advisory.
#
# --qualify is for a qualification run: every WARN is a FAIL instead, so a
# nested-virtualization host, an unknown virtualization identity or a missing
# capacity margin fails rather than passing with a note.
#
# --vm-type ID names the nested VM type a qualification run is on (decision
# H-6). It passes only when ID is in docs/verification/qualified-vm-types.json,
# this host's identity matches the entry, and the entry's evidence is in the
# tree. --candidate marks the first gate run of an unregistered type: it passes
# the virtualization check and qualifies nothing until its logs and a registry
# entry are committed. Both need --qualify.
set -uo pipefail

# The filesystem helper takes ID_BASE; jail slots take the 65536 after it.
ID_BASE=1999999
QUALIFY=0 VM_TYPE="" CANDIDATE=0
while [ $# -gt 0 ]; do
  case "$1" in
    --id-base) ID_BASE="$2"; shift 2 ;;
    --qualify) QUALIFY=1; shift ;;
    --vm-type) VM_TYPE="$2"; shift 2 ;;
    --candidate) CANDIDATE=1; shift ;;
    *) echo "unknown argument $1" >&2; exit 2 ;;
  esac
done
if [ -n "$VM_TYPE" ] && [ "$QUALIFY" != 1 ]; then echo "--vm-type names a qualification run: add --qualify" >&2; exit 2; fi
if [ "$CANDIDATE" = 1 ] && [ -z "$VM_TYPE" ]; then echo "--candidate needs --vm-type ID" >&2; exit 2; fi
[ "$(id -u)" = 0 ] || { echo "run as root (sudo): KVM, cgroup and unit checks need it" >&2; exit 2; }
REPO=$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)
echo "Scope: generic x86_64 capability checks only; exit zero is NOT physical NixOS or released-stack qualification."
echo "Use the generated /etc/hearth/host.env settings for NixOS runtime paths; no FHS links are required."
SYSTEMD_RUN=${HEARTH_FILESYSTEM_SYSTEMD_RUN:-/usr/bin/systemd-run}
SYSTEMCTL=${HEARTH_FILESYSTEM_SYSTEMCTL:-/usr/bin/systemctl}
PYTHON=${HEARTH_FILESYSTEM_PYTHON:-/usr/bin/python3}
MKNOD=${HEARTH_FILESYSTEM_MKNOD:-/usr/bin/mknod}
KILL=${HEARTH_FILESYSTEM_KILL:-/usr/bin/kill}
HYPERVISOR=${HEARTH_FILESYSTEM_HYPERVISOR:-/usr/bin/qemu-system-x86_64}

fails=0 warns=0
pass() { printf 'PASS  %s\n' "$*"; }
fail() { printf 'FAIL  %s\n' "$*"; fails=$((fails + 1)); }
warn() {
  if [ "$QUALIFY" = 1 ]; then fail "$* (--qualify: a warning fails)"; return; fi
  printf 'WARN  %s\n' "$*"; warns=$((warns + 1))
}
have() { command -v "$1" >/dev/null 2>&1; }

# Architecture and virtualization.
arch=$(uname -m)
if [ "$arch" = x86_64 ]; then pass "architecture x86_64 (this preflight's scope only)"; else fail "architecture is $arch, this generic preflight supports x86_64 only"; fi
if grep -qwE 'vmx|svm' /proc/cpuinfo; then pass "CPU virtualization flags (vmx/svm)"; else fail "no vmx/svm flag: hardware virtualization is off or not passed through"; fi
if [ -c /dev/kvm ]; then
  if "$PYTHON" - <<'PY'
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
mem_kib=$(awk '/^MemTotal:/ { print $2 }' /proc/meminfo)
cpus=$(nproc)
if [ -z "$VM_TYPE" ]; then
  case "$virt" in
    none) pass "no virtualization reported (not independent proof of physical hardware)" ;;
    "") warn "virtualization identity unavailable; physical-host status unknown" ;;
    *) warn "running under $virt: nested/virtual capability evidence cannot qualify a physical NixOS host (a nested VM qualifies only as a registered type: --vm-type)" ;;
  esac
else
  vendor=$(cat /sys/class/dmi/id/sys_vendor 2>/dev/null || true)
  product=$(cat /sys/class/dmi/id/product_name 2>/dev/null || true)
  mem_mib=$((${mem_kib:-0} / 1024))
  printf 'INFO  identity: virt=%s sys_vendor=%s product_name=%s vcpus=%s memory_mib=%s\n' \
    "${virt:-unknown}" "$vendor" "$product" "${cpus:-0}" "$mem_mib"
  case "$virt" in
    none) fail "--vm-type $VM_TYPE names a nested VM type, but this host reports no virtualization" ;;
    "") fail "virtualization identity unavailable: cannot match nested VM type $VM_TYPE" ;;
    *)
      cand_arg=""
      [ "$CANDIDATE" = 1 ] && cand_arg=--candidate
      if msg=$("$PYTHON" "$REPO/scripts/qualified_vm_types.py" match \
          --registry "$REPO/docs/verification/qualified-vm-types.json" --root "$REPO" \
          --id "$VM_TYPE" --virt "$virt" --sys-vendor "$vendor" --product-name "$product" \
          --vcpus "${cpus:-0}" --memory-mib "$mem_mib" ${cand_arg:+"$cand_arg"} 2>&1); then
        pass "$msg"
      else
        fail "${msg:-nested VM type check failed}"
      fi
      ;;
  esac
fi

# systemd and cgroup v2.
sd=$("$SYSTEMCTL" --version 2>/dev/null | awk 'NR == 1 { print $2 }')
if [[ "$sd" =~ ^[0-9]+$ ]] && [ "$sd" -ge 257 ]; then pass "systemd $sd (257+ has PrivatePIDs=)"; else fail "systemd ${sd:-unknown}: PrivatePIDs= needs 257 or later"; fi
if "$SYSTEMD_RUN" --quiet --wait --collect --property=PrivatePIDs=yes "$(dirname "$MKNOD")/true" 2>/dev/null; then
  pass "a transient unit with PrivatePIDs=yes runs"
else
  fail "systemd-run --property=PrivatePIDs=yes failed (the filesystem appliance cannot start)"
fi
if [ -f /sys/fs/cgroup/cgroup.controllers ]; then pass "cgroup v2 unified hierarchy"; else fail "cgroup v2 is not the unified hierarchy"; fi
for c in memory pids; do
  if grep -qw "$c" /sys/fs/cgroup/cgroup.controllers 2>/dev/null; then pass "cgroup controller $c available"; else fail "cgroup controller $c not available"; fi
  if grep -qw "$c" /sys/fs/cgroup/system.slice/cgroup.subtree_control 2>/dev/null; then pass "system.slice delegates $c"; else fail "system.slice does not delegate $c (the appliance needs it)"; fi
done
# Jailed VMMs get cgroups under this parent. Hearth does not enable controllers,
# and systemd enables them in a slice only while a unit in it needs them: that is
# hearth-jail-anchor.service's job.
JAIL_PARENT=${HEARTH_JAIL_CGROUP_PARENT:-hearth.slice}
for c in memory pids; do
  if grep -qw "$c" "/sys/fs/cgroup/$JAIL_PARENT/cgroup.subtree_control" 2>/dev/null; then pass "$JAIL_PARENT enables $c for jailed VMMs"; else fail "$JAIL_PARENT does not enable $c for jailed VMMs (install hearth-jail-anchor.service, see real-stack-host.md)"; fi
done

# The configured paths hearth-host runs, canonicalized, must be root-owned and not
# group/world-writable all the way up (as sys/filesystem.rs checks).
trusted() {
  "$PYTHON" - "$1" <<'PY'
import os, stat, sys
path = os.path.realpath(sys.argv[1])
if not os.path.isfile(path):
    sys.exit(1)
current = "/"
for part in [p for p in path.split("/") if p]:
    current = os.path.join(current, part)
    st = os.lstat(current)
    sticky_store = current == "/nix/store" and stat.S_ISDIR(st.st_mode) and st.st_mode & 0o1002 == 0o1000
    if stat.S_ISLNK(st.st_mode) or st.st_uid != 0 or (st.st_mode & 0o022 and not sticky_store):
        sys.exit(1)
PY
}
for bin in "$SYSTEMD_RUN" "$SYSTEMCTL" "$PYTHON" "$MKNOD" "$KILL" "$HYPERVISOR"; do
  if [ -e "$bin" ] && trusted "$bin"; then pass "$bin present with trusted ancestry"; else fail "$bin missing or not root-owned all the way up (configure pinned paths, not compatibility links)"; fi
done
for artifact in "${HEARTH_FILESYSTEM_RUNTIME:-/etc/hearth/filesystem-runtime}" "${HEARTH_FILESYSTEM_WORKER:-/usr/libexec/hearth-fs-worker}"; do
  if [ -f "$artifact" ] && trusted "$artifact"; then pass "filesystem artifact $artifact present"; else fail "mandatory filesystem artifact $artifact unavailable"; fi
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
if [ "$mem_kib" -ge $((8 * 1024 * 1024 - 262144)) ]; then pass "memory $((mem_kib / 1024)) MiB"
elif [ "$mem_kib" -ge $((4 * 1024 * 1024 - 262144)) ]; then warn "memory $((mem_kib / 1024)) MiB (8 GiB recommended)"
else fail "memory $((mem_kib / 1024)) MiB, needs at least 4 GiB"; fi
if [ "$cpus" -ge 4 ]; then pass "$cpus CPUs"; else warn "$cpus CPUs (4 recommended)"; fi

# The filesystem helper runs as ID_BASE, and systemd refuses a User= with no
# account behind it, so ID_BASE has exactly one account and one group: the
# helper's (hearth-fs), locked and with no login shell. The jail slots take
# ID_BASE+1..ID_BASE+65537, which no account, group or subordinate range may use.
if msg=$("$PYTHON" - "$ID_BASE" 2>&1 <<'PY'
import sys
base = int(sys.argv[1]); end = base + 65537
if base < 65536:
    sys.exit(f"ID base {base} is below 65536")
def entries(path):
    with open(path) as f:
        for line in f:
            fields = line.rstrip("\n").split(":")
            if len(fields) > 2 and fields[2].isdigit():
                yield fields
users, groups = list(entries("/etc/passwd")), list(entries("/etc/group"))
helpers = [u for u in users if int(u[2]) == base]
if len(helpers) != 1:
    sys.exit(f"the filesystem helper needs exactly one account at UID {base}, found {len(helpers)} "
             "(add a locked system account such as hearth-fs)")
user = helpers[0]
if len(user) < 7 or not user[3].isdigit() or int(user[3]) != base:
    sys.exit(f"helper account {user[0]} must have primary group {base}")
if user[6].rsplit("/", 1)[-1] not in ("nologin", "false"):
    sys.exit(f"helper account {user[0]} has login shell {user[6]}; it must not log in")
try:
    with open("/etc/shadow") as f:
        for line in f:
            fields = line.split(":")
            if fields[0] == user[0] and not fields[1].startswith(("!", "*")):
                sys.exit(f"helper account {user[0]} has a usable password; lock it")
except FileNotFoundError:
    pass
if len([g for g in groups if int(g[2]) == base]) != 1:
    sys.exit(f"the filesystem helper needs exactly one group at GID {base}")
others = sorted({e[0] for e in users + groups if base < int(e[2]) <= end})
if others:
    sys.exit(f"IDs {base + 1}..{end} are for jail slots, but {', '.join(others)} use them (or pass --id-base)")
for path in ("/etc/subuid", "/etc/subgid"):
    try:
        with open(path) as f:
            for line in f:
                fields = line.strip().split(":")
                if len(fields) != 3:
                    continue
                start, count = int(fields[1]), int(fields[2])
                if start <= end and base <= start + count:
                    sys.exit(f"{path} gives {fields[0]} {start}..{start + count - 1}, inside {base}..{end} (or pass --id-base)")
    except FileNotFoundError:
        pass
print(f"helper account {user[0]} at {base}:{base}; jail IDs {base + 1}..{end} unused")
PY
); then pass "$msg"; else fail "${msg:-ID check failed}"; fi

# Outbound access for the downloads (or copy the artifacts over instead).
for url in https://github.com https://s3.amazonaws.com/spec.ccfc.min/; do
  if curl -fsSI --max-time 10 "$url" >/dev/null 2>&1; then pass "reaches $url"; else warn "cannot reach $url (artifacts can be copied over SSH instead)"; fi
done

# shellcheck source=/dev/null
if . /etc/os-release 2>/dev/null; then pass "OS: ${PRETTY_NAME:-unknown}"; else warn "no /etc/os-release: the OS is unidentified"; fi
echo "---"
echo "summary: $fails failed, $warns warnings$([ "$QUALIFY" = 1 ] && echo " (--qualify: warnings count as failures)")"
echo "Qualification: NOT ESTABLISHED. No appliance, VM lifecycle, persistence, crash/reboot recovery or physical NixOS acceptance was exercised."
[ "$fails" = 0 ]
