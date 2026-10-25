# Disposable AgentBox workers

Status: source and real AgentBox Docker two-worker publication are verified. Canonical execution used the SSH World harness; physical Firecracker/ZFS and cloud-provider release qualification remain separate.

Hearth owns task admission, identity, thread history, approvals, budgets and integration. AgentBox supplies disposable execution environments. Built-in model calls remain in hearth-control; tools execute as the initiating person's admitted UID. Model keys and forge credentials stay out of workers. The canonical repository and artifact store remain on the person's Hearth machine. See the [accepted plan and evidence](../plans/agentbox-fleet.md).

## Recommended boundary

Keep Hearth's coordinator, PostgreSQL authority and canonical Firecracker/ZFS machines self-hosted. Make AgentBox an optional disposable-execution adapter with a dedicated qualified Linux hub/CLI/staging installation. Start with the dedicated local Docker profile qualified below. Cloud VMs supply optional burst capacity after separate provider qualification; ordinary Hearth machine work remains independent of a cloud account. The configuration below illustrates the local provider; no serving destination is enabled by the source change.

```mermaid
flowchart LR
  C[Hearth coordinator and PostgreSQL] --> A[Independent task A]
  C --> B[Independent task B]
  A --> W1[Disposable worker 1]
  B --> W2[Disposable worker 2]
  W1 --> R[Durable proposal receipts]
  W2 --> R
  R --> V[Serial combined-candidate checks]
  V --> G[Canonical Git publication]
  G --> C
```

## Installation prerequisites

Pin the REST hub and CLI to the same AgentBox release; protocol fixtures target 0.33.0. Run the CLI on the qualified transport host with a dedicated operator HOME and clean hub-local staging project. REST controls lifecycle; direct IO uses the CLI. Cleanup requires the in-process hub's provider-probed `GET /boxes?live=1`. The deployed read-only plane's cached state and a lifecycle POST acknowledgement are insufficient shutdown evidence.

Register a dedicated staging checkout with no personal custody seeds, environment files, credentials, executable hooks, unsafe agentbox.yaml autostart configuration or privileged sockets. Pin its immutable seed commit. Prepare workers with the person's exact Unix login/UID, an owned home/workspace, Bash, Git, Python3 and project dependencies. Execution uses `setpriv --no-new-privs`; an absent person must never fall back to root. An AgentBox container does not establish Hearth Firecracker isolation.

Select and qualify a provider before enabling dispatch. Store the bearer in a dedicated mode-0600 regular file. Artifact storage must survive worker deletion and sit outside the canonical checkout. Cloud provisioning can incur charges; fixture tests do not enable a provider.

## Configuration

Add this optional section to the serving installation's control.toml. Replace every sample identifier/path/commit. Keep project mappings stable while attempts exist; never remap an attempt to another provider project.

```toml
[fleet]
lease_secs = 30
tick_secs = 1
max_workers = 4

[fleet.agentbox]
base_url = "http://127.0.0.1:17887/api/v1/"
token_file = "/etc/hearth/agentbox-token"
pinned_version = "0.33.0"
provider = "docker"
request_timeout_secs = 30

[fleet.io]
executable = "/opt/agentbox/bin/agentbox"
operator_home = "/var/lib/hearth-agentbox"
project_dir = "/var/lib/hearth-agentbox/staging/project"
pinned_version = "0.33.0"
# Dispatch substitutes the initiating person's registry login/UID/home.
login = "hearthworker"
expected_uid = 2000
worker_home = "/home/hearthworker"
timeout_secs = 120
max_output_bytes = 4194304

[[fleet.projects]]
machine = "00000000-0000-0000-0000-000000000001"
repository = "/home/person/project"
project_id = "registered-project-id"
staging_dir = "/var/lib/hearth-agentbox/staging/project"
seed_head = "0000000000000000000000000000000000000000"
worker_workdir = "/workspace/project"
artifact_root = "/home/person/.local/state/hearth-fleet/project"
```

The seed must be an ancestor of the canonical target. Hearth transfers committed changes since that seed using bounded bundles; uncommitted canonical edits are not copied. API callers cannot select the hub, credentials, provider or staging path. Without fleet configuration, no dispatcher starts.

Use the existing owner-role migration procedure before serving. Migration 0052 adds fleet records and guards managed tasks; 0053 adds explicit diagnostic-retention decisions and tightens deletion guards. Source changes do not migrate production or provision resources automatically.

## Coordinator workflow

Start a built-in coordinator thread on the canonical machine and add machine tasks. Group coupled changes in one task; use disjoint path scopes for independent tasks. A scope is a normalized relative file/directory prefix, or `*` for the whole repository. Absolute paths, `..`, trailing slash and glob expressions are refused.

The thread Fleet work panel and authenticated CLI use the same PostgreSQL records:

```text
hearth fleet create THREAD_UUID --repo /home/person/project --target refs/heads/main --verify 'bash scripts/check.sh' --parallel 2 --attempts 2 --timeout 1800
hearth fleet enqueue FLEET_UUID TASK_NUMBER --paths src/component_a
hearth fleet enqueue FLEET_UUID OTHER_TASK_NUMBER --paths src/component_b
hearth fleet show FLEET_UUID --json
hearth fleet complete FLEET_UUID
hearth fleet cancel FLEET_UUID
```

