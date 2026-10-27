# Heartbox disposable workers

Historical qualification: native backend on the recorded Ubuntu 26.04/ARM
nested lab; one live-model worker published and was deleted on 2026-10-25.
See the recovered [activation record](../verification/heartbox-2026-10-25/activation.md).
These records do not establish current serving readiness or live two-worker
coordinator qualification. The [2026-10-27 review](../verification/fleet-closure-review-2026-10-27/README.md)
tracks the remaining composed gate and recovery resource prerequisite.
Use this runbook for the native fleet backend; see its verification record for
platform, model and deployment scope. Historical AgentBox results do not establish Heartbox
qualification; see the [implementation plan](../plans/heartbox.md).

Heartbox uses Hearth's existing Firecracker/ZFS machine lifecycle. Hearth owns
task admission, authorization, identity, model requests, budgets, leases,
artifacts, verification and Git publication. Each disposable machine executes
as the initiating person's admitted Unix login and UID. There is no external
CLI, Hub, bearer token, provider project registration or operator HOME.

## Installation prerequisites

Use an enrolled Hearth host with the existing jailed Firecracker, ZFS,
filesystem-helper, account and network-policy prerequisites qualified. Prepare
a clean guest image with Bash, Git, Python3 and the project's dependencies.
Deploy a matching `hearth-host` supporting the read-only `resource_presence`
RPC before enabling Heartbox. Older hosts cannot prove interrupted-create
absence; cleanup fails closed rather than retiring its control record.
On systemd 259 the numeric filesystem UID needs a dedicated login-less account
outside the jail-slot range. The tested nested ARM host also uses the existing
ITS-off QEMU wrapper; see [bridge prerequisites](mac-bridge-host.md). These are
host prerequisites, not permission to weaken filesystem isolation.
Keep provider keys, forge credentials, personal state, hooks and ambient shell
configuration out of it. Images are operator-prepared; worker provisioning does
not download an image or install packages from the network.

Do not clone a person's running canonical machine. Native clones require a
stopped source and carry its disk contents. Heartbox creates a separate machine
from the selected clean image and transfers a complete committed Git bundle
into a fresh workspace owned by the admitted person. Uncommitted canonical
edits and untracked files are not imported.

The canonical repository and durable artifact root stay outside the disposable
machine. Register the exact canonical machine, repository and immutable seed
commit. The native machine UUID is the fleet attempt UUID, and its name is
`hb-<full attempt UUID as 32 hexadecimal digits>`; a new attempt receives a distinct machine. Epoch,
team, initiating person and recorded resource identity remain authoritative.

## Configuration

Add this optional section to the serving control configuration. Replace sample
machine IDs, paths, image and commit. Existing fleet limits remain in force.

```toml
[fleet]
lease_secs = 30
tick_secs = 1
max_workers = 4

[fleet.heartbox]
image = "heartbox-worker"
vcpus = 1
mem_mib = 512
# Optional; otherwise use the prepared image's disk size and normal placement.
# disk_gib = 8
# region = "local"

[[fleet.projects]]
machine = "00000000-0000-0000-0000-000000000001"
repository = "/home/person/project"
seed_head = "0000000000000000000000000000000000000000"
artifact_root = "/home/person/.local/state/hearth-fleet/project"
```

The seed must be an ancestor of the canonical target. Each worker receives the
complete committed repository needed for that base, without reusing another
worker's mutable Git metadata. Callers cannot override native placement,
identity, image or project mappings through task arguments. No fleet
configuration means no dispatcher.

Hearth derives the disposable workspace from the initiating person's admitted
login: `<person home>/.heartbox/workspace`. There is no operator-configured
worker path to accidentally assign Alice's workspace to Bob. Each fresh
machine creates that person's owned workspace before repository initialization.

## Database timing and local deployment

Lease renewal needs durable PostgreSQL writes within its unchanged deadline.
Keep the driver polled while renewal awaits a row lock; do not lengthen fencing
or disable fsync to conceal storage stalls. The serving Lima VM keeps its
PostgreSQL 18 data on an internal-SSD disk at `/srv/hearth-postgres-ssd/18/main`,
with the local Unix socket unchanged. Its cluster unit requires the mount and
PG_VERSION; Control depends on `postgresql@18-main.service`. Keep Lima disk
formatting disabled. The old external-backed cluster is retained for deliberate
recovery only; preserve current writes before any rollback.

Before shared VM maintenance, check active work and stop guests through their
supported owner paths. Explicitly stop PostgreSQL and verify its clean shutdown
before stopping Lima. Verify all original pool GUIDs, jail delegation, mount
identity, data digests and integrity anchors before serving again. Keep private
cluster/config/auth backups outside published verification artifacts.

## Coordinator workflow

Create a built-in coordinator thread on the canonical machine and add machine
tasks. Give independent tasks disjoint path scopes. Coupled edits belong in
one task. Existing fleet commands and the coordinator's Fleet panel own the
same durable PostgreSQL state:

