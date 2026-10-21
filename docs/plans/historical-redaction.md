# Historical text redaction

**Status:** design, 2026-10-21. Slices are listed at the end; each lands with
its own tests and red proofs.

**What it does.** It finds secrets in thread history that is already stored
and replaces them with `[REDACTED:<rule-id>]`. The history it covers:

- prompts;
- assistant output;
- tool calls and their results;
- the other structured JSON text that threads keep.

**How it runs.**

- Immutable **rule profiles** are generated from a vendored rule database.
- **Runs** split history into **shards**, and bounded workers process them.
- An **admin page** shows profiles and runs.
- Nothing keeps the original text: only profile ids, counts, digests and
  opaque ids.

**Origin.** It adapts a plan written for another control plane (Oban jobs,
Ash state machines, an admin UI) to Hearth's Rust and PostgreSQL stack.

**Owner decisions (2026-10-21):**

| Question | Decision |
|---|---|
| Where | **Hearth.** Redaction stays next to the runtime and the journal that hold the text. Another service can later ask for a run through a narrow API. |
| The journal's integrity | **Chain over digests.** Each journal link hashes the payload's digest, which is stored beside it, not the payload. Only a privileged redaction function may replace a payload. The chain keeps verifying, and every redaction is an audit-chain event. |
| Rules | **Vendored gitleaks** default ruleset (MIT), pinned, with a manifest (commit, checksum, license). Hearth-specific rules are added. A profile selects the enabled rules explicitly, so an upstream update never widens enforcement on its own. |

## What is kept, and what is not

**Rewritten** (text only), in every table listed in the coverage table:

- string leaves of JSON payloads, at any depth;
- text columns.

**Never scanned or rewritten:**

- attachment bytes, and image or PDF contents;
- attachment metadata and references, which are kept.

**Left for later:** threads whose machine is active or running. They are
deferred, and a periodic sweep handles them once the machine is idle. That
way a scrub never races a live turn that may be quoting the same text.

**Each finding becomes `[REDACTED:<rule-id>]`.** The original is not kept
anywhere Hearth controls. What is kept:

- profile ids;
- counts per rule;
- SHA-256 digests (of the original payload, for the chain; of the redacted
  payload, for verification);
- opaque ids (thread, event seq, run, shard).

**What a redaction cannot reach:**

- **PostgreSQL's own copies.** WAL, base backups and the off-host
  append-only copies (`hearth-backup.sh`, the C14 recovery work) still hold
  the plaintext until they expire.
- **Old row versions.** They stay on disk until vacuumed and overwritten.

A run's report says this plainly. It also records the backup and WAL horizon
that still holds plaintext.

## Integrity: the journal chain over digests (slice 1)

**Today (migration 27).** The hash covers the payload itself:

```text
hash = sha256(prev || thread_id ␟ seq ␟ at_µs ␟ actor_kind ␟ actor_user ␟ kind ␟ payload_text)
```

**After this slice (migration 34).**

- **A digest column.** `thread_events.payload_sha256`: SHA-256 of the
  payload's jsonb text. A `BEFORE INSERT` trigger sets it, ignoring any
  value a client sends. It sorts before the chain trigger.
- **The link hashes the digest:**

  ```text
  hash = sha256(prev || thread_id ␟ seq ␟ at_µs ␟ actor_kind ␟ actor_user ␟ kind ␟ hex(payload_sha256))
  ```

- **History is re-chained once,** in `(thread_id, seq)` order.
  - **Why it can't be avoided.** The old hashes cover the plaintext, so no
    old link survives a redaction of its payload.
  - **Nothing is lost.** Each event keeps its old hash in `v1_hash`. One
    audit event (`integrity.rechain`) records how many threads and events
    were re-chained, and the digest of all old heads.
  - **Old checkpoints still verify.** An `integrity.checkpoint` row written
    before the re-chain is checked against `v1_hash`; a later one against
    `hash`.
