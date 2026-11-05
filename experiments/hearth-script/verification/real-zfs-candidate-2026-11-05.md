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

## Firecracker and SSH rerun

A second boot enabled QEMU/TCG emulated virtualization and nested KVM. With
Firecracker v1.17.0 and the previously recorded CI kernel, the following
ignored tests each passed once using fresh disposable PostgreSQL databases:

- `customer_mcp_approval_firecracker_and_real_zfs`;
- `customer_mcp_firecracker_and_zfs_over_pinned_host_ssh`;
- `customer_mcp_firecracker_zfs_over_pinned_ssh`;
- `customer_large_mcp_results_resume_through_firecracker_and_zfs` (483.77 s,
  18 snapshot reads).

The certificate-authenticated guest SSH test initially failed before approval.
A direct certificate-authenticated diagnostic identified the missing
`libgcc_s.so.1` in the test initramfs. The fixture builder now includes the
runner's shared libraries and tolerates distributions where `sshd-session` is
not a separate executable; the previously failing test passed after that fix.
The fixture used an Ubuntu 24.04 guest and a minimal Firecracker initramfs.

The logs, including the failed test, are archived at
`outputs/hearth-code-mode-reconciliation-20261104/firecracker-zfs-evidence-20261105.tar.gz`
in the coordinating workspace. These tests use simulated model and MCP
services, test-only networking and a disposable host, and do not qualify the
production guest, jailer, host, power-loss behavior, or outstanding authority
and enterprise MCP security work.
