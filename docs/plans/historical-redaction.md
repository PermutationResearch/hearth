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

Built 2026-10-21: `redaction::{scan, stores}`, `threads::redaction`, migration
37.

- **Text.**
  - A JSON value is scanned leaf by leaf: every string, at any depth, is
    redacted on its own. Object keys, numbers and the value's shape are
    kept.
  - A text column is one leaf. It is cut to its column's limit when a marker
    made it longer, and the report counts each cut.
  - The same text and the same profile always give the same result. Only a
    published profile scans.
- **Stores** (`redaction_stores`, written only by the migration). Each one
  lists its table, key columns, the text columns a redaction may change, and
  the thread a row belongs to. `stores::STORES` says the same in Rust, and a
  test holds the two together.
- **The only way to change a store: `redact_stored(table, key, expected,
  content, profile, run, findings)`.** It is `SECURITY DEFINER` and executable
  by the serving role. Under the row lock, it:
  - refuses any table that is not a store, any key or content naming other
    columns, any change of a column's JSON type, and any profile that is not
    published;
  - returns `busy` while the row's thread runs or waits for an approval, and
    `stale` unless the content still hashes to `expected`;
  - changes only the store's text columns;
  - writes a `redaction_records` row, a `redaction.stored` audit row and the
    receipt. Records and stores are append-only, and the serving role cannot
    insert either.
- **The guards are unchanged.** These are:
  - the append-only triggers;
  - frozen tool arguments;
  - finished model calls;
  - read notifications;
  - closed tasks;
  - removed routines and teammates;
  - settled firings;
  - frozen asks.

  Each guard's UPDATE trigger now has `WHEN (NOT redaction_permits(...))`. That
  is true only for an update made by the table owner while `redact_stored`
  marks that table, changing that store's text columns and nothing else. The
  serving role keeps UPDATE on several of these tables, but setting the marker
  opens nothing for it, because the owner check fails. The append-only guards
  are split into a DELETE trigger and an UPDATE trigger, because `WHEN` cannot
  name `NEW` for DELETE. Both still run `threads_append_only()`, so the grants
  still revoke the serving role's UPDATE and DELETE.
- **Receipts.** `redaction_receipts` holds one row per item and profile: the
  digest of the item's content after the scan. An item that still matches its
  receipt is skipped, so a second pass reads only and writes nothing. Losing a
  receipt costs only a rescan.
- **A thread** (`scan::scan_thread`) is scanned with every thread its memory
  passes through: its first predecessor and every successor below it.
  - **One transaction for journals and memory.** It holds all their locks.
    1. **The journals,** through `redact_thread_event`.
    2. **Memory messages.** Each message that held what the journal implied
       is made again from the redacted journal, so no piece of a secret cut
       off at a memory cap survives. It is then redacted by the profile once
       more: a secret that only the joined or cut text shows. A message that
       did not match the journal is scanned on its own (`memory_unmatched`).
    3. **Summaries** are redacted. A summary whose digest held gets one over
       its redacted sources; one whose digest did not hold keeps it.
  - **Other stores** follow, item by item: each write is its own short
    transaction.
  - **A thread that is running or waiting for an approval** leaves the whole
    chain for later (`busy`). This check is the scanner's own:
    `redact_thread_event` (slice 1) defers only `running`, and a paused
    turn's text is in the journal only. A change made meanwhile gives the
    chain up (`stale`).
- **A store** (`scan::scan_store`) is scanned a page at a time in key order.
  Slice 4 cuts runs into such pages. Memory is refused there: it is scanned
  only with its journal.
- **The memory log stays consistent with the journal.**
  - **Records name their profiles.** Each changed memory message is a recorded
    redaction naming its profile.
  - **What `memory_check` accepts.** A message matches when it holds what the
    journal implies, redacted by each of its records' profiles in turn, so
    what was written can be made again. Memory restore and the successor
    handover accept the same.
  - **Copied messages.** A successor's message copied at the handover keeps
    its predecessor's records.
  - **The plan's `partial_unmatched` is not needed.** Remaking from the
    redacted journal removes the cut-off piece.
  - **What the report shows instead:**
    - `memory_unmatched`: messages that already differed from the journal;
    - `memory_only`: secrets found only in remade memory text. The journal
      keeps those, in a form no rule matches.
- **Reports** hold counts per table and rule, never text:
  - receipts written;
  - cuts;
  - remade summaries;
  - stale chains;
  - busy threads;
  - items the database refused (a uniqueness or length limit).