- **Redaction records.** `thread_event_redactions` is append-only, one row
  per redaction of one event. It holds:
  - `thread_id`, `seq`;
  - `from_sha256`, `to_sha256`;
  - `profile_id`, `run_id`;
  - a count per rule;
  - `at`.
- **The only way to change a payload:**
  `redact_thread_event(thread, seq, expected_sha256, payload, profile, run,
  counts)`.
  - It is `SECURITY DEFINER`, owned by the table owner. The runtime role
    gets EXECUTE on it, and still has no UPDATE on `thread_events`.
  - **Under the row lock, it:**
    - refuses unless the current payload's digest equals `expected_sha256`
      (a concurrent change or a stale scan);
    - replaces only `payload`. The append-only trigger allows that one
      change while the function's transaction-local flag is set, and
      refuses any other column;
    - writes the redaction row and an audit event (`redaction.applied`,
      with both digests, the profile, the run and the counts).
  - `payload_sha256`, `hash` and `prev_hash` never change.
- **The verifier** (`integrity::verify`, `hearth-control audit verify`):
  - recomputes each link from `payload_sha256`;
  - checks the stored payload. With no redaction row it must hash to
    `payload_sha256`; with redaction rows, to the latest row's `to_sha256`,
    and each row's `from_sha256` must be the previous row's `to_sha256` (the
    first one's must be `payload_sha256`);
  - fails closed on any mismatch.

**What this proves after a redaction.**

- No event was inserted, removed or reordered: the chain still holds end to
  end.
- Every changed payload was changed by a recorded redaction. Its record is
  in the audit chain, which has its own anchor in each backup manifest.

## Rules and profiles (slice 2)

All files are under `crates/hearth-control/redaction-rules/` and built into
the binary.

- **Vendored rules.** `vendor/gitleaks/gitleaks.toml` (gitleaks v8.30.1,
  commit `83d9cd68…`, 222 rules), its `LICENSE` (MIT) and `MANIFEST.toml`
  (release, commit, source URL, bytes and SHA-256 of each file).
  - **Fetched with the owner's approval on 2026-10-21,** by commit rather
    than by tag.
  - **Checked.** `hearth-control` refuses a `gitleaks.toml` whose size or
    digest is not the manifest's.
- **Hearth rules.** `hearth.toml`, in gitleaks' format.
  - **Already covered by gitleaks:** gateway grants are JWTs (`jwt`) and
    agent keys are OpenSSH private keys (`private-key`).
  - **Two Hearth rules for the rest:** bare random tokens, recognizable only
    by where they appear: a `hearth_session=` cookie and an
    `Authorization: Bearer` header.
- **The default profile.** `default-profile.toml` names its 38 rules one by
  one. It picks token formats a scan can tell apart from prose, and leaves
  out `generic-api-key` and other rules that rely on context only.
- **The rule set** is generated at `migrate` (`db::migrate`, then
  `redaction::rules::install`) from both files.
  - **Its rows.** `redaction_rule_sets` holds the revision, generator,
    sources and global allowlist; `redaction_rules` holds each rule's spec,
    and why it cannot apply when it cannot. Both are append-only.
  - **Who writes them.** The serving role cannot write either table; the
    table owner writes them at `migrate`.
  - **The revision.** SHA-256 over the generator version and both files'
    digests, so the same files always give the same rule set.
- **Rules that cannot apply to stored text** are stored as unsupported, with
  the reason, and can never be enabled:
  - rules that match file paths only (`pkcs12-file`);
  - rules scoped to file paths (four, such as `kubernetes-secret-yaml`);
  - any regex that Rust's `regex` engine rejects (upstream uses Go's RE2;
    none in v8.30.1).
- **Allowlist entries that check paths or commits** never clear a finding.
  A global allowlist regex this engine cannot compile is dropped. Both
  choices can only redact more, never less.
