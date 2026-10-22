# Fewer queries to reach a machine (2026-10-22)

The first traces ([otel-tracing](../otel-tracing-2026-10-22/README.md))
showed a tool call's `hearth.machine.reach` making 51 queries when it woke
the machine and 36 when the machine was running. Every query below was read
from those spans (`db.query.text`), in order.

## Where the queries went

| Step | Queries before | After | Why it changed |
|---|---:|---:|---|
| The run still holds its lease (`lock`) | 4 | 4 | |
| The thread's team and machine names | 1 | 1 | |
| `machine_for` in `open_tunnel` (authorize `machine.ssh`) | 6 | 1 | one joined lookup |
| The tunnel: activity lease, the wake guard and the host's view, last activity, audit | 7 | 7 | |
| Waking only: the start (accounts for three people, two with no login yet; the host's reply written back; its audit row) | 15 | 8 | accounts set-based |
| `machine_for` in `issue_certificate` | 6 | 1 | one joined lookup |
| The person's login, live account, email | 3 | 2 | the email comes with the login |
| The certificate and its audit row | 4 | 4 | |
| The run still holds its lease and was not cancelled | 5 | 5 | |
| **A running machine** | **36** | **25** | |
| **A machine the reach wakes** | **51** | **33** | |

## What changed

- **`Control::machine_for`** read the team, the caller's membership, the
  machine, the membership again (inside `require`), the grant and the host:
  six statements. It now reads them in one (`registry::machine_lookup`, left
  joins from `teams`), then makes the same decisions in the same order:
  - a user who is not a member is refused with the same words whether or not
    the team exists; the local admin and the system learn that a team does
    not exist;
  - a member learns that a machine name is free;
  - the subject is built as `subject()` builds it (roles only for a user),
    and a denial is audited by the same code (`Control::decide`, which
    `require` now calls too);
  - a machine whose host is missing is an internal error.

  One statement is also one snapshot: before, the six reads could each see a
  different moment. Every machine route uses `machine_for`, so each pays one
  query instead of six, not only the agent.
- **`people::for_start`** asked, for each person allowed on the machine:
  their login, then inserted their account row, then read its `sudo`. It now
  inserts every row in one statement and reads every login and `sudo` in one
  join. A person with no login yet still gets one chosen, as before
  (`assign_login`); the start's cost no longer grows with the team.
- **`issue_certificate`** read the person's email a second time; it now
  comes from the same read as their login (`people::identity_and_email`).

Not changed: the run's lease and cancel checks before and after (they
guard against a runner that lost its lease), the tunnel's lease and wake
guard, the second `machine_for` (a certificate is authorized again right
before it is signed), and the audit rows.

## Tests

In the Lima VM `fcnest`, as in the tracing record.

- **`reaching_a_machine_stays_within_its_query_budget`**
  (`tests/otel_traces.rs`): one run, one `bash` call; the reach that wakes
  the machine makes at most 33 queries and the end-of-run reach at most 25,
  counted from their spans. A failure lists every query.
- **`a_machine_named_by_team_and_name_keeps_each_refusal`**
  (`tests/service.rs`): on a machine route, an outsider's refusal reads the
  same for an existing and a missing team; a member gets "not found" for a
  free name; the local admin gets "not found" for a missing team, and for a
  machine it holds no role on, an audited authorization refusal.

| Run | Result |
|---|---|
| Full `hearth-control` suite, plain (106 test binaries, at the fix before the test's `SET` filter) | 591 passed, 2 failed, 15 ignored |
| The same as `hearth_app` | 592 passed, 1 failed, 15 ignored |
| `thread_tools`, plain, three runs in a row after it | 30 passed each time |
| `otel_traces` with the `SET` filter, plain and as `hearth_app` | 4 passed each |
| `cargo clippy -p hearth-control --all-targets -- -D warnings` | clean |
| `scripts/check-before-commit.sh` on the commit's files | passed |

The failures, as seen:

- **The budget test, as `hearth_app` only:** 34 queries, one over. The
  extra one was the `SET ROLE` that a connection the pool opened during
  the reach runs first. It is the pool's, and whether a reach opens a
  connection is up to the pool, so the test no longer counts `SET`
  statements; it then passed in both modes.
- **`thread_tools`, plain only:**
  `a_durable_cancel_request_stops_later_calls_even_without_a_local_signal`
  (the run ended `turn.failed`, not `turn.cancelled`) and
  `a_call_cut_short_by_a_restart_is_uncertain_and_never_run_again` (the
  thread stayed `running`; the log said "telemetry lost its run lease"; it
  runs on a 1.5 s lease). Both passed in the `hearth_app` pass, in the
  targeted run before it, and in three full runs of `thread_tools` after
  it. Neither failure is on the changed paths: the cancelled call is
  refused before any reach, and recovery does not reach the machine. They
  look like lease timing under the full suite's load; that was not proven
  on the commit before this change.

### Red proofs

`scripts/regression-mutation-check.sh` from commit `b300091`: **all 3
caught.**

| Mutation | Defect | Caught by |
|---|---|---|
| `reach-stays-within-its-query-budget` | `machine_for` authorizes through `require` again (two more reads per call) | `reaching_a_machine_stays_within_its_query_budget` |
| `machine-route-outsider-denial-reads-the-same` | a non-member passes the team check | `a_machine_named_by_team_and_name_keeps_each_refusal` |
| `machine-start-sends-each-sudo` | the batched read drops each account's `sudo` | `sudo_is_granted_by_the_owner_only_audited_and_sent_at_the_next_start` (`tests/people_accounts.rs`) |
