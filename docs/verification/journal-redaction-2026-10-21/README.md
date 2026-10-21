# Historical redaction, slice 1: the journal chain over digests (2026-10-21)

**Plan:** [historical-redaction](../../plans/historical-redaction.md).

**Owner's decision:** "chain over digests". Each link hashes the payload's
digest, which is stored beside it. Only a privileged redaction path may
replace a payload, and every redaction is an audit-chain event.

## What changed

**Migration 34 (`0034_redactable_journal.sql`):**

- **`thread_events.payload_sha256`.** Set by a `BEFORE INSERT` trigger
  (`zy_`, which runs before the chain's `zz_`). Values a client sends are
  ignored.
- **The link covers the digest.** `thread_event_bytes` now hashes
  `hex(payload_sha256)`, not the payload text.
- **Existing history is re-chained once.**
  - **Old hashes are kept.** Each old hash moves to `v1_hash`.
  - **Two audit rows record it.** An `integrity.rechain` row records the
    number of threads and events, and the digest of every thread's old head
    (in bytewise thread order). A fresh `integrity.checkpoint` row then
    records the new heads.
  - **An empty journal gets neither row,** so a fresh install has no extra
    audit rows.
- **`thread_event_redactions`.** One row per redaction of one event:
  - its ordinal;
  - `from_sha256`, `to_sha256`;
  - profile and run ids;
  - counts per rule.

  It is append-only, with no TRUNCATE, and has a foreign key to the event.
- **The append-only guard (`threads_append_only`) has one exception.** On
  `thread_events`, an `UPDATE` that changes only `payload` passes while the
  transaction-local flag `hearth.redacting` is on. Any other change is
  refused.
- **`redact_thread_event(thread, seq, expected, payload, profile, run,
  findings)`.** It is `SECURITY DEFINER` and revoked from `PUBLIC`.
  - **It returns:**
    - `busy` while the thread is running;
    - `stale` unless the current payload's digest is `expected`;
    - `unchanged` when the replacement is identical;
    - otherwise `applied`: it sets the flag, replaces the payload, writes
      the record and a `redaction.applied` audit row (thread, seq, ordinal,
      profile, run, both digests, counts), and clears the flag.
  - **It refuses** a replacement of another JSON type, and findings that
    are not an object.
  - **`payload_sha256`, `hash` and `prev_hash` never change.**
- **An index** on `audit_events` for the verifier's lookup of
  redaction rows.

**`db::apply_runtime_grants`.** `hearth_app` loses INSERT on
`thread_event_redactions` and gets EXECUTE on `redact_thread_event`. It
already had no UPDATE or DELETE on the journal.

**`integrity::verify`:**

- **Links** are recomputed over `payload_sha256`.
- **Each stored payload** must hash to its latest redaction's `to_sha256`,
  or to `payload_sha256` when it has none.
- **Redaction records** must form a chain per event (ordinal 1, 2, …). The
  first `from` must be the original digest, and each next `from` the
  previous `to`.
- **Each record needs its audit row.** The count of records must equal the
  count of `redaction.applied` audit rows.
- **Old checkpoints are checked against `v1_hash`.** These are checkpoints
  written before the re-chain row. The old heads must match the re-chain
  row's digest.
- **One event may be fixed by several checkpoints.** The map used to keep
  only the latest per event. After the re-chain, the migration's own
  checkpoint shadowed the older one, so a forged `v1_hash` was missed (see
  below).

**`redaction.rs`.**

- **`read_event`** returns a payload and the SHA-256 of its stored text.
  jsonb's text form cannot be rebuilt in Rust, so the digest comes from
  PostgreSQL's own text.
- **`redact_event`** calls the function. It returns `Applied`, `Stale`,
  `Unchanged` or `Busy`, and the function's own refusals as `Invalid` with
  their message. The crate's general database error keeps only "db error".

**Docs:** `docs/operations/database-roles.md` (roles table, chain section,
what `verify` reports).

## Tests

**`tests/journal_redaction.rs`** (10):

- a redaction replaces the text, keeps the link, verifies, and is
  audited with counts only (no secret in the audit row);
- a payload redacted twice still verifies;
- a stale digest is refused and nothing changes;
- the same text records nothing;
- a running thread is `busy`;
- the shape is kept;
- **tampering is found:**
  - an owner's later edit of a redacted payload;
  - an owner's forged record with no audit row;
- **the guard** lets the flag change the payload and nothing else, and
  refuses everything without it;
- **an upgrade from schema 33:**
  - a journal and a checkpoint, then migration 34;
  - verify passes: 2 checkpoints, `v1_hash` kept, the hash changed, the
    re-chain row counts 2 threads and 6 events;
  - a forged `v1_hash` is then caught twice: by the old checkpoint, and by
    the re-chain row.

**`tests/integrity.rs`.** The full-rewrite attack now also rewrites the
payload's digest, the step that makes it consistent. Only the checkpoint
catches it, as before.

**`tests/runtime_role.rs`,** three new cases for the role:

- with the flag set, `UPDATE thread_events` is denied;
- `INSERT` into `thread_event_redactions` is denied;
- `redact_thread_event` can be called (here it raises "no such event",
  `P0001`).

**Green, aarch64 `fcnest`:**

- `journal_redaction` 10/10;
- `integrity` 4/4;
- `runtime_role` 2/2;
- `migrations` 8/8.

`migrations` needed one change: its upgrade test's hard-coded list of
applied migrations now ends in 34.

### Red proofs: 11/11 caught by the expected test

Files: `mutants.py`, `run_mutants.py`, `mutants.json`, and excerpts in
`mutant-logs/`.

| Mutant | Caught by |
|---|---|
| `link-over-payload`: the link hashes the payload again | `a_recorded_redaction_replaces_the_text_and_the_chains_still_verify` |
| `guard-allows-any-column` | `the_guard_lets_a_redaction_change_the_payload_and_nothing_else` |
| `no-stale-check` | `a_redaction_of_a_payload_that_changed_since_its_scan_is_refused` |
| `no-busy-check` | `a_running_thread_is_not_redacted` |
| `no-shape-check` | `a_redaction_keeps_the_payloads_shape` |
| `no-redaction-audit-row`: the function audits under another action | `a_recorded_redaction_replaces_the_text_and_the_chains_still_verify` |
| `verifier-ignores-payload` | `a_redacted_payload_changed_again_by_the_owner_is_found` |
| `verifier-ignores-audit` | `a_redaction_record_without_its_audit_row_is_found` |
| `old-checkpoints-against-new-hashes` | `an_upgraded_journal_is_rechained_over_digests_and_old_checkpoints_still_verify` |
| `old-heads-unchecked` | the same |
| `runtime-may-write-records`: INSERT on records not revoked | `the_runtime_role_works_but_cannot_rewrite_history` |

**An overlap in fcnest.** The other session's script ran a sync and a short
`hearth-host` build during one of these runs. Every mutant still failed
where expected, and the green runs before and after passed. The whole
tree was then re-checked from a fresh sync (below).

**Found by the tests on the first run:**

- **The shape refusal's message was lost.** The crate keeps only "db error",
  so `redact_event` now maps the function's `RAISE` to `Invalid` with its
  message.
- **The upgrade test's forged old hash was missed by the old checkpoint.**
  This is the shadowing described above, now fixed.

## The whole tree (aarch64 `fcnest`, 2026-10-21)

These runs cover all of today's changes: the replay rule, reconnect, long
names, and this slice.

- **Formatting and lint:**
  - `cargo fmt --check` on every changed file: clean, with fcnest's
    rustfmt (1.10.0) and the Mac's;
  - `cargo clippy --workspace --all-targets -- -D warnings`: clean.
- **`cargo test --workspace`:** 1,045 passed, 1 failed, 32 ignored.
  - **The failure** was the other session's uncommitted materializer test,
    with one of its mutants applied in the VM during this run. That
    session's unmutated run passes 133/0.
  - **Three suites did not run,** because a disk cleanup deleted their
    binaries mid-run: the `hearth-control` library unit tests,
    `hearth-optchat`'s `conformance`, and `hearth-testmodel`. They were run
    afterwards: the library tests in the role suite, the other two on their
    own. All pass.
- **The role suite (`hearth-control` as `hearth_app`):**
  - 430/0 on its first complete run;
  - 429/1 on the re-run after the other session's mutant window. The one
    failure is an intermittent restart test that did not recur in 13
    re-runs (see [tool-replay](../tool-replay-2026-10-21/README.md)).
- **`hearth-host`:** 133/0 from a fresh sync.
- **The console:** `tsc` clean (app and e2e), 203/203 tests.

## Not covered (later slices)

- **Finding secrets.** No scanner, rules or profiles yet; tests write the
  replacement text themselves. Coming in slices 2 and 3.
- **Every other store** in the plan's coverage table: the memory log,
  memory nodes, tool-call arguments, provider state and the rest. Until
  slice 3 redacts them together, a secret redacted from the journal can
  still be in those copies.
- **Runs, shards, workers, and the admin page** (slices 4–5).
- **Backups, WAL, and old row versions** still hold plaintext. A
  redaction cannot reach them; see the plan.
- **The cost of the re-chain on a large journal.** It is one pass, row by
  row, inside the migration's transaction. It has only been measured on
  test fixtures.