- **Matching follows gitleaks:**
  - keywords pre-filter;
  - the secret is `secretGroup`, else the first non-empty group, else the
    whole match;
  - a secret at or below the rule's entropy floor is not a finding;
  - allowlists use `condition` (AND or OR) and `regexTarget` (secret, match
    or line), plus stopwords;
  - overlapping findings: the earliest start wins, then the longest, then
    the rule id.
- **`redaction_profiles`.** Created as a draft, then only draft, published,
  retired, enforced by triggers. Each holds:
  - the rule set revision;
  - the enabled rule ids, each once, each existing and applicable, checked
    by a trigger as well as in Rust;
  - the digest of the revision, the global allowlist and every enabled
    rule, as stored. `profiles::load` recomputes the digest from the stored
    rows and refuses a profile whose rules changed.
  - **Who.** Only an instance admin or the local admin may create, publish
    or retire one, because a run rewrites history across every team. Each
    step is audited. Publishing will enqueue a run (slice 4).

## Scanning (slice 3)

- **Text leaves.** A scanner walks every string leaf of a JSON value, and
  every listed text column. For each one it:
  - applies the profile's rules, using keywords to choose candidates first,
    then each rule's regex, secret group, entropy floor and allowlists;
  - replaces each finding with `[REDACTED:<rule-id>]`. The same input and
    the same profile always give the same output.
- **Receipts.** `redaction_receipts` holds one row per content item: the
  table, its key, the profile and the digest after the scan. An unchanged
  item, already scanned by this profile, is skipped without rescanning.
- **The memory log stays consistent with the journal.**
  - **Why it matters.** OptChat's memory log is rebuilt from the journal and
    checked against it (`memory_check`), so both must be redacted with the
    same profile, in the same run.
  - **One exception.** A secret cut off at a memory-entry cap no longer
    matches its rule. It is reported as `partial_unmatched` in the run's
    counts, not silently left.

## Runs, shards and workers (slice 4)

- **`redaction_runs`** and **`redaction_shards`** are typed state machines:

  | From | To |
  |---|---|
  | `queued` | `running`, `cancelling` |
  | `running` | `paused`, `cancelling`, `completed`, `failed` |
  | `paused` | `running`, `cancelling` |
  | `cancelling` | `cancelled` |

  Each move is a guarded `UPDATE ... WHERE state = <from>`, and each one is
  written to the audit log.
- **Shards** are generated once per run from an immutable high-water mark:
  the journal's position across all threads when the run starts, cut into
  ranges of uuid and time. Rows written after the mark are left to the
  **catch-up pass**.
- **Workers** are tasks in each control plane, leased through Postgres
  like routines. Each one:
  - claims a bounded batch (`FOR UPDATE SKIP LOCKED`);
  - scans outside any transaction;
  - writes each changed item in its own short transaction, through
    `redact_thread_event` (journal) or a guarded `UPDATE` (other tables);
  - checks the profile and generation fences: a retired profile or a
    replaced run stops the batch;
  - is safe to retry, because receipts and digest checks make a second
    pass write nothing.
- **Typed configuration** (`[redaction]` in `control.toml`): worker
  concurrency, shard width, batch size, the database connections it may
  use, the sweep interval.
- **A reducer** records progress counts and finishes the run. It then
  schedules one catch-up pass over rows written during the run.
- **Automatic runs.** Publishing a profile enqueues a run. A periodic sweep
  handles threads that were deferred because their machine was active, and
  picks up missed work: shards whose lease expired.

## Admin API and console (slice 5)

- **The API** is for owners and admins:
  - list and create profiles;
  - publish and retire them;
  - list runs and their shards, with progress;
  - pause, resume and cancel a run.
- **The console** has a Redaction page with the same functions. A run's
  page shows counts per rule and the deferred threads. It also shows the
  "not reached" note: backups and the WAL horizon.

## Coverage

