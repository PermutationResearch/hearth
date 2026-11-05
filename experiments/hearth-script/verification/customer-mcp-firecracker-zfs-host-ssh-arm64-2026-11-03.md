# Customer MCP flow with pinned host SSH and real ZFS, 2026-11-03

The ignored test `customer_mcp_firecracker_and_zfs_over_pinned_host_ssh` passed
in the isolated dirty checkout based on commit
`96164af90ef3d8604bc3520803d97caed405afa5`. It used the Hearth control-plane
router, PostgreSQL journal, script supervisor, approval rules, scoped MCP
gateway and local HTTP MCP transport. A scripted model requested one MCP
resolution. The test observed a pending approval and zero MCP calls, approved
the child, then observed one MCP call and completed journaled child and parent
results. The fixture bearer token was absent from journal events.

The runner executed inside Firecracker v1.17.0 in a nested ARM64 QEMU/TCG
guest, as in `customer-mcp-firecracker-zfs-arm64-2026-11-03.md`. The same
unprivileged helper checked UID/GID 65534 and no supplementary groups before
starting it. A test SSH fixture and loopback relay carried requests to that
runner; this was not production SSH-to-guest transport.

Snapshot requests used Hearth's actual `SshHostRpc`, including strict pinned
host-key checking and the isolated test client key. Its SSH connection reached
the disposable guest, where the authorized key forced `hearth-host rpc` with
an explicitly configured fresh real-ZFS dataset. Other host operations used the
in-process machine fixture. The test checked a new content-addressed object on
the ZFS mount, recorded finish/read requests, and successfully resumed the
script. After the negative and positive runs, the guest reported one published
object and three runner calls. Its test-relay snapshot finish/read counters
remained zero, because those operations used SSH rather than that relay.

A negative run used a different pinned host public key: the customer test
failed before approval. A direct SSH check independently confirmed host-key
verification rejected it before RPC. With the correct pinned host key the
focused test passed one test; it was run with `--features synthetic-provider
--test builtin_script customer_mcp_firecracker_and_zfs_over_pinned_host_ssh
-- --ignored --exact --test-threads=1` and explicit isolated PostgreSQL,
loopback relay, loopback SSH, key and pinned-host-key settings. The guest and
database were stopped afterward.

Relevant SHA-256 identities:

```text
c20bc0ee28901961cc53fefeb65d9ca8ec4e46f1aa1a2876daacee0a8683d308  crates/hearth-control/tests/builtin_script.rs
c93db73cb568072686c4fdf00b2aa9776d4adaaa9354eb6c9c40e30816d4a564  crates/hearth-control/tests/common/mod.rs
6d2e162884fa91b8318f237a3c63345ec803129981716342429da4e61cd1ca3d  crates/hearth-control/tests/support/firecracker_zfs_guest_relay.py
bd2b9a10b2f207561e113fdcdf6d05cd09080c6544b15836500def31765ea15a  crates/hearth-control/tests/support/real_guest_runner_client.py
32ede4ef46cf42024d413d08942210f1a13e909eeb987760fb9f7cf9a53e4926  ARM64 hearth-host
75264a63e613106df8f76f0ead8805a3ff3eb35002a92c5a5eeb8bbed2d0252f  ARM64 Hearth runner
539a2fb5824cc295e58f56e4cd94d71e1190f3ca8ffa149d89a5f2e5f2de8db4  Firecracker test initramfs
```

The model, local MCP server, machine lifecycle, guest runner transport and
minimal microVM image were fixtures. Firecracker ran under nested software
emulation, not Hearth's production NixOS image or jailer. This does not qualify
a live external MCP service, production guest SSH, a production host, or
physical host power-loss behavior. The test is ignored unless its isolated
guest and database are explicitly supplied; skipping it is not a pass.
