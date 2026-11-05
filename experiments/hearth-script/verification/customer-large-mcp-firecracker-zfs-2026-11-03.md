# Large customer MCP flow through Firecracker and ZFS, 2026-11-03

The ignored test `customer_large_mcp_results_resume_through_firecracker_and_zfs`
passed in the dirty isolated checkout based on
`96164af90ef3d8604bc3520803d97caed405afa5`. A scripted model requested two
local HTTP MCP calls. The first returned a 4 MiB value retained in a script
snapshot; the second returned a 7 MiB value. The test approved each child
separately, observed exactly two MCP calls, verified two new published ZFS
objects, and checked the committed second snapshot and result imply a resume
request larger than the former 12 MiB cap. The parent finished successfully.
The run took 563.90 seconds under nested QEMU/TCG; this is not a production
latency measurement.

The runner used Hearth's certificate-authenticated SSH path into a minimal
ARM64 Firecracker guest; snapshot operations used pinned host SSH and the
real host RPC against a fresh ZFS dataset. The model, MCP server, principal
provisioning, networking and machine lifecycle were fixtures. Firecracker ran
inside an emulated outer host, not the production NixOS image or jailer. The
disposable guest and UTF-8 PostgreSQL instance were stopped after the test.

An initial run with the earlier history-index function failed after 456.69
seconds when the worker lost its lease while journaling the large second
result. A local reproduction showed the journal insert holding the thread lock
while lease renewal waited. A 7 MiB passage regression timed out at 15 seconds
on a UTF-8 test database before migration 79. With migration 79, that test and
an upgrade-compatibility test passed in 6.85 seconds together; the existing 21
history-search integration tests also passed. A local two-approval run with
the same large MCP results passed in 15.56 seconds using a simulated snapshot
host. The SQL migration changes derived indexing, not journal entries.

```text
72436771e89e145a75ef19c6de3abb3bb836757500686c2f4cd8e47e53c2bb1a  crates/hearth-control/migrations/0079_history_passage_linear.sql
d7bdcbf2203016a43ea38207b7cd8fbb92dc3510bd1357b9b6bcf47997d3e4b7  crates/hearth-control/src/db.rs
6d7768a471b7e246ae74bb3460dea12a0ea950a0eb9a118017072318abb0a949  crates/hearth-control/tests/history_large_passages.rs
57f9e6a1942e5d9c60d23d11f11474dde62fa268a318fe865658b4f87fa29d17  crates/hearth-control/tests/builtin_script.rs
4c7f166bce6f4c6d8e517992db1d66e3d9205a747e4a2a22682ae3bab1885860  crates/hearth-control/tests/support/mcp_http_fixture.rs
9bca0cfe1e6fb99683438aa3bd9e8155e2896188a9fcf8f0a89b4611cd3e96a1  ARM64 runner
32ede4ef46cf42024d413d08942210f1a13e909eeb987760fb9f7cf9a53e4926  ARM64 hearth-host
fe726e0b43c04363ac07e358be4dee982c3947c65ed3ae10c770fef5e1cd756c  ARM64 Firecracker
```