## Runs, shards and workers (slice 4)

Built 2026-10-21: `redaction::runs`, migration 39. It differs from the
design where noted.

- **`redaction_runs`** is a typed state machine. A trigger allows only these
  moves:

  | From | To |
  |---|---|
  | `queued` | `running`, `cancelling`, `failed` |
  | `running` | `paused`, `cancelling`, `completed`, `failed` |
  | `paused` | `running`, `cancelling` |
  | `cancelling` | `cancelled` |

  `queued` to `failed` is added for a profile retired before its run
  started. A run keeps its profile and who asked; its generation and pass
  never go back; it is never deleted. One run per profile is unfinished at a
  time.
- **Who moves a run.** Pause, resume and cancel are an instance admin's.
  Each is a guarded `UPDATE ... WHERE state = ANY(<from>)` and an audit row,
  and bumps the generation. Starting, settling and finishing are a worker's
  (`Principal::System`), audited too.
- **Passes and marks** (instead of uuid and time ranges cut at a
  high-water mark):
  - **Pass 1.** Its mark is the start. It covers the thread chains whose
    first thread was created by then, `shard_threads` chains to a shard, by
    id.
  - **Pass 2, the catch-up.** It covers the chains written to after that
    mark: events, or threads created since.
  - **Stores.** Each pass reads every store again; receipts skip what is
    unchanged.
- **`redaction_shards`.** A shard holds a cursor, a lease, the generation it
  was claimed in, a failure count and its counts. A finished shard stays
  finished.
- **Workers** (`Runner`) run in every control plane. Each tick:
  - starts the oldest queued run;
  - settles a run: cancels it, fails it when its profile was retired, moves
    it to its catch-up, or finishes it, recording where the WAL stood;
  - or claims a shard and does one batch.
- **Claims.** A worker claims a shard that is queued, whose lease expired,
  or that was claimed in an older generation.
- **A batch** scans outside any transaction; each write is its own
  statement, behind the run's fence. The cursor moves only afterwards. A
  shard with more to do goes back to the queue, so any worker takes its next
  batch: a lease covers one batch, not the shard. A batch cut short is done
  again, and receipts and digests make that write nothing.
- **The fence** (`scan::Fence`):
  - **A store write** is one statement whose CTE takes the run and profile
    rows `FOR SHARE`. It writes nothing unless the run is in an allowed
    state at the claimed generation and the profile is published.
  - **A chain transaction** takes the same lock at its start.
  - **Effect.** A pause, cancel or retire waits for a write in progress and
    stops every later one.
- **Deferral.** A thread running or waiting for an approval (thread state;
  the design said "machine active") is recorded in `redaction_deferred`.
  The run does not wait for it. A sweep scans it once it is idle, while the
  run is running or completed and its profile published.
- **Typed configuration** (`[redaction]` in `control.toml`, checked at
  load):
  - `workers`: 0 to 8, each using one connection of the 16-connection
    serving pool at a time, with one more for the sweep;
  - `shard_threads`, `batch`, `lease_secs`, `poll_secs`, `sweep_secs`;
  - `max_failures`.
- **Automatic runs.** Publishing a profile queues its run in the same
  transaction.
- **Shutdown.** It hands the instance's shards back.
- **Metrics.** `hearth_redaction_runs{state}` and
  `hearth_redaction_threads_waiting`.

## Admin API and console (slice 5)

Built 2026-10-21: `redaction::admin`, `http.rs`, `web/console`.

- **The API** is for instance admins; the local admin uses the Rust
  functions, and there is no CLI command.
  - `GET /api/v1/redaction` returns the rules, profiles and runs.
  - `POST /api/v1/redaction/profiles` creates a profile.
  - `POST .../profiles/{id}/publish|retire`.
  - `POST /api/v1/redaction/runs` runs a published profile again.
  - `GET .../runs/{id}` returns a run with its shards and deferred threads.
  - `POST .../runs/{id}/pause|resume|cancel`.
- **The console** has a Redaction page and a page per run, shown in the nav
  to instance admins only.
  - **Publish, retire and cancel** each ask first.
  - **Rules that match file paths only** are never offered.
  - **A run's page** shows counts per rule and per table, the deferred
    threads and the shards. Its "not reached" note says where the WAL stood
    when the run finished.
  - **Tests.** jsdom tests cover role and request behaviour. A real browser
    (`scripts/smoke-redaction.sh`) checks each page with axe and against
    sideways scrolling, at 1280 px light and 375 px dark.

## Coverage

