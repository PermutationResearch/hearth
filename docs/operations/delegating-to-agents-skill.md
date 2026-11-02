# Delegating-to-agents skill: activation path

A skill is database state, not a repo file. The source here is portable
input; a team activates it only through Hearth's draft → eval → publish
path, which the existing eval and owner-approval gates already enforce.

## Source

- `skills/delegating-to-agents/SKILL.md` — the portable Agent Skills source
  (front matter `name` + `description`, then a Markdown body). It is not
  loaded from disk by anything in Hearth today.
- `skills/delegating-to-agents/candidate.json` — the exact eval candidate
  payload `{"skill": {"name", "description", "body"}}`, byte-identical in
  those three fields to the SKILL.md after Hearth's normalization
  (`description.trim()`, `body.trim_end()`). Regenerate it from the
  SKILL.md whenever the text changes; a mismatch fails the gate.

**One extraction convention.** `name` and `description` come from the front
matter. The body is every byte after the closing `---` line, with only
trailing whitespace removed (`body.trim_end()`) — leading whitespace is not
removed, so there is no blank line after `---`. This matches
`skills::check_draft`, which trims the description and the end of the body
and leaves the body's leading bytes as written. `check-candidate.py` enforces
this byte-for-byte against `candidate.json`; run it after any edit.

## How a skill actually activates

The `skills` table (migration 46) is the only authority. The repo file does
nothing on its own. A published version reaches a thread only when, at
thread start, the team's published index is frozen into the thread's notes
block and `thread_skills` names the version; the `skill` tool then returns
its body on request.

The path, end to end, on a running control plane:

1. **Draft** (any team member, `skill.draft`). One of:
   - the console Skills page draft form, or
   - `POST /api/v1/teams/{team}/skills` with
     `{"name","description","body"}` from the SKILL.md.

   A draft is never published by this step.

2. **Eval suite and cases** (a team with no suite holding cases cannot
   publish a skill — a skill is never unevaluated). Cases are rebuilt from
   the team's own recorded threads, so real delegation sessions must exist:

   ```text
   hearth eval suite <team> delegation
   hearth eval add <team> delegation <case.json>
   ```

3. **Improve run** (gates on the candidate beating the baseline/replica
   noise floor, no regressions):

   ```text
   hearth eval run <team> delegation --mode improve --budget <tokens> \
     --candidate skills/delegating-to-agents/candidate.json
   ```

4. **Publish** (team admin or owner, `skill.manage`). The control plane
   runs `Threads::skill_check` to find the passing `improve` run whose
   candidate digest is this version, then publishes on it, retiring the
   previous version of the same name:

   ```text
   POST /api/v1/teams/{team}/skills/{draft-id}/publish
   ```

   Migration 46's `skills_rules` trigger refuses publication unless the run
   is `passed`, `mode = 'improve'`, of the same team, and its candidate is
   this version's digest. A human remains the only publisher.

## Gates preserved

- **Eval gate:** a skill publishes only on a passing `improve` run of the
  team's suite, whose candidate digest matches this version
  (`skills_rules`).
- **Owner approval:** publishing requires a team admin or owner
  (`Action::ManageSkills`); the eval verdict alone does not publish.
- **No bypass added:** this directory adds data, no schema or code path.

## What is operational, what is not

- **Operational today (phases 1–2):** drafting via the console/API, the
  skill index in a thread's notes block, the `skill` tool, the eval gate and
  publication trigger, and owner publish/retire.
- **Not operational without runtime state:** a live control plane with a
  team, a model binding, and a qualification host; an eval suite with cases
  rebuilt from real delegation threads; and a passing `improve` run. None of
  these can be created from this candidate alone.
- **Import/export is not built** (skills plan, phase 4): there is no
  `hearth skill import` command, so the SKILL.md above is not read by any
  code path. Drafting today goes through the console form or the HTTP API,
  and the operator pastes the three fields into the draft. The
  `candidate.json` and the convention above exist so that paste, the eval
  candidate, and the digest all agree.

## Status and next action

As of this candidate, nothing has been drafted, evaluated, or published, and
the live runtime and qualification state is unverified: the reachable Hearth
instance sits at its sign-in page with an expired session, so whether a
team, model binding, qualification host, or recorded delegation thread
already exists has not been confirmed. The owner has been asked to sign in.

Next action, after the owner signs in and the control plane is reachable:
confirm the team and the recorded delegation threads, then (1)
`POST /api/v1/teams/{team}/skills` with the three fields from the SKILL.md,
(2) add an eval suite and cases rebuilt from those sessions, (3) run the
`improve` eval with `candidate.json`, and (4) have a team admin publish the
draft. The gates above apply at every step.
