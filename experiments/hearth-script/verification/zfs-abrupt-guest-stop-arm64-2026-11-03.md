# Snapshot recovery after an abrupt guest stop, 2026-11-03

A disposable Ubuntu 26.04 ARM64 guest used QEMU 11.0.3 with HVF, two CPUs,
768 MiB RAM, no network device, and a new qcow2 overlay backed by the same
read-only image described in `real-zfs-arm64-qemu-2026-11-03.md`. The same
verified Ubuntu ZFS packages and static `hearth-host` binary were used. The
binary SHA-256 was
`32ede4ef46cf42024d413d08942210f1a13e909eeb987760fb9f7cf9a53e4926`;
`crates/hearth-host/tests/real_zfs_crash_probe.py` was the test program, with
SHA-256 `3d41bebb44fb2dec8a759384d3806d63683e8f290216d9d2843c5dba20aa711e`.

Inside the explicitly marked disposable guest, the write phase created a new
file-backed ZFS pool and dataset, uploaded a 65,792-byte snapshot through the
actual host RPC, and waited after `script_snapshot_finish` acknowledged it:

```text
HEARTH_CRASH_READY pool=hearthcutd3f92e848084 sha256=120c518a83325c66464701a6ee080302f332bc768ea3f60473b209f1bfb091df bytes=65792
```

The harness checked that marker and the QEMU process identity against its own
PID file and overlay path, then sent SIGKILL to that QEMU process. It exited
137; the guest did not export the pool or shut down cleanly. The harness
started a new network-disabled QEMU process on the **same overlay**, with a
second cloud-init seed invoking the probe's `verify` phase. The guest reported
ext4 journal recovery, imported the pool with `zpool import -f`, retrieved the
snapshot through host RPC in chunks, compared every byte and its digest, and
exported the pool cleanly. The recovery console reported:

```text
HEARTH_CRASH_RECOVERY_PASS sha256=120c518a83325c66464701a6ee080302f332bc768ea3f60473b209f1bfb091df bytes=65792
HEARTH_CRASH_PHASE_EXIT=0
```

The first and second console logs had SHA-256 values
`835e67a27dd1325093b341e87a26ae1e1a8bf1164ea9e4b88fc99015587ea162` and
`f863afc0ed78aca86bc8bbcb99e024af6b0164913a921d43b814c38ffa24b25d`,
respectively. They are temporary artifacts, not part of the source tree.

This tests one abrupt guest/emulator termination after the host RPC's durable
publication acknowledgement. The macOS host, its filesystem and its storage
hardware remained running; it is not a physical power-cut test or proof of
storage-controller behavior. It also does not exercise Firecracker or the
Postgres/control-plane approval lifecycle with real ZFS.
