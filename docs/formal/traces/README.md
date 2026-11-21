# Known journals for the approval-flow trace check

Step 3 of [checking real journals against the model](../../plans/approval-log-conformance.md).
Each journal here has a known answer. A checker that has not been shown to refuse a
bad journal proves nothing, so these come before any real journal (step 4).

Run one with:

```sh
bash scripts/approval-conform.sh docs/formal/traces/bad-start-without-approval.json
```

| Journal | Expected | Where it goes wrong |
| --- | --- | --- |
| `crates/hearth-control/tests/fixtures/approval_path_journal.json` | PASS, 6 replies | nowhere: what a real control plane journals (`a_real_runs_journal_is_the_recorded_one`) |
| `good-cancel-while-waiting.json` | PASS | nowhere: a cancel while a call waits, with turn events |
| `bad-start-without-approval.json` | FAIL reply 5, line 2 | c5 leaves the machine and starts with no `tool.approved` |
| `bad-outside-call-on-a-policy.json` | FAIL reply 5, line 1 | c5 leaves the machine and starts on `auto`, never held |
| `bad-write-started-twice.json` | FAIL reply 6, line 2 | a1 changes something and starts a second time |
| `bad-start-for-other-arguments.json` | FAIL before TLC | c5 starts with other arguments than proposed |
| `bad-cancel-of-a-running-call.json` | FAIL reply 1, line 2 | a turn's end cancels c1 after it started |
| `bad-result-without-start.json` | FAIL reply 1, line 1 | c1 has a result and no start |
| `bad-cancel-without-request.json` | FAIL reply 1, line 2 | a waiting call is cancelled with no `turn.cancel_requested` |

How they were made:

- The first four `bad-` journals are the fixture altered as
  `a_journal_that_starts_a_call_nothing_admitted_does_not_replay` alters it in
  `crates/hearth-control/tests/approval_path.rs`; `bad-cancel-of-a-running-call` is
  `a_journal_that_cancels_a_running_call_does_not_replay`'s; `bad-result-without-start`
  is the fixture without c1's `tool.started`, the case the plan adds.
- `good-cancel-while-waiting` is written by hand from what
  `a_cancelled_turn_journals_each_call_it_never_started` checks, with the turn events
  the fixture's recording drops. `bad-cancel-without-request` is it without
  `turn.cancel_requested`.

When the fixture changes, the journals made from it change with it. Only the call
each one alters differs from the fixture.
