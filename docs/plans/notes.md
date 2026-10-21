# Curated notes, always in the prompt

**Status:** plan, 2026-10-21. Not built.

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
   their own notes. Buildable now.
2. **The `note` tool and proposals,** with inbox notifications.
3. **The `hold` gate,** once the eval harness has verdicts (its phase 2).

## Open

- **Kinds.** Whether machine notes (a machine's quirks) are worth a third
  kind, or belong in team notes.
- **Notes that go stale.** Notes that mention paths or commands can go out
  of date. A later check could list entries naming files that no longer
  exist; nothing here does.
