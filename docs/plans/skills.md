# Skills, and the review that drafts them

**Status:** plan, 2026-10-21. Not built. It waits on the [eval
harness](eval-harness.md): a skill is published only with a passing verdict,
so until the harness can give one, a skill could not be published at all.

**Why.**
- **What Hermes does.** It keeps procedures that worked as skills: a name
  and a one-line description always in context, and the body loaded only
  when it is needed. A background review looks at finished sessions and
  drafts or patches skills.
- **Hearth's equivalents today.**
  - **Notes** hold short facts ([notes](notes.md)).
  - **`thread_search`** finds what happened.

  Neither holds "how we do this kind of task".
- **What this plan adds.** Skills hold that procedure. Publishing one is
  gated, because a skill changes what every thread of a team does.

## A skill

- **The format.** Agent Skills' (`SKILL.md`): front matter with `name` and
  `description`, then a Markdown body.
  - **The spec's limits:** a name of at most 64 characters (lower case,
    digits, hyphens), and a description of at most 1,024. Recheck them when
    this is built.
  - **Hearth's own, tighter caps:** a description of at most 200 characters,
    saying when to use the skill, so the index stays short; and a body of
    at most 20,000 characters.
  - **Import and export** use this format, so skills move between Hearth,
    Claude Code and Hermes.
  - **No scripts or bundled files.** A skill that ran code would be a tool,
    with a tool's review.
- **Owned by a team, and versioned.** A version is never changed once
  published; a change is a new version.
- **Lifecycle:** `draft`, then `published`, then `retired`.
  - **One live version.** At most one version per name is published.
    Publishing a version retires the one before it in the same
    transaction.
  - **A trigger enforces these moves,** as for redaction profiles.
- **Publishing needs evidence.** It needs a passing `improve` verdict
  (`eval_runs`) whose candidate configuration includes this version, and
  the trigger refuses it otherwise. A team admin or owner publishes.

## How a thread uses skills

- **The index.** At creation, a thread gets the team's published skills as
  an index, one line each: `name: description`. It goes into the frozen
  block that holds its notes (`thread_notes`), so the prompt prefix stays
  fixed. The index is capped at 3,000 characters, in name order. A team
  with more skills than fit needs to retire some; the console says so.
- **The `skill` tool.**
  - It takes a skill's name and returns the body of the version the thread's
    index named.
  - Its class is `Inside`, with `changes: false` and `Replay::Safe`, since
    it only reads.
  - What it returns is journaled like any tool result, so the thread's
    record shows which procedure it followed.
- **The record.** The profile digest covers the index, and
  `thread_skills` records which versions a thread saw.

## The review that drafts skills

- **Opt-in per team.** Off by default. A team admin sets a daily token
  budget, which its calls draw from.
- **When it runs.** When a thread ends with its `verify` passed, or, for a
  long thread, after every 10 turns. Short threads (under a configured
  number of tool calls) are skipped.
- **What it reads.**
  - the thread's journal as stored, redacted where a run redacted it;
  - the team's skill index;
  - the thread's notes block.
- **What it may do.** A model call (`purpose = 'review'` on `model_calls`)
  returns one of:
  - nothing;
  - a new draft skill;
  - a draft patch: a new draft version of an existing skill, with a diff.
- **Provenance.** Each draft records the thread and seqs it came from, the
  model call and its prompt digest.
- **It never publishes.** Drafts go to the team's admins in the inbox.
  Publishing still needs the eval verdict and a person.
- **The prompt itself is under the gate.** The reviewer's prompt is part of
  the profile digest's configuration, so changing it goes through the eval
  gate like any prompt.

## Storage (one migration, after the eval harness's)

- **`skills`:**
  - team, name, version, description, body, state;
  - created_by (a person, or the review), source thread;
  - eval_run (required to publish);
  - published_at, retired_at.
  - **Uniqueness:** one version number per team and name, and one
    published version per team and name.
- **`thread_skills`:** thread and skill version. Written once, at the
  thread's creation.
- **`skill_reviews`:** thread, model call, outcome (`none`, `draft` or
  `patch`), the draft it wrote, and when.
- **Redaction.** Bodies, descriptions and drafts are text people and models
  wrote about threads, so they join `redaction_stores`.
  - **A published body's digest.** It is part of eval verdicts, so a
    redaction of a published skill retires it and makes a new draft. A
    published version's text does not change in place.

## API and console

- **The API.**
  - `GET /api/v1/teams/{team}/skills` lists every version, and `POST`
    creates a draft. Importing a `SKILL.md` is a draft too.
  - `POST .../skills/{id}/publish|retire` moves a version, and
    `GET .../skills/{id}/export` gives its `SKILL.md`.
  - `PUT /api/v1/teams/{team}/skill-review` turns the review on or off and
    sets its budget.
- **In the console:** a Skills page per team, with drafts and their source
  threads, a diff of a patch against the published version, the verdict a
  version was published on, and the review's settings and spend.

## Tests and red proofs

- **Publishing.**
  - Publishing without a passing verdict is refused. Red proof: drop the
    trigger's check.
  - Publishing a version retires the one before. Red proof: two versions
    published.
- **The index.**
  - It holds the published versions only and stays under its cap. Red
    proof: list drafts too.
  - The index is frozen when a thread starts. Red proof: build it per call.
- **The `skill` tool** returns the version the index named, not a newer
  one published since. Red proof: return the latest version.
- **The review** never publishes, stays within its budget, and is off
  unless turned on. Each is tested with the scripted model, and each guard
  has a red proof.
- **Redaction** of a published skill retires it and leaves a draft.
- **Import and export** round-trip a `SKILL.md`.

## Phases

1. **(Needs the eval harness through its phase 2.)** Storage, the
   lifecycle and its trigger, the API and console. Skills are written by
   people.
2. **The index and the `skill` tool.**
3. **The review,** behind its team setting and budget.
4. **Import and export.**

## Open

- **Which cases judge a skill.** A suite tests what its cases cover. A
  skill for a task no case covers cannot pass `improve`, so each skill
  needs cases for its task first. Whether the review should also draft
  those cases, for a person to check, is open.
- **A team-wide gain is hard to see.** A skill helps one kind of task, and
  the same gate also checks that it hurts no other.