```text
hearth fleet create THREAD_UUID --repo /home/person/project --target refs/heads/main --verify 'bash scripts/check.sh' --parallel 2 --attempts 2 --timeout 1800
hearth fleet enqueue FLEET_UUID TASK_NUMBER --paths src/component_a
hearth fleet enqueue FLEET_UUID OTHER_TASK_NUMBER --paths src/component_b
hearth fleet show FLEET_UUID --json
hearth fleet complete FLEET_UUID
hearth fleet cancel FLEET_UUID
```

Workers commit their result. Proposal bundles are quarantined and checked
independently; the verification command then runs against each combined
candidate before serial publication. Completion requires a nonempty fleet
whose items are all accepted. Idle conversation is not completion.

## Network and execution boundary

The worker uses Hearth's existing host-enforced per-TAP policy: host-origin SSH
and its established replies are permitted; guest-origin host access and
forwarding, including unsupported IPv6, are denied. Agent execution uses the
person-bound short-lived SSH certificate, pinned machine host key and enforced
unprivileged command path. Model and forge credentials remain in their existing
Hearth authority boundaries.

Heartbox has no update checker, remote Hub synchronization or AgentBox image
pull on the worker lifecycle path. This does not change the separate network
requirements of Hearth's model client, enrolled-host SSH transport or operator
image preparation. Additional worker egress requires an explicit host policy
decision and separate qualification.

### Host-side CLI egress

The qualification forces the native host CLI into one persistent named network
namespace, with loopback and its managed TAPs but no physical interface, veth
uplink or default route. Keep management SSH in the global namespace. Its
root-owned forced command enters the fixed namespace with `nsenter --net`, then
runs only the fixed `hearth-host rpc`/authenticated vsock path. Preserve the
original SSH command for the native parser; do not interpolate it into a shell.
Use `nsenter --net` rather than `ip netns exec`, which also changes mounts and
hid required cgroup controls in the failed preparation attempt.

Apply this as an enrolled-host policy with explicit existing-machine handling;
do not silently move a running host's TAPs. Restore the same namespace and
controller delegation before accepting RPC after reboot. The controller keeps
its separate model/forge/enrolled-host SSH access. Filesystem units retain
PrivateNetwork and AF_UNIX-only restrictions. No AgentBox Hub is required.

## Recovery, receipts and deletion

Provisioning intent is durable before native create effects. A lost response
requires inspection of that exact machine identity; do not replay creation or
substitute the canonical machine. Unknown state remains uncertain until live
host evidence resolves it. Attempt and epoch checks remain active between
worker turns, during supervision and before effects.

Collect durable proposal artifacts before deleting a successful worker. A
cancelled, failed or uncertain attempt with uncollected files retains its
stopped diagnostic disk until the initiating person's bounded retention
decision permits disposal. The canonical receipt and diagnostic manifest must
survive machine deletion. Existing receipt, joined-execution and epoch guards
remain mandatory; a lifecycle acknowledgement alone is not stop/delete proof.

Observe native whole-machine shutdown, then deletion of the exact recorded
resource. Preserve uncertain cleanup as pending rather than claiming resource
absence. An absent machine record alone is insufficient: state directories or
orphaned datasets from interrupted creates remain pending for operator recovery.
The presence probe does not adopt, repair or delete partial resources. Never
prune machines, disks or stopped diagnostics by broad name prefix.

## Database upgrade and retired AgentBox resources

Run the existing owner-role migration procedure before serving the new binary.
Migration **0060 (`heartbox`)** admits backend `heartbox` and rejects new
`agentbox` environment inserts. Historical AgentBox rows keep their original
backend, ownership, job/resource identity, state and receipts. The immutable
environment guard prevents relabeling one as a native machine. No historical
row is rewritten or automatically discarded.

The native backend must not interpret or delete a legacy AgentBox resource.
Preserve retained provider disks and operational history independently of
Heartbox rollout. Retire an installed AgentBox Hub/CLI only after native
qualification and an explicit record of retained resources and rollback; do
not remove diagnostic storage as installation cleanup.

## Qualification record

Fresh and upgrade database tests are in
`crates/hearth-control/tests/heartbox_migration.rs`. Native acceptance must also
cover authenticated UID execution, complete bundle initialization, independent
workers, artifact collection, serial publication, cancellation, uncertain
creation, retention, stop and exact deletion. Observe restricted egress during
a real native journey. Fixture tests and a separate standalone Firecracker
smoke are not a combined fleet qualification.

Record the exact source/image hashes, host platform, admitted identity, commands,
failed attempts and cleanup observations in the verification record. Until that
evidence exists, do not describe Heartbox as deployed or fully qualified.


## Standalone assistant access

For the independent HTTP, CLI and stdio MCP workflow, see [Standalone Heartbox tools](heartbox-tools.md). It does not require a fleet or coordinator conversation. Enable only after its recorded qualification gates and normal rollout checks.
