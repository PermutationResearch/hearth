# Agent databases: clone the machine, not the cluster

**Status:** proposed, 2026-11-03, for owner decision. Supports
[per-repo environments](../plans/hearth-toml.md). Nothing is built.

Decision: an agent's application database lives **inside its machine**, on the
machine's own volume. It is seeded once and copied per agent by the clone
Hearth already uses for machines. It never lives in the control-plane Postgres
cluster.

## Why not the control-plane cluster

The review that prompted this suggested generalizing the test suite's
throwaway databases (a `CREATEDB` role) into one database per agent. That
puts code the agent controls next to Hearth's source of truth: the same
cluster, its connection limits, its `pg_hba`, its WAL and its backups. A
repository's migration could reach the cluster through anything the
database role allows. It would also force the agent's connection string to
carry a credential for a server outside the VM, against the rule that a VM
holds no host credentials. The test databases are a test fixture, not a
pattern to ship.

## The mechanism

What the code already does: a machine's disk is a ZFS volume.
`machine create` clones an image snapshot and `machine clone` is a
copy-on-write clone of another machine's snapshot
(`crates/hearth-host/src/host.rs`, `clone_machine`, `clone_volume`).
Firecracker gets one drive per machine (`firecracker.rs:78-96`).

1. **Seed once.** Start a seed machine from the repository's
   environment. Run its setup (install, migrate, seed data), then **stop
   Postgres cleanly inside the guest** and flush the guest's disk before the
   snapshot is taken. A clean shutdown makes the snapshot transactionally
   consistent. The flush matters because Hearth runs Firecracker with the
   `Unsafe` cache, which already lost checkpoint bytes once.
2. **Copy per agent.** Each agent machine is a `machine clone` of the seed
   snapshot. Copy-on-write takes constant time whatever the database size,
   and the database comes up with the machine.
3. **Drop.** The database dies with the machine. Destroying a machine is
   already a host operation the control plane records. No `DROP DATABASE` runs
   anywhere, so the fact that `DROP DATABASE` cannot run inside a transaction
   does not arise.
4. **Refresh.** A new seed is a new snapshot. Existing agents keep the seed
   they were cloned from, and each machine records which one that is.

**Fallback,** only if a repository's database must outlive or move between
machines: a second drive per machine (`drive_id` other than `rootfs`), cloned
from a seed volume. That is new host code (a second drive in the Firecracker
config, a second ZFS volume, and cleanup of both). Build it when one
repository needs it, not first.

**Inside the guest, `CREATE DATABASE … TEMPLATE`** stays available to the
agent, for example to keep a pristine copy next to a working one. It copies
the files, so it takes time proportional to size. It needs the template to
have no connections. It is the repository's business, not Hearth's.

## Where the record goes

The review said the drop should be written to "the ledger" and pointed at
`scripts/ledger_column_guard.py`. That script is a migration lint: it
refuses column changes to trigger-guarded tables. It records nothing. Hearth's
tamper-evident record is the hash-chained `audit_events` table and the thread
journal (`docs/operations/database-roles.md`). Seeding, cloning and
destroying a machine go there, through the machine operations the control
plane already records. No new log is needed.

## What would change this

- A repository whose seed is too large to keep in every machine's snapshot
  chain. That case needs the second-drive fallback.
- A need to share one database between agents. That is a service, not a
  clone, and needs its own decision.