Inventory of 2026-10-21, migrations 0001–0036, built in slice 3 (migration
37). One secret is usually copied into several of these places, and a run
scans them all for a thread together.

**Guards:**

- **AO:** append-only (`threads_append_only` or its equivalent);
- **AO+H:** append-only and hash-chained;
- **FWD:** a state that only moves forward;
- **SET:** written once;
- **ID:** the row's identity is frozen;
- **CLOSED:** frozen once closed, removed, read or settled;
- **none:** no trigger.

Every store but the journal is redacted only through `redact_stored`, with
a record and an audit row. The guards marked * now let that one function
through (a `WHEN` clause on the guard; see slice 3).

| Store | Text | Guard | How it is redacted |
|---|---|---|---|
| `thread_events.payload` | User and assistant messages, tool arguments and results, verify commands and output, `changes.snapshot` diffs, todo text, turn errors, provider events | AO+H | `redact_thread_event` (slice 1) |
| `thread_events` search index (migration 38, [thread search](thread-search.md)) | The searchable text of messages, answers, tool calls and output | Derived from the payload | Nothing: a redaction re-indexes the event; old index entries go with vacuum |
| `thread_memory_log.text` | Memory entries | AO* | Remade from the redacted journal, then redacted; with its journal |
| `thread_memory_nodes.text`, `digest` | Summaries | AO*; digested (0032) | Redacted; a digest that held is made over the redacted sources |
| `thread_memory_view.parts` | `[level, index]` positions only | none | Nothing: it holds no text |
| `thread_tool_calls.arguments` | Tool arguments (commands, file bodies) | FWD*, arguments frozen | Leaf by leaf |
| `thread_provider_state.items` | Provider reasoning items | none | Leaf by leaf. Rows are cleared when the next run starts, and a busy thread is not scanned, so no reply in flight replays them. |
| `threads.title`, `verify`, `preamble` | Titles, verify commands, teammate briefs | none | Each column |
| `model_calls.error` | Provider errors | SET* | `error` |
| `thread_renders.title`, `html` | Agent pages (rendering is off; old rows are served) | AO* | Each column |
| `papercuts.summary`, `resolution_note`, `fingerprint` | Friction quoting tool arguments | none | The summary and note; the fingerprint, a normalized copy of the summary, is made again from the redacted summary |
| `papercut_occurrences.detail` | The same | AO* | `detail` |
| `notifications.title`, `body` | Titles, answers, tool arguments | CLOSED* (read) | Each column |
| `machine_tasks.title`, `detail`, `note` | Task text | ID, CLOSED* | Each column |
| `task_events.detail` | Ids and enums today | AO* | Leaf by leaf |
| `routines.name`, `message`, `verify`, `paused_reason` | Scheduled prompts and commands | ID, CLOSED* (removed) | Each column |
| `routine_firings.detail` | Firing notes | SET* | `detail` |
| `teammates.name`, `brief`, `verify` | Briefs | ID, CLOSED* (removed) | Each column |
| `teammate_asks.message`, `title`, `detail` | Asks | FWD* | Each column |
| `provider_runtime_observations.payload` | Provider text | AO* | Leaf by leaf |
| `provider_native_permissions.request_payload` | Permission requests | AO* | Leaf by leaf |
| `durable_refs.label`, `path` | Labels and paths | none | Each column |

**Known effects of a redaction:**

- **Uniqueness.** A marker is the same for every secret a rule finds, so two
  rows can collide on a unique key: a routine's name per machine, a papercut's
  fingerprint per team and kind, a live durable ref's path. The database
  refuses the second row, and the report counts it (`refused`).
- **Stale digests.** Some copies keep a digest of what they held:
  `provider_runtime_observations.payload_digest`,
  `provider_native_permissions.request_digest`, `threads.profile_digest` and
  the successor handover's `memory_sha256`. They are left as they are: a
  provider that sends a redacted event again is refused as a changed event,
  and nothing checks the others after they are written.

**Not scanned:**

- **`audit_events.detail`.** It holds ids, host errors and revocation
  reasons. Teammate and routine changes also record `verify` commands in it.
  Its chain is global and anchored off the host; redacting it would need the
  same change to digests on the audit chain. That is a later decision, not
  part of these slices.
- **Host and provider records** that hold reasons and reports rather than
  thread text: `provider_runtime_sessions.interrupted_reason`, permission
  invalidation reasons, gateway grant revocation reasons, cleanup receipts.
- **Names** (`teams`, `machines`, `users.display_name`) and **attachment
  bytes**.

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
