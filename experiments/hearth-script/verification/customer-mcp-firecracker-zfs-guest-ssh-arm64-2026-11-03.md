# Customer MCP flow with guest and host SSH, 2026-11-03

The ignored test `customer_mcp_firecracker_zfs_over_pinned_ssh` passed in the
isolated dirty checkout based on `96164af90ef3d8604bc3520803d97caed405afa5`.
Hearth's control plane issued a per-machine SSH certificate and used its normal
`AgentKey` runner transport to execute the sandbox as `alice` inside a nested
ARM64 Firecracker microVM. OpenSSH in the guest accepted the certificate and
its forced command. A private test relay provisioned the temporary principal
and forwarded TCP; it did not execute the runner.

The scripted model requested a local HTTP MCP issue resolution. The test
observed approval pending with no MCP calls, approved the child, then observed
one MCP call and journaled successful child and parent results. It verified a
snapshot digest in the journal, a newly published object on real ZFS, at least
two guest SSH connections, and absence of the fixture token from events. The
snapshot operations used the actual pinned-key `SshHostRpc` and forced host RPC
command. The initial run with an incorrect guest host key failed before
approval; an independent OpenSSH check returned 255 and reported host-key
verification failure. A first correct-key run exposed a missing `setsid` in
the minimal fixture image; after adding it and rebuilding the disposable guest,
the focused test passed: 1 passed, 0 failed.

The model, MCP server, machine lifecycle, temporary principal provisioning,
TCP forwarding, and minimal initramfs were fixtures. Firecracker ran under
QEMU/TCG nested KVM; this is not the production NixOS image or jailer, a live
external MCP service, production networking, or a physical power-loss test.
The test CA and guest host keys were generated solely for this disposable run;
the private CA key was not placed in the guest. The test remains ignored and
requires an explicitly provisioned isolated environment.

Relevant SHA-256 identities:

```text
e4b713cf01b93a890031666044149115b6fb6ea84e5a787e5761169efbf48389  crates/hearth-control/tests/builtin_script.rs
91d3df7e64b81538933ac3ba2faa2a20736f261e0704470824d014fd73dc928a  crates/hearth-control/tests/common/harness.rs
37c76652df5dd0ebffea7d76b18397beb9824686f643b875288303296f5220c9  crates/hearth-control/tests/support/firecracker_ssh_zfs_guest_relay.py
81a0502b383def4543154910a863d7b0aae054f82d1178eaf52478da0d851bfd  experiments/hearth-script/tests/support/build_firecracker_ssh_initramfs.py
f85997c8f6a294860d6a7f79fdd4b1c67cf143ae56c9d28c6d611309b001ae6e  experiments/hearth-script/tests/support/firecracker_ssh_init.sh
90b4862044861120145227f78e184cff1d89a13e3f58da5e44f5efb2e7bba167  experiments/hearth-script/tests/support/firecracker_principal_handler.sh
32ede4ef46cf42024d413d08942210f1a13e909eeb987760fb9f7cf9a53e4926  ARM64 hearth-host
75264a63e613106df8f76f0ead8805a3ff3eb35002a92c5a5eeb8bbed2d0252f  ARM64 Hearth runner
fe726e0b43c04363ac07e358be4dee982c3947c65ed3ae10c770fef5e1cd756c  ARM64 Firecracker
```

## Rerun after source-fuel accounting

The same isolated customer test was rebuilt and passed again after adding the
source-size fuel charge: 1 passed, 0 failed. The customer and MCP regression
filters also passed 5 and 4 tests respectively, using their runner surrogate.
Separately, a temporary test certificate invoked the rebuilt runner over guest
SSH with a 1,024-space prefix followed by `return 1;`: fuel 3 returned
`fuel_exhausted` and fuel 10 returned `done` with result 1. That direct probe
used the fixture's principal provisioning; the customer test used Hearth's
certificate issuance and forced-command transport. The same production-image,
network and external-service limitations described above apply.

```text
672c7a6469aa2d4c8409a3613cc06fce5874a4b589f41eaa686b8b59a6be6f92  rebuilt ARM64 Hearth runner
ca92017cdc8b90a70ebf2aea8d32ecb123d73e354f4061714b9e4060c584df16  experiments/hearth-script/src/protocol.rs
e4b713cf01b93a890031666044149115b6fb6ea84e5a787e5761169efbf48389  crates/hearth-control/tests/builtin_script.rs
```