Use fleet_complete (or the Complete fleet action) when every item is accepted. Completion seals the run against concurrent late enqueues; empty or unfinished runs are refused.

The verification command runs against each combined candidate before sequential publication. Workers must commit their result; idle conversation state alone is not success. A dropped prerequisite does not admit dependents. Ordinary task tools cannot close managed tasks. Cancel durably fences new effects; provider cleanup is a separate observation.

## Recovery and evidence

Attempt IDs/epochs bind task scopes, worker names, resources, bundles, receipts and integration generations. Proposals are quarantined and validated independently. Publication requires a clean canonical checkout, expected target head and successful checks in an isolated combined candidate. Target movement requires a new candidate and verification. Never force-reset the canonical checkout to make a proposal fit.

Lost create replies, expired leases, interrupted tools and ambiguous provider states remain visible. Never launch a replacement blindly. Recovery inspects deterministic ownership plus recorded job/resource and exact project/provider. It stops only the owned resource. Stopped workers without durable receipts retain diagnostic storage and task scopes but release compute admission capacity. Successful deletion requires receipt plus observed stopped/joined execution; later live absence confirms deletion. Never broad-prune provider resources.

Permanently missing artifacts and ambiguous provider identity require operator resolution. Preserve evidence, identify/stop the exact resource, and review cancellation/ownership release. Never rewrite append-only history or mark uncertain work successful.

For an exact joined, stopped failed/cancelled/uncertain worker without an artifact receipt, the initiating person may choose 1–168 hours of retention. This is a human disposal decision: it explicitly discards uncollected worker files after the deadline. Current editor access and quarantine are rechecked. The decision and deadline cannot be replaced or extended.

```text
hearth fleet retain FLEET_UUID ATTEMPT_UUID --resource EXACT_RESOURCE_ID --hours 24 --discard-uncollected-changes
```

The Fleet panel exposes the same decision with an acknowledgement checkbox. No agent tool authorizes this discard. Before deletion, reconciliation writes a private, durable JSON decision manifest on the canonical machine and records its exact hash/path/byte receipt. This preserves journal pointers and bounded metadata; it does not archive the worker filesystem or establish successful work. PostgreSQL retains the thread journal. Without explicit consent, an exact stopped worker remains retained. An unavailable canonical machine or failed manifest write blocks deletion. Existing joined deletion intents from migration 0052 may record observed absence after upgrade; this exception never admits a new deletion request.

## Real-provider acceptance

Use a disposable repository with two independent task paths and an explicitly selected model. Retain evidence outside worker volumes:

1. Hub/CLI/provider/image versions, in-process inventory topology and admitted UID/login.
2. Two overlapping worker attempts from the recorded base with committed in-scope changes.
3. Durable bundle/manifest hashes and receipts before worker deletion.
4. Two sequential checks/publications, the second candidate containing the first accepted change.
5. Task completion tied to published heads and real stop/deletion observations for both resource IDs.
6. Cancellation, expiry and lost-reply probes preserving uncertainty without duplicate execution or data loss.

HTTP/CLI fakes, local Git and PostgreSQL tests establish their tested seams only. They do not satisfy this smoke test or physical Firecracker/ZFS qualification.

Protocol references: [AgentBox REST API](https://agent-box.sh/docs/api), [deployed hub limitations](https://agent-box.sh/docs/deployed-hub).

## Opt-in real Docker integration check

`crates/hearth-control/tests/real_agentbox_fleet.rs` is ignored by ordinary test runs. It requires `HEARTH_REAL_AGENTBOX_CONFIG` pointing to a private installation JSON containing `agentbox`, `io`, `project`, and an explicit dedicated Docker probe/socket. Running it with `--ignored` creates two real resources. Prepare the image for the admitted person's exact UID/login and keep canonical artifacts outside staging. It uses production supervision and worker execution with a deterministic model fixture, retaining PostgreSQL and evidence on failure. It establishes Docker integration only when executed successfully; it does not qualify physical Firecracker/ZFS or cloud providers.

The real Docker gate passed on the existing external Hearth host using a private UID 2000 operator, loopback Hub, dedicated Docker socket/bridge, bounded data filesystem and service resources. Two prior failed runs retain stopped diagnostic workers. See the verification record for exact versions, identities, receipts, failures and limits. The root disk must retain the briefing's 4 GiB reserve; do not delete shared caches or stop another session's VM to force a run. A newly created external VM was stopped when memory pressure coincided with a reserve breach; reusing the already-running external host avoided another VM allocation.

The qualified image/profile is for alice/UID 2000 and clean Git projects; it does not establish other identities, non-Git carry, inner Docker, SSH/VNC/IDE services, or hostile-workload container isolation. Match the admitted registry identity and shared Git metadata ownership before enabling any additional profile. Do not rewrite registry identities or use wildcard Git trust to make qualification pass. The explicit REST no-borrow setting is `borrowCredentials: []`; the agent selector remains `agent: "none"`. Synthetic job rows have null/absent provider `state` and are excluded before exact-name/ID ownership matching. Every live inventory read first verifies the running Hub release, including observations of absence.
