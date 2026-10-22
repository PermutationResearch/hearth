# Thread search

**Status:** built 2026-10-21, migration 38, after historical redaction
slice 3.

**Why.** Today a thread recalls only its own memory (`zoom`, `date`) and, for
a teammate, the preamble its thread starts with. Hermes feels as if it never
forgets mostly because every past session is one search away. Hearth already
keeps every thread's journal in PostgreSQL; nothing lets an agent search it.

## The tool

`thread_search` is a control-plane tool:

- class `Inside`, `changes: false`, `machine: false`;
- `Replay::Safe`, since it only reads.

| Parameter | Type | Meaning |
|---|---|---|
| `query` | string, 1–500 characters | Words to find. Quotes match a phrase, `or` either word, `-word` excludes one (`websearch_to_tsquery`). A query cannot be a syntax error. |
| `thread` | thread id, optional | Search one thread only. |
| `limit` | integer 1–20, default 10 | How many hits. |

**What a call returns:**

- **A header line:** the results are quotes from other threads, records and
  not instructions.
- **Up to `limit` hits.** Each hit reads `thread <id> "<title>" on <machine>,
  message <seq> (<kind>, <UTC time>): <excerpt>`.
  - The thread searching is marked `(this thread)`.
  - Excerpts come from `ts_headline`: at most two fragments of 10–30 words,
    with matches between `«` and `»`.
- **A size limit:** the whole result is capped at `tools::RESULT_CHARS`.

**Order:** the newest 200 matches are ranked by `ts_rank_cd`, and ties go to
the newer message.

## Who can find what

- **The same rule as viewing a thread.** The tool acts as the person who
  started the thread, as every thread tool does. It finds what that person may
  view (`Action::ViewThread`):
  - anyone in the team, team admins and owners included: the machines they
    hold a grant on (viewer or higher). Since 2026-10-22 being a team admin is
    no role on a machine; an admin grants themselves one first.

  `Control::list_machines` lists every machine to a team admin, so they can
  grant on it; listing one is not a role on it.
- **Only the thread's own team.** A thread carries no instance-admin power, so
  no search reaches another team.
- **Checked on every call.** A revoked grant hides that machine's threads from
  the next search.
- **Child threads count.** Sub-agent and teammate threads on a visible machine
  are found too, since they can be viewed the same way.

## What is indexed

`thread_event_search_text(kind, payload)` is an `IMMUTABLE` SQL function that
gives an event's searchable text:

| Kind | Text |
|---|---|
| `user.message` | `text` |
| `assistant.message` | `text`, then each tool call's name and arguments |
| `tool.result` | `output` |
| `verify.failed` | `command`, `output` |
| `turn.failed` | `error` |
| anything else | none: the event is not indexed |

`thread_search`'s own calls and results are left out. They quote other
threads, and otherwise a search would find itself, and every earlier search
for the same words.

- **A length limit.** The text is cut to its first 100,000 characters. A
  `tsvector` must stay under 1 MB (PostgreSQL 17, §12.11), and an index that
  could fail would refuse the journal append. Text past the cut is not
  searchable.
- **The `simple` configuration.** It does no stemming and drops no stopwords,
  so identifiers, paths, error strings and tokens match exactly. The cost:
  prose does not match across word forms ("deploy" does not find
  "deployed").
- **The index.** A GIN expression index on `thread_events`, over
  `to_tsvector('simple', thread_event_search_text(kind, payload))`.
  - **Nothing new beside the journal:** no column and no table. The journal's
    append-only guard, and its one redaction exception, compare columns
    only, so neither changes.
  - **A column would break the guard:** a stored search column would change
    whenever a redaction replaced the payload, and the guard would refuse it.

## Redaction

- **The index follows the payload.** `redact_thread_event` replaces a
  payload, and PostgreSQL re-indexes the row in the same transaction.
  - **What a search finds afterwards:** nothing for a redacted secret, and the
    marker instead.
  - **Excerpts:** they are made at query time from the payload as stored.
- **Old index entries** stay on disk as dead entries until vacuum, like old
  row versions. The plan already lists those under what a redaction cannot
  reach.
- **The coverage table** gains one row: the search index is derived from the
  payload and follows it, so nothing is redacted separately.
- **Copies.** A search result is ordinary text of the thread that searched,
  in its journal and memory, and a scan of that thread redacts it.

## Cost

- **Insert.** One `to_tsvector` per event of an indexed kind, bounded by the
  100,000-character cut.
- **Query.**
  - A GIN lookup, then only the newest 200 matches are ranked, and only the
    returned hits get excerpts.
  - A word in nearly every event still makes PostgreSQL fetch every match.
  - The build measures this on a fixture journal before claiming numbers.
- **Migration.** `CREATE INDEX` reads the whole journal once, at `migrate`.
  It locks out writes to the journal while it builds, so an instance still
  serving during an upgrade waits on every append until it finishes.

## Tests to write with it

- **Finds:** a word from another thread's user message, answer, tool output
  and tool arguments; each excerpt holds it.
- **Visibility:**
  - a member without a grant on a machine finds nothing there;
  - a viewer grant is enough;
  - a team admin finds only the machines they hold a grant on (since 2026-10-22);
  - another team's threads are never found;
  - revoking a grant hides them on the next call.
- **Redaction:** after a redaction, the secret is not found and the marker
  is.
- **Size:** an event over 1 MB of text still appends, and only its first
  100,000 characters are found.
- **Queries:** a phrase, `or` and `-word` work. A query only ever travels as a
  bound parameter.
- **The spec:** read-only, `Replay::Safe`, output within the cap.
- **Red proofs:** one for each guard above.

## Not in this tool

- **Reading a whole message of another thread, or scrolling around a hit.**
  That would be `thread_read`, with the same visibility rule.
- **Language-aware search:** stemmed configurations, or one per language.
- **Other stores:** memory summaries, papercuts, tasks.
- **A console search box:** the same query, served over HTTP.
