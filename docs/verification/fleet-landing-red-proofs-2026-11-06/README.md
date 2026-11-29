# The landing gate's two red proofs (2026-11-06)

**The claim under test.** [The landing review plan](../../plans/fleet-landing-review.md)
says a received proposal must wait for a person, and that only someone with
current editor or owner access may decide. Its two red proofs were owed: remove
each guard and a test must see the failure.

## Source identity

These results attach to **this tree**, not to an earlier candidate:

- `96164af` plus the uncommitted working tree as of 2026-11-06, synced into the
  VM by `scripts/lima-dev.sh`;
- the two files mutated and restored, by SHA-256, so the identity is auditable:
  - `crates/hearth-control/src/fleet/store.rs` — `4bacd98f4076434cdd453cd63114955d4311cdd7073df9fd9a4125b0a19c705e`
  - `crates/hearth-control/src/fleet/worker.rs` — `3ed491d84d38d481031a552933e3ec21fedf6c2d44d8783de7db4c2b122bc88b`

After each proof the VM copy was restored from a pre-mutation copy, and its hash
was compared with the Mac's file: equal, with no mutation marker left.

## Environment

`fcnest` Lima VM (Ubuntu 24.04 aarch64, 4 GiB):

```
$ psql --version
psql (PostgreSQL) 16.15 (Ubuntu 16.15-0ubuntu0.24.04.1)
$ pg_isready
/var/run/postgresql:5432 - accepting connections
```

Tests ran as `lima-dev.sh` runs them (`HEARTH_TEST_DATABASE_URL='host=/var/run/postgresql
dbname=postgres'`), but with the working copy mutated inside the VM rather than
resynced from the Mac. `-j 1` is required: with `-j 2` the link of the
`fleet_driver` binary was OOM-killed (`ld terminated with signal 9`).

## Green baseline

```
$ cargo test -j 1 -p hearth-control --test fleet_store
test result: ok. 28 passed; 0 failed; 0 ignored
finished in 164.35s

$ cargo test -j 1 -p hearth-control --test fleet_driver \
    two_builtin_workers_overlap_park_for_review_then_publish_sequentially
test result: ok. 1 passed; 0 failed; 0 ignored
finished in 42.06s
```

## Red proof 1 — the park gate

Mutation in `worker.rs` (`integrate_received`), the gate that parks a proposal:

```diff
-        if require_review {
+        if false && require_review {
             self.store.await_review(a).await?;
             return Ok(());
         }
```

```
$ cargo test -j 1 -p hearth-control --test fleet_driver \
    two_builtin_workers_overlap_park_for_review_then_publish_sequentially
thread '…' panicked at crates/hearth-control/tests/fixtures/fleet_driver_support.rs:795:9:
assertion `left == right` failed: a received proposal must wait for a person before it lands
  left: "integrated"
 right: "awaiting_review"
test result: FAILED. 0 passed; 1 failed; 7 filtered out
```

## Red proof 2 — the grant check

Mutation in `store.rs` (`decide_review`), the machine-grant check the comment on
`a_review_needs_current_editor_access_not_just_team_membership` names:

```diff
-        authorize(&tx, user, owner.get(0), owner.get(1), true).await?;
+        // MUTATION: machine-grant check removed
```

```
$ cargo test -j 1 -p hearth-control --test fleet_store \
    a_review_needs_current_editor_access_not_just_team_membership
thread '…' panicked at crates/hearth-control/tests/fleet_store.rs:1083:5:
viewer access must not approve a landing
test result: FAILED. 0 passed; 1 failed; 27 filtered out
```

## What this does and does not say

- It says both guards are load-bearing and the two tests detect their removal, on
  this tree, with Postgres 16.15.
- It says nothing about the rest of `hearth-control`, about a coordinator
  principal's other paths, or about the console.
- Earlier cloud runs recorded against a different candidate stay separate; do not
  merge their counts with these.

## Reproduce

```
limactl start fcnest
scripts/lima-dev.sh cargo test -j 1 -p hearth-control --test fleet_store --no-fail-fast
# then inside the VM, with the env below, after mutating one line and restoring it:
#   . ~/.cargo/env
#   export CARGO_TARGET_DIR=$HOME/hearth-target CARGO_INCREMENTAL=0
#   export HEARTH_TEST_DATABASE_URL='host=/var/run/postgresql dbname=postgres'
#   cd ~/hearth && cargo test -j 1 -p hearth-control --test fleet_driver <filter>
```
