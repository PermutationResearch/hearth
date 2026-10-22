# Curated notes, always in the prompt

**Status:** plan, 2026-10-21. Phases 1 and 2 built 2026-10-21 ([phase 1](#as-built-phase-1-2026-10-21), [phase 2](#as-built-phase-2-2026-10-21)); phase 3 built 2026-10-22 ([phase 3](#as-built-phase-3-2026-10-22)).

**Why.** Hermes feels as if it learns from corrections because of two small
files it keeps in every session's prompt. One holds notes about the work, the
other notes about the person. The agent writes them, hard caps keep them
short, and a write shows up in the next session, not the current one. Hearth
has the pieces around this:
- memory inside one thread (OptChat);
- search across threads (`thread_search`);
- a teammate's preamble.

It has nothing a thread starts with that people curated for every thread.
This is that tier.

**What it is not.**
- **Not memory.** A note is a short statement a person accepted, not a log.
- **Not a skill.** A skill is a procedure, loaded when needed
  ([skills](skills.md)).

## Two kinds of notes

| Kind | About | Who sees it | Who accepts it | Cap |
|---|---|---|---|---|
| Team notes | How this team works: commands, conventions, where things live, mistakes not to repeat | every thread of the team | a team admin or owner | 2,200 characters |
| Person notes | How one person likes to work: what they correct, what they prefer | only threads that person starts | that person | 1,375 characters |

- **Entries.** A note is a list of short entries, each at most 300
  characters. The cap is on all of one kind's entries together. To add past
  the cap, an entry must be replaced or removed, which keeps the list
  curated rather than appended to forever.
- **Where the caps come from.** They are Hermes' defaults. A larger cap
  costs every request in a team, so changing one is a configuration change
  with an eval (below), not a per-team setting.

## How a note gets in

- **A person writes one.**
  - **Their own person notes:** in the console or the API. These take
    effect at once.
  - **Team notes:** a team admin writes them directly.
- **An agent proposes one.**
  - **The tool.** The `note` tool (class `Inside`, `changes: false`,
    `machine: false`, `Replay::Never`, since it writes a proposal) takes
    `op` (`add`, `replace` or `remove`), `kind` (`team` or `person`), the
    entry's text, and for `replace` or `remove` the entry's id.
  - **When to use it.** Its description says to use it when a person
    corrects the agent, or when the agent learns a lasting fact about the
    team's setup. It is not for anything about the task at hand.
  - **What happens.** A proposal is a row, never part of a prompt, and a
    notification goes to the people who may accept it.
  - **Provenance.** A proposal records the thread and the journal seq that
    prompted it, so the person deciding sees why it was proposed.
- **Accepting.** The person accepts, edits then accepts, or declines.
  Acceptance is refused when it would break the cap; the person then
  removes or shortens an entry first. Each change is audited.
- **Never automatic.** No path makes an agent's proposal part of a prompt
  without a person accepting it. A note reaches every thread of a team, so
  a note written by a manipulated agent (from text it read in a file or a
  tool result) would persist; a person's acceptance is the guard.

## How a thread sees notes

- **Frozen at the start.** When a thread is created, the accepted team
  notes and the starter's person notes are rendered into one block. The
  block goes into `thread_notes` (thread id, text, SHA-256) and is
  inserted into the system prompt between the system text and the view
  doc, where a teammate's preamble goes:

  ```text
  Notes your team keeps (people accepted them; they may be out of date):
  - ...
  Notes about how <person> likes to work:
  - ...
  ```

- **For the next thread, not this one.** A note accepted while a thread
  runs reaches the next thread. Each thread's prompt prefix stays the
  same for its whole life, so provider prompt caches keep hitting. It is
  also what Hermes does.
- **On the record.**
  - **The digest.** `profile_digest` covers the block, and the
    `thread.created` event records its digest, not its text.
  - **Evals.** The [eval harness](eval-harness.md) rebuilds a case's prompt
    from `thread_notes`.
- **Who gets which notes.**
  - **Teammates and routines** start threads as a person, and get that
    person's notes and their team's.
  - **A successor** takes a fresh block when it is created.
  - **Child threads** (sub-agents) take their parent's block, so one task
    sees one set of notes.

## The eval gate

- **What the harness can show.** A note is about a team and its people, so
  a suite cannot show it helps, only that it breaks nothing.
- **When the team has an eval suite:** accepting a team note needs a `hold`
  verdict for the configuration with the note ([eval
  harness](eval-harness.md), "The gate").
- **Without a suite:** the note is accepted and shown as unevaluated.
- **Person notes** need no verdict: they reach one person's threads, and
  that person accepted them.

## Storage (one migration)

- **`notes`:** id, team, kind, person (for person notes), entry text,
  created_by, accepted_by, accepted_at, removed_at. Active entries are
  those not removed.
  - **Edits are new rows.** An edit removes the old entry and adds the new
    one, so what a thread saw can always be found again from its
    `thread_notes` digest.
  - **The cap.** A trigger refuses an insert that would put a kind's
    active entries over its cap.
- **`note_proposals`:** id, team, kind, person, op, the target entry, text,
  thread and seq, proposed_at, state (`proposed`, `accepted`, `declined`),
  decided_by, decided_at. A state moves only forward.
- **`thread_notes`:** thread id, text, SHA-256. Written once, at the
  thread's creation; append-only.
- **Redaction.** All three hold text people or agents wrote, so the
  migration adds them to `redaction_stores` (`redact_stored`, with their
  guards' `WHEN` exceptions). `thread_notes` is scanned with its thread.

## API and console

- `GET /api/v1/teams/{team}/notes` lists the team's notes and the
  proposals the caller may decide. `POST` adds an entry, `DELETE .../{id}`
  removes one, and `POST .../proposals/{id}/accept|decline` decides.
- `GET /api/v1/me/notes` lists the caller's person notes and proposals,
  with the same writes.
- **In the console:**
  - a Notes page per team, with team notes and the proposals queue for
    admins;
  - Account → Notes for one's own;
  - proposals also arrive in the inbox.
- **Each list shows its characters used of the cap.**

## Tests and red proofs

- **Caps.** The cap refuses the entry that would break it, at the
  database. Red proof: drop the trigger.
- **Acceptance.**
  - Only a team admin accepts team notes, and only the person accepts
    their own. Red proof: let any member accept.
  - A proposal is never in a prompt until accepted. Red proof: render
    proposals too.
- **Freezing.** A note accepted while a thread runs is not in that thread's
  prompt, and is in the next one's. Red proof: render notes per call
  instead of at creation.
- **Scope.** One person's notes never appear in another person's threads.
  Red proof: render notes by team only.
- **Digest.** The profile digest changes when the block does. Red proof:
  leave the block out of the digest.
- **Redaction.** A scan replaces a secret in an entry, a proposal and a
  thread's block, and memory still matches.

## Phases

1. **Storage, the cap, the block, the API and the console.** People curate
   their own notes. Built 2026-10-21 (below).
2. **The `note` tool and proposals,** with inbox notifications. Built
   2026-10-21 (below).
3. **The `hold` gate,** once the eval harness has verdicts (its phase 2).
   Built 2026-10-22 (below).

## As built (phase 1, 2026-10-21)

Evidence: [notes-2026-10-21](../verification/notes-2026-10-21/README.md).

- **Storage, [migration 41](../../crates/hearth-control/migrations/0041_notes.sql).**
  - **`notes`.** One row per entry: kind, team or person, text, who added
    it and when, who removed it and when.
    - Removing an entry is the only change it allows, and only once. Rows
      are never deleted.
    - An entry is one line of 1–300 characters with no control
      characters, so it cannot pass itself off as a header of the block.
  - **The cap.** A trigger takes a per-owner advisory lock and refuses an
    insert past the cap. Two entries added at once cannot both slip in.
  - **`thread_notes`.** It holds the thread id and the block's text, with
    no SHA-256 column. The digest is in the thread's `thread.created`
    event (`notes_sha256`), which never holds the text.
  - **Not built yet:** `accepted_by` and `note_proposals`. Phase 1 has no
    proposals: people write their own notes, and team admins write the
    team's.
- **The block.**
  - The person's header does not name them ("the person you act for"), so
    the prefix does not change when their name does.
  - It goes before a teammate's preamble: team notes are shared by every
    thread of the team, so more of the prefix is common.
  - A subagent copies its parent's row. Every other thread, a successor
    included, gets the notes as they are when it starts.
  - The block is not served with the thread (`#[serde(skip)]`).
- **Authorization.**
  - Team notes: members read them; team admins and owners add and remove
    them (`Action::ManageNotes`, audited as `team.notes`).
  - Person notes: only their owner reads or writes them, audited as
    `notes.person`.
  - The audit records the entry's id and length, never its text.
- **API.** `GET`/`POST /api/v1/teams/{team}/notes`,
  `DELETE /api/v1/teams/{team}/notes/{id}`, and the same under
  `/api/v1/me/notes`. A write past the cap is a 409 that says to remove
  an entry first.
- **Console.** Notes in the team navigation and Your notes under Account.
  Each list shows its characters used of the cap, and only those who may
  write see the add and remove controls.
- **Redaction.** Both tables are in `redaction_stores` and
  `redaction::stores::STORES`. `thread_notes` is scanned with its thread.

## As built (phase 2, 2026-10-21)

Evidence: [note-proposals-2026-10-21](../verification/note-proposals-2026-10-21/README.md).

- **The `note` tool.** Class `Inside`, `changes: false`, `machine: false`,
  `Replay::Never`. Its arguments:
  - `op`: `add`, `replace` or `remove`;
  - `kind`: `team` or `person`;
  - `text` for an add or a replace;
  - `entry` for a replace or a remove: the entry's text exactly as the
    thread's notes show it.

  The block lists entries without ids, so an id would mean changing every
  thread's prompt. An entry that is no longer active, or that two entries
  match, is handled at proposal time: none matching is refused, and the
  oldest of two equal entries is taken.
- **Bounds.** A thread makes at most 5 proposals. After that, the tool says
  a person decides those first, so a manipulated agent cannot fill an inbox.
- **Storage, [migration 44](../../crates/hearth-control/migrations/0044_note_proposals.sql).**
  - **`note_proposals`.** It holds:
    - the kind and team (and the person, for a person's notes);
    - the op, the target entry and the proposed text;
    - provenance: the thread, the call, and the reply's seq;
    - the state, who decided it and when, and the entry acceptance added.
  - **A trigger decides a proposal once.** It allows proposed to accepted
    or declined, and nothing else changes; a redaction may still replace
    the text. No delete.
  - **Inbox.** Two notification kinds, `team_note_proposal` and
    `person_note_proposal`.
  - **Redaction.** The table joins `redaction_stores` and is scanned with
    its thread.
- **Who hears of it, and who decides.**
  - **A team proposal** goes to the team's admins and owners, and only
    they accept or decline it (`ManageNotes`). A member's listing shows no
    proposals.
  - **A person proposal** goes to the thread's starter, and only they
    decide it. Anyone else gets 404.
  - **One unread notification per person, thread and kind,** refreshed by
    later proposals.
- **Accepting.**
  - **The change.** Accepting makes the change through the same writes as
    a person's own: the target is removed first, then the new entry is
    added, so the cap applies after the removal.
  - **Over the cap,** accepting is a 409, and the proposal stays waiting.
  - **A target removed since** is a 409; the proposal can still be
    declined.
  - **Editing.** The person may edit the text before accepting.
  - **The audit** records the proposal and the entry it added, never the
    text.
- **API.** `POST /api/v1/teams/{team}/notes/proposals/{id}/accept|decline`
  and `/api/v1/me/notes/proposals/{id}/accept|decline`, the first with an
  optional `{"text"}`. The notes listings carry `proposals`.
- **Console.**
  - **The Notes pages** have a "Proposed by agents" section with Accept,
    Edit and Decline.
  - **Each proposal** links to the thread it came from, and is marked when
    its entry was removed since.
  - **The inbox** labels the two kinds and links to the page where each is
    decided.

## As built (phase 3, 2026-10-22)

Evidence: [eval-phase3-2026-10-22](../verification/eval-phase3-2026-10-22/README.md),
with the eval harness's phase 3.

- **The gate.** Adding a team note, or accepting an agent's proposal of
  one, checks the team's suites that have cases:
  - with none, the note is stored as unevaluated;
  - with some, it needs a passing `hold` run, of one of them, whose
    candidate is `{"team_note": <that text>}` and whose verdict still
    holds.

  Removal is not gated. An edited proposal is gated on its new text.
- **Storage, [migration 45](../../crates/hearth-control/migrations/0045_notes_eval.sql).**
  `notes.evaluated` and `notes.eval_run`, for team notes only, frozen like
  the rest of the row.
- **Only the gate makes a check, and only for its own text.** `notes::add`
  refuses a team entry without one.
- **Console.** The Notes page marks team notes "Not evaluated" or "Eval
  held".

## Open

- **Kinds.** Whether machine notes (a machine's quirks) are worth a third
  kind, or belong in team notes.
- **Notes that go stale.** Notes that mention paths or commands can go out
  of date. A later check could list entries naming files that no longer
  exist; nothing here does.
