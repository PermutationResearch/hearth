# Partial native create: absence must be proved

Snapshot011 reproduced a lost-catalog bug: host machine enumeration omits an
uncommitted create, so an orphaned native dataset could outlive its retired
control record. `uncommitted-red-011c.log` selects exactly one adapter test and
fails its intended preservation assertion against the old control behavior.
Earlier attempts failed compilation and are not regression proof.

Snapshot012 adds read-only `resource_presence` RPC. The host takes its existing
lock, checks any state object without following symlinks, and requires a
successful recursive ZFS inventory to establish exact dataset absence. Control
accepts absence only from boolean false. Partial resources, unavailable old
hosts, transport errors and malformed replies retain uncertain cleanup.

`native-presence-green-012.log`: **17/17 passed**. This includes both a retained
partial create and a clean failed create that can retire after proved absence.

`host-presence-red-012.log`: replacing the final dataset membership result with
false causes the orphaned-dataset test to fail (one selected test, exit 101).
The mutation retains the inventory command so inventory failures remain errors.
`host-presence-restored-012.json` records exact source restoration.
`host-presence-related-green-012.log`: **38/38 passed** after restoration:
resource presence 6, create failure 13, lifecycle recovery 9, certificate/RPC 10.
The separate initial `host-presence-green-012.log` also passed 6/6.

`runner.py` records the exact Linux commands and three package profile overrides
used to avoid the shared build cache reusing another checkout's OptChat ABI.
These tests use fixtures, including task-private Unix-only PostgreSQL on tmpfs;
they do not prove native disk durability or a live worker/network cycle.

The current control/host all-target Clippy inventory completed successfully with
nine unchanged pre-existing control warnings, no new host warning. It is not a
strict warning-gate pass. All 615 snapshot012 Rust/Cargo files matched shared
source after scoped integration.
