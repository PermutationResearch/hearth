# Large customer flow with bounded snapshot reads — 2026-11-03

The isolated `customer_large_mcp_results_resume_through_firecracker_and_zfs`
test passed in 179.95 seconds and counted 18 `script_snapshot_read` host RPCs.
It used UTF-8 PostgreSQL, an emulated ARM64 outer host with real ZFS, pinned
host SSH, a nested Firecracker guest reached over SSH, a synthetic model and a
local HTTP MCP fixture. It approved two calls separately, received 4 MiB and
7 MiB results, checked their journal entries and published snapshots, and
observed the parent finish. The test-only relay and principal setup are not a
production deployment.

The previous run on this emulated setup took 563.90 seconds with 32 KiB reads
([record](customer-large-mcp-firecracker-zfs-2026-11-03.md)). This is one run
of each version, not a controlled benchmark or a production latency claim.
Uploads remain 32 KiB and are synced; reads are bounded to 1 MiB and the whole
snapshot digest is verified. Focused transport tests passed for the larger
reads, corrupt data, unrelated failures and fallback to a 32 KiB legacy host.

SHA-256 identities for this run:

- Host binary: `ea9ae2fe498473620f00d8a0991d0d13be3cb405f5be8dafe0e19a9f7a28df53`
- Guest script binary: `9bca0cfe1e6fb99683438aa3bd9e8155e2896188a9fcf8f0a89b4611cd3e96a1`
- Host snapshot source: `e7ccc78ed7813fbd8ecf692c24d947ee273ffa76daeb66b14ed8534429573cd1`
- Control snapshot transport source: `2d4d19e31282d60ad437499f615af8f51c7a59281f75d7c74dbf99c0751d9ab7`
- Customer test source: `6d4b6de44b621799ef3efcb77dbf7c7638458d43186a357a9066cf2db1f921c1`

Physical-host power-loss and production image qualification, snapshot retention
and garbage collection, and production enablement remain outstanding.
