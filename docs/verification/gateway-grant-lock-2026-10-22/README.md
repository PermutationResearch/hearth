# The serving role locks a gateway grant through a definer function (2026-10-22)

As `hearth_app`, every gateway grant verification and revocation failed
with `permission denied for table native_gateway_grants`: 20 tests in
`gateway_grants`, `gateway_proxy` and `native_gateway`
([synthetic-provider-tests](../synthetic-provider-tests-2026-10-22/README.md)).
Fixed in commit `5c390bc`.

## Cause

Verification takes a grant's row `FOR SHARE` and revocation takes it
`FOR UPDATE`, so that a revocation cannot slip between a verifier's checks.
PostgreSQL treats a locking read as a possible write: it needs UPDATE on the
table. `db::apply_runtime_grants` takes UPDATE back from the serving role on
every table an append-only trigger guards, and `native_gateway_grants` is
one. Plain runs act as the owner, which is why only `hearth_app` runs
failed. Company OS met the same trap and kept the lock, taking it in a
`SECURITY DEFINER` function.

## Fix

**Migration 49: `native_gateway_grant_lock(jti uuid, exclusive boolean)`.**

- **What it does.** It returns the grant's row, locked `FOR UPDATE` when
  `exclusive` and `FOR SHARE` otherwise. It writes nothing.
- **Whose rights.** It is `SECURITY DEFINER` with `search_path` pinned, so
  it runs with the owner's rights.
- **Who may call it.** Execute rights are revoked from PUBLIC.
  `apply_runtime_grants` grants them to the serving role, beside
  `redact_thread_event()` and `redact_stored()`.

The three locking reads call it instead of locking the table:

- `GatewayGrants::verify`, shared;
- `GatewayGrants::revoke`, exclusive;
- the accounting scope check, shared.

The lock itself is the same, and the serving role still holds no UPDATE on
grants.

**The runtime-role invariant** (`the_runtime_role_works_but_cannot_rewrite_history`)
gains four rows. As `hearth_app`:

- updating a grant is denied;
- locking one with `FOR SHARE` is denied;
- locking one through the function, shared or exclusive, works.

**A sweep for the same trap elsewhere** found nothing more. It listed every
table whose UPDATE the role loses (22, from the append-only triggers in the
migrations), then searched the source's SQL strings and the migrations'
functions for a locking read of any of them:

- in Rust, the only other match is `FOR UPDATE OF r`, which locks
  `gateway_reservations`, a table the role may update;
- in SQL, the functions that lock such tables are already `SECURITY
  DEFINER`: `redact_thread_event`, `redact_stored`, and the new one.

`docs/operations/database-roles.md` now records the rule: before taking
UPDATE away from a table, look for locking reads of it.

## Runs

In the Lima VM `fcnest`, from `630c89d` plus this branch.

| Run | Result |
|---|---|
| The nine `synthetic-provider` binaries as `hearth_app` | 91 passed, 0 failed, 1 ignored (20 failed before) |
| The same, plain | 91 passed, 0 failed, 1 ignored |
| Full `hearth-control`, plain (107 test binaries) | 611 passed, 0 failed, 15 ignored |
| The same as `hearth_app` | 611 passed, 0 failed, 15 ignored |
| `cargo clippy -p hearth-control --features synthetic-provider --all-targets -- -D warnings` | clean |
| `scripts/check-before-commit.sh` on the commit's files | passed |

`verification_rechecks_expiry_after_the_grant_share_lock_waits` passes as
`hearth_app`: a verifier still waits on a revoker's lock, now through the
function.

## Red proofs

`scripts/regression-mutation-check.sh` from commit `5c390bc`: **all 6
caught.**

| Mutation | Defect | Caught by |
|---|---|---|
| `grant-lock-runs-as-owner` | the function is `SECURITY INVOKER` | `the_runtime_role_works_but_cannot_rewrite_history` |
| `serving-role-may-call-the-grant-lock` | `migrate` revokes EXECUTE instead of granting it | the same |
| `serving-role-never-updates-a-grant` | `migrate` leaves the serving role UPDATE on grants | the same |
| `grant-verification-locks-through-the-function` | `verify` locks the table directly again | `grants_sign_full_hearth_scope_and_cap_expiry_without_recording_bearer_secrets`, as `hearth_app` |
| `grant-revocation-locks-through-the-function` | `revoke` locks the table directly again | `revocation_is_durable_idempotent_and_audited_without_mutating_the_mint`, as `hearth_app` |
| `grant-lock-function-share-locks` | the function reads the row without locking it | `verification_rechecks_expiry_after_the_grant_share_lock_waits`, as `hearth_app` |
