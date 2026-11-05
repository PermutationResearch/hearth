# Candidate real-ZFS checks, 2026-11-05

The isolated candidate at `b0df8d37` was exercised in an ARM64 Ubuntu 24.04
QEMU guest using ZFS 2.2.2. The guest used software emulation on fcnest, a
fresh copy-on-write disk, and a new file-backed pool for each relay test. The
candidate host binary SHA-256 was
`fdab77ee84672f5073767956d3c6320a1ab2e956dd685c10d27d1f00016f16dc`;
the Script runner was
`419158ca6715782b5744e1d826a327f68b3889dec303145f29acd8a0f3d28c25`.

- The real host RPC probe passed chunk retries, pool export/import, detection
  of snapshot corruption, fenced removal retries, and interrupted-removal
  recovery (`HEARTH_REAL_ZFS_PASS`).
- `customer_exec_approval_resumes_from_real_zfs_snapshot` passed with the
  real sandbox runner, a real-ZFS relay, and a disposable PostgreSQL database.
- `collector_recovers_lost_reply_on_real_zfs` initially failed because its
  relay pool was reused from the approval test: the collector correctly found
  an additional unreferenced snapshot. The test passed when rerun against a
  fresh pool. Test pools must be isolated across these scenarios.

Full logs, including the failed run, were saved in
`outputs/hearth-code-mode-reconciliation-20261104/real-zfs-evidence-20261105.tar.gz`
in the coordinating workspace. The guest had no nested KVM device. These
checks do not qualify Firecracker on this host, a production storage host,
physical power loss, or the remaining agent-authority and enterprise MCP gates.
Script and enterprise MCP remain disabled pending their respective gates.
