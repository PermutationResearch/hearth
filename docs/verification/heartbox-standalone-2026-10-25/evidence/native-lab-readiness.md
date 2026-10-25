# Phase 1 native lab readiness

The user authorized reuse of the existing stopped Lima instance `heartbox01a1722f`.
Only that instance was started. No other VM, live Hearth service, host socket,
staging directory, model endpoint, or credential contents were accessed.

Before boot: Stopped; VZ 2.2.0, nested virtualization, aarch64, 2 vCPUs,
2304 MiB RAM, 24 GiB existing sparse disk, no host mounts, SSH agent forwarding
disabled. The Mac reported 16 GiB RAM, 43% memory free, approximately 1.9 GiB
internal disk free, and 21 GiB free on the image volume. Startup was guarded by
a 1 GiB internal disk reserve and completed successfully.

Read-only readiness after boot:

- Ubuntu kernel `7.0.0-38-generic`, `/dev/kvm` and `/dev/zfs` present.
- Approximately 20 GB guest disk free and 1952 MiB guest RAM available.
- No imported ZFS pools/datasets and no pools available for import.
- No network namespaces; no active native Hearth services.
- `/var/lib/hearth`, `/var/lib/hearth-abx01a16`, `/opt/hearth`,
  `/usr/local/bin/hearth-host`, and `/usr/bin/hearth-host` absent.
- The guest home contains only shell, SSH, and cache metadata. No earlier
  qualification source, private native configuration, prepared guest image, or
  operator resource inventory was found in the known paths.
- A static `hearth.slice` unit exists; no services were installed or changed.

The earlier native qualification README explicitly identifies `fcnest` as its
Linux build/host environment. The isolated `heartbox01a1722f` instance is a
minimal nested-KVM-capable lab and cannot reuse those native prerequisites.
Native phase 1 qualification requires fresh host/image/pool provisioning with
adequate storage here, or another already prepared isolated host. Fresh
provisioning was not performed; the Mac disk reserve and absent prerequisites
prevented a qualified native resource from being available in this run. The software tests
use the private PostgreSQL cluster and external execution fixture independently.

Evidence: `native-lab-before.json`, `native-lab-start.log`,
`native-lab-inventory-before.txt`, `native-lab-inventory-detail.txt`, and
`native-lab-prerequisites.txt` in this directory. These are secret-free metadata;
no private key bytes were printed or copied.

Final ownership check: the task-started lab was cleanly stopped and confirmed
Stopped in `native-lab-after.json`; its disk was preserved.
