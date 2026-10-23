# The synthetic-provider suites pass again (2026-10-22)

Plain `cargo test` never builds the nine `hearth-control` test binaries
gated on `synthetic-provider`:

- `gateway_accounting`, `gateway_grants`, `gateway_proxy`;
- `native_gateway`, `native_guest_acceptance`;
- `provider_runtime`, `provider_native_lifecycle`,
  `provider_native_permissions`, `provider_sessions`.

At `59d75d6` eight of their tests failed, found while checking the
`perf/query-cache` branch. The same eight failed at `2576963`, the commit
these fixes start from. Feature clippy
also failed there, on three lints. All of it was in the tests; the product
code was right.

## What was wrong

- **Missing machine grants (6 tests).**
  - Which: `provider_native_permissions` (4, refused `tool.approve`) and
    `provider_sessions` (2, refused `thread.view`).
  - Why: since `2ce0256` every machine role is an explicit grant. Both
    fixtures made the person a team owner and inserted the machine
    directly, so the person held no role on it.
  - Fix: both fixtures now grant the person owner, as creating a machine
    does (`reserve_machine`).
- **Two upgrade tests that could no longer run (2 tests).** The two
  `populated_schema23_*` tests in `provider_native_lifecycle` filled a
  schema-23 database through today's `ProviderSessions`. That worked only
  while migration 24 was the newest. Today's binary locks a thread through
  `threads.predecessor_thread_id` (migration 33), which schema 23 lacks:
  the `Internal("database: db error")` at `store.begin`. `check_current`
  refuses an older schema anyway.
  - **Seeding.** The tests now write the session as rows, the way the
    schema-23 binary left it: the row and `provider.session.started` event
    from `begin`, then one observation with its journal event.
  - **The upgrade.** They run the real upgrade, 24 through the latest.
  - **Kept.** Every old column of the session row and of the observation
    and journal rows is kept. Later migrations add columns, so the check is
    "each old column unchanged", not equality.
  - **What today's control plane does with it.**
    - `reconcile` leaves the session `cleanup_uncertain`, with no launch.
    - A cleanup with a valid signature is refused: launch pins arrived with
      schema 24, so a legacy session has none.
    - A fresh human turn cannot start a new epoch.
  - **Dropped from the old active-upgrade test:** its steps on a lease held
    across the migration (renew, record a launch, interrupt, clean up, new
    epoch). An upgrade stops every instance first
    ([upgrade-and-rollback](../../operations/upgrade-and-rollback.md)), and
    no binary can now hold a lease on both schemas. The same steps on a
    current schema are covered by the other lifecycle tests.
- **Feature clippy (3 lints).**
  - `tests/provider_native/common.rs` is shared by four test crates, each
    using part of it, so it allows dead code, as `tests/common/mod.rs`
    does.
  - `decode_key` in `tests/native_guest_acceptance/support.rs` uses
    `as_chunks`.

## Runs

In the Lima VM `fcnest`, from `2576963` plus these fixes.

| Run | Result |
|---|---|
| `cargo clippy -p hearth-control --features synthetic-provider --all-targets -- -D warnings` | clean |
| The nine feature-gated binaries, plain | 91 passed, 0 failed, 1 ignored |
| The same as `hearth_app` | 71 passed, 20 failed, 1 ignored; the four suites changed here pass, and the 20 failures fail identically at `2576963` (below) |
| `native_runtime` (shares the fixture), plain and as `hearth_app` | 4 passed each |

## Row locks on `native_gateway_grants` as `hearth_app`

Fixed the same day by migration 49
([gateway-grant-lock](../gateway-grant-lock-2026-10-22/README.md)). Before
that, twenty tests failed as the restricted serving role, before and after
the fixes above:

- `gateway_grants`: 4;
- `gateway_proxy`: 14 (`503`s and `db error`);
- `native_gateway`: 2.

Postgres's log gives the cause: `permission denied for table
native_gateway_grants`, 60 times. Grant verification takes the grant's row
`FOR SHARE` (`gateway_grants.rs`, `gateway_accounting/scope.rs`), and
revocation takes it `FOR UPDATE`. A locking read needs UPDATE privilege,
which `db::apply_runtime_grants` revokes from `hearth_app` on every table an
append-only trigger guards. The native gateway is not enabled in any
deployment yet (C07, C08), so nothing live hit it.

## Red proofs

`scripts/regression-mutation-check.sh`: **both caught.**

| Mutation | Defect | Caught by |
|---|---|---|
| `upgrade-keeps-legacy-session-rows` | migration 24 moves an active legacy session's `expires_at` | `populated_schema23_active_upgrade_retains_history_and_reconciles_without_trust` |
| `upgrade-invents-no-legacy-launch` | migration 24 inserts a well-formed launch pin for every legacy session | `populated_schema23_uncertain_upgrade_preserves_history_and_refuses_retroactive_trust` |

The second was first reported BROKEN. Its invented launch held the
provider binding, which does not decode as a launch binding, so the test
failed on decoding rather than on its assertion. Remade with a
well-formed launch binding, it was caught.

The grant and lint fixes are test-only and have no product guard to prove.
