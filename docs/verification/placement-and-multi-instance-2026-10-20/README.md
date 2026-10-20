# Placement, quotas and several control-plane instances (2026-10-20)

Conformance review: "Cloud-only: placement, quotas, billing, high
availability" was not built. Guides: [placement and
quotas](../../operations/placement-and-quotas.md), [several
instances](../../operations/high-availability.md). Billing is a separate
slice.

## What was built

**Placement and quotas** (`src/placement.rs`, migration 28):

- **Placement.**
  - Hosts report CPUs, memory and pool size (`hearth-host` `{"op":"info"}`,
    recorded at `host check`) or an admin sets them.
  - Hosts can be cordoned, and record the images they listed.
  - Strategy is `spread` or `pack`, with per-dimension overcommit and
    optional regions.
- **Team quotas** on machines, vCPUs, memory and disk.
- **Locking.** Placement, quota checks and the machine record share one
  transaction, which locks the team row and then the candidate hosts by id.
  Resizes reserve their new size before the host is asked and give it back
  if the host fails.
- **Interfaces.**
  - CLI: `host capacity|cordon|uncordon`, `team quota`.
  - HTTP: `GET/PUT /api/v1/teams/{team}/quota`, `GET /api/v1/hosts/capacity`.
  - Action `instance.capacity`, for instance admins and the local admin.

**Several instances** (migration 29), from a read-only audit of every piece
of process-local state:

- **Live events.** A `NOTIFY` trigger on stored thread events, plus one
  `LISTEN` relay per instance (`threads/bus.rs`). It wakes AHP connections
  and delivers to SSE viewers, without duplicates and in order. After a
  reconnect, viewers resume from their last event id.
- **Tunnels and the idle sweep.**
  - Each open tunnel holds a lease row (`machine_activity_leases`), renewed
    every 30 s, lapsing after 90 s; the idle sweep skips machines with a
    live lease.
  - Wake and stop share the machine's advisory lock. Waking waits for it;
    the sweep skips a machine whose lock is held.
- **User CA.** The installation's CA fingerprint is recorded
  (`control_plane_identity`). An instance with another CA refuses to serve.
  CA creation is locked against a concurrent start.
- **Instances.** A row per instance with a heartbeat;
  `hearth_control_instances` appears in `/metrics`.
- **Shutdown.** On SIGTERM or Ctrl-C: stop the loops, expire this
  instance's thread leases, drain for up to 10 s.
- **Lease renewal.** A slow database moment no longer cancels runs: failed
  renewals are retried while the lease is still proven, and a lost lease
  still cancels at once.
- **Pinned host keys.** The `known_hosts` file is replaced by rename,
  never truncated in place.

## Results (aarch64 `fcnest`, PostgreSQL 16)

- **Tests.**
  - `placement` (lib): 5/5.
  - `tests/placement.rs`: 9/9, including the deterministic race. A create
    waits on the team lock held by another transaction that fills the
    quota, then is refused.
  - `tests/multi_instance.rs`: 4/4. `tests/thread_relay.rs`: 3/3.
  - `hostrpc` unit test: 1/1. `hearth-host` `info`: covered in
    `cert_and_rpc.rs`.
  - Already passing and rerun: `authz_table`, `migrations` (expects 29),
    `service` 13, `tunnel` 7.
- **Mutants, each red on its target test.** Placement (6):
  - team lock dropped;
  - quota check skipped;
  - cordon ignored;
  - failed resize not given back;
  - host report overriding an admin's capacity;
  - image filter dropped.

  Several instances (9):
  - relay publishes nothing;
  - no `NOTIFY` trigger;
  - sweep ignores leases;
  - sweep ignores the lock;
  - wake takes no lock;
  - any CA accepted;
  - shutdown releases every instance's leases;
  - `known_hosts` written in place (the reader saw an empty file);
  - renewal without retry (the turn was cancelled: `turn.cancelled`).

## Not covered

- No separate processes behind a real load balancer. The instances in the
  tests are separate `Threads` and `Control` values in one test process,
  sharing one database.
- The native runtime and model gateway are not started by `serve`. Their
  per-process session registry and their reservation recovery stay
  single-instance (listed in the guide).
- `stop_agent` reaches only local children.
- Rolling upgrades across schema versions are not supported.
- Placement counts allocations, not live usage. No machine moves between
  hosts.
