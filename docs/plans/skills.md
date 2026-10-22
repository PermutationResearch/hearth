# Skills, and the review that drafts them

**Status:** plan, 2026-10-21. Phases 1 and 2 built 2026-10-22
([as built](#as-built-phases-1-and-2-2026-10-22)); the review (phase 3) and
import and export (phase 4) are not.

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

## Phase 1–2 decisions (2026-10-22)

Settled before building, with the eval harness's owner where they touch it.

- **Migration 46** creates `skills` and `thread_skills`. `skill_reviews` waits
  for phase 3.
  - A version's name, description and body never change, as a note's text
    does not. A version only moves draft → published → retired, or draft →
    retired. A trigger holds both rules.
  - **Redaction.** `skills` joins `redaction_stores`. A redaction of a
    published version retires it in the same statement. A person drafts the
    replacement: a draft the trigger wrote would have no author.
- **Who.** Any member of the team may write a draft. Publishing and retiring
  need a team admin (`skill.manage`), as team notes do.
- **The gate.** A version publishes only with a passing `improve` run whose
  candidate is `{"skill": {"name", "description", "body"}}`, found the way
  `team_note_check` finds a `hold` run. A team with no suite holding cases
  cannot publish a skill: unlike a note, a skill is never unevaluated,
  because it changes how threads do a whole kind of task.
- **The configuration.** `eval::Configuration` gains `skill`, beside
  `team_note`. `configuration_digest_with` folds it in only when present, so
  every digest without one, `CONFIGURATION` included, is unchanged.
- **The candidate arm.** A case's frozen block gains the candidate skill's
  index line, and the arm offers the `skill` tool.
- **Load, then grade, in any arm.** An arm whose request offers `skill` and
  whose reply loads a name from that arm's own index gets the body back, and
  its next reply is graded. Today only the candidate has an index. Once a
  team publishes skills, journaled threads hold one too, so rebuilt baseline
  and replica requests offer the tool as well; a candidate-only rule would
  then fail the baseline for loading its own skill. The rule:
  - **The body** comes from the candidate's configuration, or from the
    thread's `thread_skills` for the other arms.
  - **It runs once per case and arm.** An unknown name, or a second load, is
    graded as it stands. A load is a reply whose only call is `skill`: a
    reply that calls `skill` beside another tool is also graded as it
    stands, and no body is given.
  - **It is the shipped tool.** The tool result comes from the `skill` tool's
    own function, not a copy. A test checks that the second request equals
    the first, plus the assistant's call, plus that output, byte for byte.
  - **Budget.** A run's budget is checked before its first call only, so the
    estimate counts the possible second call: the first request, the call,
    the body and a reply allowance. The second request also sends back the
    loading reply's text and reasoning, so that reply's allowance is counted
    again. A name with no body counts too: the runner answers it with an
    error and still makes the call. The bytes/4 estimate already runs about
    14% low.
  - **Storage.** `eval_results` keeps one model call per run, case, arm and
    repeat: the graded, second one. Both calls are on the ledger as `eval`.
    The result is written only after the graded reply, so a resumed run
    makes both calls again.
  - **Errors.** A provider error on the second call follows the first call's
    rule: asked twice, then the run is incomplete. It is never a candidate
    failure.
  - **Results** carry the reason code `skill.loaded:<name>`, never the body.
  - **Red proofs:**
    - the follow-up never made, so the first reply is graded;
    - the follow-up offered to the candidate only, with an index in the
      baseline;
    - a second load allowed;
    - the estimate missing the second call;
    - the estimate missing the loading reply that the second call sends
      back;
    - a name with no body left out of the estimate;
    - the tool result not from the tool's function.
- **Threads without skills do not change.** The index joins the frozen notes
  block only when the team has a published skill, and the `skill` tool is
  offered only to a thread whose block holds an index. A thread with no
  skills sees the same prompt and tools as before.

## As built (phases 1 and 2, 2026-10-22)

- **Storage.** Migration 46: `skills` and `thread_skills`. Triggers keep a
  version's text unchanged and its state moving forward only. Publishing
  needs a passing `improve` run of the same team's suite, whose candidate is
  the digest recorded beside the version. A redaction of a published version
  retires it in the same statement. A unique index holds one published
  version per name. `thread_notes` now takes up to 19,500 characters, so the
  index fits after the notes. The redaction scanner lists `skills`
  (description and body) beside the other stores, with the new
  `thread_notes` limit.
- **Who.** `skill.draft` (any member) and `skill.manage` (team admins and
  owners). The gate asks for `skill.manage` first, so a member is refused
  before any eval lookup.
- **API.** `GET`/`POST /api/v1/teams/{team}/skills`, and `POST
  .../skills/{id}/publish|retire`. Publishing runs `Threads::skill_check`,
  then `Control::publish_skill` in one transaction with its audit row.
- **Threads.** A thread's creation renders the team's published index into
  its frozen block (`skills::render_index`, name order, 3,000 characters)
  and writes `thread_skills`. A subagent takes its parent's block and rows.
  `Threads::specs_for` adds `tools::skill_spec()` only for a block that
  holds an index. The tool's output is `skills::tool_output`, read from
  `thread_skills`, so it is always the version the index named.
- **Evals.** `Configuration.skill` is folded into the digest only when
  present (`CONFIGURATION` unchanged; `tests/eval_configuration.rs` passes).
  The runner's `eval_call` is the old two-attempt call. `loaded_skill`,
  `after_load` and `arm_skill_body` add load-then-grade in every arm, and
  `load_request` counts the follow-up in the estimate.
- **Console.** A Skills page per team: versions by name with their state
  and run, a draft form, Publish and Retire for admins, and the index's use.
- **Evidence.** Hearth-control tests in `tests/skills.rs` (5), the policy
  table, `eval_runs`, `notes_gate` and `eval_configuration`, and the full
  suite plain and as `hearth_app`; Vitest `skills.test.tsx` (4) and the full
  console suite. The red proofs are listed in `tests/mutations/README.md`.
- **Review fixes (2026-10-22).** The Codex session's review found that the
  estimate left out the loading reply that the second request sends back,
  and skipped the second call when no indexed name had a body. Both are
  counted now (`skills::heaviest_load`), each with a test and a replay.
- **Not built.** "A second load allowed" has no replay: the runner makes at
  most one follow-up by construction, so the defect is a new loop, not a
  changed line. The test asserts the call count instead.

## Open

- **Noise near the floor.** A suite's noise floor comes from one-call arms.
  It does not see the extra variance of loading a skill and then acting, so
  a skill's verdict leans optimistic when its gain is near the floor.

- **Which cases judge a skill.** A suite tests what its cases cover. A
  skill for a task no case covers cannot pass `improve`, so each skill
  needs cases for its task first. Whether the review should also draft
  those cases, for a person to check, is open.
- **A team-wide gain is hard to see.** A skill helps one kind of task, and
  the same gate also checks that it hurts no other.
