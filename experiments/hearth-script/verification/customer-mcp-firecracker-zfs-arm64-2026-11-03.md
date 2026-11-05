# Customer MCP approval with Firecracker and real ZFS, 2026-11-03

The ignored test `customer_mcp_approval_firecracker_and_real_zfs` passed in the
isolated dirty checkout based on commit
`96164af90ef3d8604bc3520803d97caed405afa5`. It exercised the actual Hearth
control-plane router, PostgreSQL journal, built-in script supervisor,
approval lifecycle, scoped MCP gateway and local HTTP MCP transport. A scripted
model requested an MCP issue resolution. The test observed the thread parked
for approval and confirmed the MCP server had received zero calls; after
approval it observed exactly one MCP call, journaled child and parent results,
and a completed script. The fixture bearer token was absent from journal events.

The actual Hearth sandbox runner executed inside a Firecracker v1.17.0 microVM.
Its test-only initramfs provided a private TAP-connected request listener. A
small helper cleared supplementary groups, set GID and UID to 65534, verified
those values, then executed the runner with a 128 MiB address-space limit.
The microVM ran inside a disposable Ubuntu 26.04 ARM64 QEMU/TCG guest with
emulated KVM, two vCPUs and 1 GiB RAM. The microVM had one vCPU and 128 MiB.
The outer guest forwarded snapshot RPCs to the real `hearth-host` binary and a
fresh file-backed real-ZFS dataset. QEMU user networking used `restrict=on`;
the only host forwarding bound to loopback, and the Firecracker TAP remained
private to the outer guest. A test-only SSH fixture and relay carried runner
and snapshot requests; they were not the production SSH transports.

The successful test was run with `--features synthetic-provider --test
builtin_script customer_mcp_approval_firecracker_and_real_zfs -- --ignored
--test-threads=1`, an isolated PostgreSQL socket, and an explicit loopback
`HEARTH_REAL_ZFS_FIXTURE_ADDR`. It passed one test. Across the negative and
passing tests plus one direct literal diagnostic, the relay counted two real-ZFS
finishes, six real-ZFS reads and three successful Firecracker runner requests;
the passing test independently required its own finish, read and two runner
increments. The Firecracker console identified v1.17.0 and the runner listener.
A negative run deliberately substituted the local runner surrogate and failed
because the Firecracker runner count did not increase. The original test was
restored before the pass. The disposable QEMU guest and isolated PostgreSQL
instance were stopped after testing.

The first attempt stopped before approval because Ubuntu BusyBox lacked the
UID-switch options used by the initial test handler. The guest was replaced;
the successful run used the compiled checked privilege-drop helper. This was a
fixture issue, not a change to Hearth's production runner.

Relevant SHA-256 identities for the successful run:

```text
75264a63e613106df8f76f0ead8805a3ff3eb35002a92c5a5eeb8bbed2d0252f  ARM64 Hearth runner
32ede4ef46cf42024d413d08942210f1a13e909eeb987760fb9f7cf9a53e4926  ARM64 hearth-host
fe726e0b43c04363ac07e358be4dee982c3947c65ed3ae10c770fef5e1cd756c  Firecracker v1.17.0 ARM64
ba2081f71b3405e7f7be606b849b5341d2272dcb79999cb67f8061e711d0883f  Firecracker CI kernel
539a2fb5824cc295e58f56e4cd94d71e1190f3ca8ffa149d89a5f2e5f2de8db4  Firecracker test initramfs
9c131d314960a808e018bf741e9e55c989f58e8224812e3c977240a700df620c  privilege-drop helper binary
7ef490df97415777f20e5499d429e0bff4221d03ce68b0ea13e4292f6c554ad1  crates/hearth-control/tests/builtin_script.rs
a57bd514b11ad2fa98c64e8027b5c450f60fe74ec27dc621448325d619304a16  crates/hearth-control/tests/support/firecracker_zfs_guest_relay.py
2d830c9c6ae0e15f892f4733b204c1fcd5ba88f2bae7f39d2b21b40903b4db1b  experiments/hearth-script/tests/support/firecracker_drop_privileges.rs
```

The MCP server, model, machine lifecycle and test relay were fixtures; the
MCP protocol crossed actual local HTTP but not a third-party service. The
microVM used a minimal test initramfs, not Hearth's production NixOS guest or
jailer. This does not qualify production SSH/host transport, physical hardware
power loss, or a live production deployment. The test is deliberately ignored
unless its isolated guest and database are supplied; a skip is not a pass.