Inventory of 2026-10-21, migrations 0001–0033. One secret is usually
copied into several of these places, and a run scans them all for a thread
together.

**Guards:**

- **AO:** append-only (`threads_append_only` or its equivalent);
- **AO+H:** append-only and hash-chained;
- **FWD:** a state that only moves forward;
- **SET:** written once;
- **ID:** the row's identity is frozen;
- **none:** no trigger.

| Store | Text | Guard today | How it is redacted |
|---|---|---|---|
| `thread_events.payload` | User and assistant messages, tool arguments and results, verify commands and output, `changes.snapshot` diffs, todo text, turn errors, provider events | AO+H | `redact_thread_event` (slice 1) |
| `thread_memory_log.text`, `thread_memory_nodes.text` | Memory entries and summaries | AO; summaries also digested (0032) | A function like `redact_thread_event`, recording both digests. `memory_check` and summary provenance must accept a recorded redaction. |
| `thread_memory_view.parts` | Folded memory cache | none | Rebuilt from the redacted log, not edited |
| `thread_tool_calls.arguments` | Tool arguments (commands, file bodies) | FWD, arguments frozen | A guarded function that may change only `arguments`, with a redaction record |
| `thread_provider_state.items` | Provider reasoning items | none | Guarded `UPDATE` plus a redaction record |
| `threads.title`, `verify`, `preamble` | Titles, verify commands, teammate briefs | none | Guarded `UPDATE` plus a redaction record |
| `model_calls.error` | Provider errors | SET | A function that may change only `error` |
| `papercut_occurrences.detail`, `papercuts.summary`, `resolution_note` | Friction quoting tool arguments | AO, none | Function, or guarded `UPDATE` |
| `notifications.title`, `body` | Bodies quoting tool arguments | none | Guarded `UPDATE` |
| `machine_tasks.*`, `task_events.detail` | Task text | ID, AO | Function for the AO table |
| `routines.*`, `routine_firings.detail` | Scheduled prompts and commands | ID, SET | Function |
| `teammates.brief`, `verify`; `teammate_asks.message`, `title`, `detail` | Briefs and asks | ID, FWD | Function |
| `provider_runtime_observations.payload`, `provider_native_permissions.request_payload` | Provider text and requests | AO | Function |
| `durable_refs.label`, `path` | Labels and paths | none | Guarded `UPDATE` |

**Not scanned:**

- **`audit_events.detail`.** It holds ids, host errors and revocation
  reasons. Its chain is global and anchored off the host; redacting it
  would need the same change to digests on the audit chain. That is a
  later decision, not part of these slices.
- **Names** (`teams`, `machines`, `users.display_name`) and **attachment
  bytes**.

Every table outside `thread_events` gets a redaction record, as
`thread_event_redactions` does, so no text changes without a trace. Today
the tables guarded by "none" can change without one.

## Slices

| # | Slice | Done when |
|---|---|---|
| 1 | Chain over digests; `redact_thread_event`; verifier; re-chain migration | Fresh and upgraded databases verify. A redaction verifies, and a tampered redacted payload fails verification. The runtime role cannot UPDATE a payload. A stale expected digest is refused. Old checkpoints verify. Red proofs for each. |
| 2 | Vendored rules, Hearth rules, rule database, profiles | Manifest checked. Generation is deterministic. Unsupported rules are recorded. A profile is immutable once published. Red proofs. |
| 3 | Scanner and receipts; coverage of every listed store; memory log consistency | Known fixtures redact to the exact markers. A second pass writes nothing. `memory_check` still passes after a run. |
| 4 | Runs, shards, workers, reducer, catch-up, deferral, sweeps, configuration | A crash at each step is recovered without a duplicate write. Fences hold. Active machines are deferred and swept later. |
| 5 | Admin API and console page | Role checks. The UI is tested at desktop and phone widths. |

**Needs the owner:** download approval for the gitleaks ruleset (slice 2),
with source and size stated first.
