# Several control-plane instances

`hearth-control serve` can run on several nodes at once behind a load
balancer, all using one PostgreSQL database. The database is the only shared
state. Any instance can serve any request, and if one stops, the others carry
on with its work.

## What each part does with several instances

| Part | Across instances |
| --- | --- |
| Thread runs | Leased per instance and renewed while they run; a run whose instance stopped resumes on another once its lease expires (default 30 s). Every write a run makes is fenced by its lease. |
| Live thread events (SSE, AHP) | Every stored event is announced with `NOTIFY` when it commits. Each instance relays new events to the viewers attached to it, so a viewer on any instance sees every run live. Streamed text deltas reach only viewers on the instance running the turn; the others see each reply when it is stored. |
| Idle sweep | Each open tunnel or agent session holds a lease row renewed every 30 s. Every instance's sweep skips a machine with a live lease. Waking and stopping a machine take its advisory lock, so a wake on one instance and a stop on another never interleave. |
| Routines, teammates | Claimed with row locks and unique keys; each due firing runs once. |
| Sign-in, sessions | In the database (login requests, one-time codes, hashed session tokens). No sticky sessions. |
| Placement, quotas | Row locks on team and hosts ([placement](placement-and-quotas.md)). |
| Audit chain | One head row, locked per audit insert, shared by all instances ([database roles](database-roles.md)). |
| Migrations | One instance applies them under an advisory lock; the others wait. |

## Setting it up

1. **One user CA for all instances.** Machines trust only the CA they were
   created with.
   - Copy `user_ca_ed25519` and `user_ca_ed25519.pub` from the first
     instance's state directory to every other one before starting it.
   - The first instance records the CA's fingerprint in the database. An
     instance with a different CA refuses to serve and names both
     fingerprints.
2. **The control key on every host.** Each instance reaches hosts over SSH
   with `control_ed25519`. Either copy the same key to every instance, or
   append each instance's `hearth-control key` line to every host's
   `authorized_keys`.
3. **The same configuration everywhere.** `public_url`, `[oidc]`,
   `instance_admins`, `session_hours`, `[placement]` and the model settings
   must be identical on all instances.
4. **Reachability.** Every instance must reach every host over SSH, and
   every guest address, for tunnels and agent tools.
5. **A direct database connection.** The event relay uses `LISTEN`, which
   does not work through a transaction-pooling proxy (PgBouncer in
   transaction mode). Point `database_url` at PostgreSQL, or at a
   session-mode proxy.
6. **Connection budget.** Each instance opens up to 16 serving connections,
   plus one for the relay and a few for admin commands. Set PostgreSQL's
   `max_connections` to more than instances × 20.
7. **Load balancer.**
   - Any balancing works. Health checks use `GET /readyz` (503 while the
     database is unreachable or on another schema).
   - SSE (`/api/v1/threads/{id}/events`) and WebSocket routes need long
     timeouts and no response buffering.

`/metrics` reports `hearth_control_instances`: instances that refreshed their
row within the last minute.

## Stopping and upgrading an instance

On SIGTERM (systemd stop) or Ctrl-C an instance:

1. stops its background loops, so it starts no new work;
2. hands its running threads to the others by expiring their leases now
   (another instance resumes them within half a lease);
3. lets open requests finish for up to 10 seconds, then exits.

Its own runs stop at their next lease check, because their writes are fenced.

Upgrades that add migrations: `serve` refuses a schema other than its own,
and `/readyz` returns 503 on older instances once a newer one has migrated.
Upgrade all instances together, or stop the old ones before the first new
one starts. Rolling upgrades across schema versions are not supported yet;
they would need expand-and-contract migrations.

## Not done

- The native provider runtime and the model gateway are not started by
  `serve` (see the conformance review). Two pieces of their state are
  per-process and would need work before they run with several instances:
  - the gateway session registry;
  - gateway reservation recovery, which treats every other owner as dead.
- `stop_agent` (stopping a child agent) reaches only children run by the
  same instance; cancelling a thread works from any instance.
- A rolling upgrade across schema versions (above).
- Verified in tests with several instances on one database: event relay,
  activity leases, wake/stop locking, CA identity, lease release, lease
  renewal under a slow database. Not yet run as separate processes behind
  a real load balancer.
