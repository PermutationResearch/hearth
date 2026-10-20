# A06, A07, A08: write races (2026-10-20)

Platform: aarch64 `fcnest` (Ubuntu 24.04, Postgres 16), release profile with
`hearth-control.opt-level=0`, through `scripts/lima-dev.sh`. Each race is made
deterministic by holding the competing transaction open until the request under
test is waiting on a lock (or has finished), then committing it.

| Finding | Test | RED | GREEN |
|---|---|---|---|
| A07 grant vs member removal | `membership_races::a_grant_racing_a_member_removal_never_outlives_the_membership` | Original source: the grant returned 204 and left 1 grant for a non-member | Fix in `Control::grant`: membership row read `FOR SHARE` in the grant's own transaction. Grant refused, 0 orphans |
| A06 stale teammate edit | `membership_races::a_teammate_edit_never_restores_a_field_changed_meanwhile` | Mutant (edit's `FOR UPDATE` removed, VM copy only): name reverted to `Reviewer` | Already fixed in the working tree (read under `FOR UPDATE` in the update's transaction); passes |
| A02 one teammate reservation | `teammate_dispatch::a_routine_run_by_hand_waits_while_its_teammate_works`, `teammate_dispatch::a_scheduled_firing_waits_for_an_ask_being_claimed` | Original source: the manual run started a second piece of work (201), and the scheduled firing started while an ask claim was in flight (1 started) | Fix: `routines::teammate_reserved` locks the teammate row and checks `teammates::busy` for both firing paths, as `claim_next` already did. 409 and `skipped_busy`; `routines` 9, `teammates` 11 |
| A05 worktree removal vs a new turn | `worktree_removal::a_turn_cannot_start_while_its_worktree_is_being_removed` (a ForceCommand wrapper holds the removal at its git step) | Original source: a message sent mid-removal was accepted (202) | Fix: migration 26 `worktree_removals`; the idle check and reservation are one transaction under the thread lock, `claim` refuses every run start while it lives (≤120 s if the control plane stops), released after git. 409, removal 204, no model call; `changes` 5, `subagents` 7, `threads` 18, `migrations` 8 |
| A08 Unix-name collision | `people_accounts::a_login_lost_to_a_concurrent_request_moves_on_to_the_next_name` (existing) | Mutant (unique-violation arm never matches): failed at "a lost name is not an error" | Already fixed in the working tree; passes |

Regressions after the A07 fix: `service` 13, `p0_access` 7, `people_accounts` 10.

Limit: `people::identity` must be called outside a transaction (documented on
the function); all current callers pass plain pool clients.

## A01: legacy `/root` workspaces

Covered by existing tests that passed in the 10-20 full run:
`migrations::legacy_root_threads_are_classified_without_rewriting_their_workspace_or_history`
(populated upgrade from 15) and four `thread_tools` legacy tests (never continue,
recovery retires runs, a running call becomes uncertain once, unreviewed teammate
threads never execute). Mutants in the VM copy: removing migration 16's
classification failed the upgrade test; disabling `execution_block_reason` for
workspace migration together with `claim`'s guard failed 3 of the 4 thread tests
(the fourth covers the separate verify-review guard). The `claim` guard alone is
redundant with the others; removing only it fails nothing.
