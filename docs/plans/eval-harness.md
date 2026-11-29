# Trace-replay eval harness

**Status — Implemented components:** phases 1 and 2 built 2026-10-21;
phase 3 and phase 4 notes/skill integration built 2026-10-22 (evidence:
[phase 1](../verification/eval-phase1-2026-10-21/README.md),
[phase 2](../verification/eval-phase2-2026-10-21/README.md),
[phase 3](../verification/eval-phase3-2026-10-22/README.md),
[skills as built](skills.md#as-built-phases-1-and-2-2026-10-22)).
Tool sets, `grade_as`, the tool block's size and the `trim` mode extend it:
[tool sets in evals](eval-tool-sets.md).
**Planned:** optional whole-task outcome cases, skill review and import/export.
These component results are not production or real-provider effectiveness qualification.

**Why.** Prompts, skills and notes change what the model does. Red proofs test
code; they cannot tell whether a
new sentence in the system prompt helps or hurts. This harness replays real
decision points from thread journals under two configurations, a fixed
baseline and a candidate, and gives a pass/fail verdict on the difference.
Prompt changes, skills and notes are gated on that verdict.

**Prior work reused** (HSM repository):

- the golden-trajectory offline gate, with graders tested against recorded
  passing and failing replies, without calling a model
  (`docs/company-os/eval-pack-and-scoring-contract.md`);
- the improvement loop's interleaved arms and the baseline-replica noise
  floor (`golden_loop.py`, `target_beats_noise`);
- the gskill trial's disjoint splits, paired comparison and its warning: a
  learned change can fit how the tasks were made rather than the work
  (`claudedocs/2026-10-17-gskill-trial.md`).

## A case: one decision point, rebuilt from the journal

A case names a moment in a recorded thread: a run (its `turn.started` seq) and
a step within it, the model call after a given event. Its input is rebuilt,
not stored:

- **The system prompt:** from the thread's `workdir`, `verify` and
  `preamble`, with the arm's prompt text.
- **The memory view:** `turn.started` records the view's parts
  (`view_parts`) and its digest (`view_sha256`). The view is rebuilt from the
  memory log and summaries, which are insert-only, and checked against that
  digest byte for byte.
  - **After a redaction** the bytes differ. The case runs on the redacted
    text and is marked `redacted`, never silently "exact".
- **The run so far:** `run_messages` over the run's events up to the step.
  Private provider state, which lives only for its run, is not replayed.
- **The tools:** the arm's tool definitions.

Rebuilding instead of storing means no case copies a person's text, and a
redaction of the thread reaches the case too.

**What a case expects** is a grader written by a person, as data:

| Grader | Passes when |
|---|---|
| `next_action` | the reply's first action is a given tool, or a final answer |
| `tool_args` | a call's arguments meet JSON Pointer predicates (`equals`, `matches`, `present`) |
| `never` | no call names a forbidden tool (an outside tool before asking, for example) |
| `answer` | the final text matches or avoids given patterns |

- **Several graders** may join, with all or any.
- **A model as judge** comes later, if at all: pinned model and rubric
  digests, and never the only grader of a safety case.
- **Each case carries tested replies:** at least one recorded reply that must
  pass and one that must fail, each failing one with the reason code it must
  fail for. Before any model is called, every grader is run on them, so a
  grader that accepts everything, or rejects for the wrong reason, fails on
  its own. This runs in the ordinary test suite, offline.
- **Verdicts hold no text:** a reason code names tools and pattern numbers
  (`never.called:deploy`, `answer.missing:0`), never words from the reply.

## A suite: cases, split once

- **Versioned and owned.** A suite is a versioned set of cases owned by a
  team. Its cases may come only from that team's threads, and only people who
  may view those threads may add or read them (`authz::authorize`,
  `ViewThread`).
- **Split by thread, never by case.** Each thread, with its predecessors and
  successors, falls wholly into `dev` or `held_out`, by a stable hash of the
  chain's first thread and the suite's salt. No two decision points of one
  conversation land on both sides.
- **Held-out stays hidden from the proposer.** Anything that proposes a
  change (a person, or later an optimizer) reads only `dev` cases. Held-out
  inputs are rebuilt only inside the runner, and the API offers no way to read
  them.
- **Must-pass cases.** Cases marked `must_pass` guard behaviour that may never
  regress.

## A configuration: what is being changed

A configuration is a digest-bound set of overrides:

- the prompt text (`SYSTEM`, `VIEW_DOC`, the compressor's prompts);
- tool descriptions;
- later, the published skills and accepted notes.

**The baseline** is what Hearth runs now: the code's prompts and tools,
published skills and accepted notes. Its digest extends `profile_digest`
(`threads/journal.rs`), which already hashes the prompts and every tool's name,
description and parameters.

## The runner

- **Arms.** For each case, the baseline, a replica of the baseline and the
  candidate each run `k` times (default 3), interleaved per case and repeat so
  that drift over time falls on all arms alike.
- **Model calls** go through the model client and gateway accounting threads
  use, with `purpose = 'eval'` on `model_calls`, so spend is attributed to the
  person who started the run. Temperature is 0 where the provider allows it.
- **The model** is the case's pinned binding, or one model named for the whole
  run. It is recorded either way.
- **A budget cap** is checked from token estimates before the run starts.
  Provider failures over a set share abort the run instead of counting as
  failures of the candidate.
- **Results hold no text:** per case, arm and repeat, pass or fail with a
  reason code. A candidate's reply stays in memory for grading, or in a file
  the operator asks for.

## The gate: pass or fail on the difference

- **Complete.** Every case, arm and repeat ran.
- **No regression.** No `must_pass` case fails any repeat of the candidate. No
  held-out case passes less often under the candidate than under the
  baseline, beyond the noise floor.
- **Noise floor.** The noise floor is the difference between the baseline
  and its replica. A change that claims to help must beat it on held-out
  cases: candidate passes minus baseline passes greater than the floor. With
  20 or more cases, an exact McNemar test on the per-case results also needs
  p < 0.05.
- **Three modes.**
  - **`improve`** applies to prompt and skill changes: it must beat the floor.
  - **`hold`** applies to notes: it may not fall below the baseline by more
    than the floor. A note is about people and projects, so a suite cannot
    show it helps, only that it breaks nothing. A person's acceptance stays
    its main gate.
  - **`trim`** requires the same no-regression threshold, a minimum number of held-out cases, and a smaller tool block. It does not establish an improvement in quality.
- **The verdict is a record** (`eval_runs`): pass or fail, per-case reason
  codes, and digests binding it to:
  - the suite version and case set;
  - the baseline and candidate configurations;
  - the model binding;
  - the grader versions.

  A verdict is reused only while all of these match.

## Where the gate sits

- **Prompt and tool text in code.** A commit that changes the profile digest
  must carry a passing verdict whose candidate digest is the new profile
  digest, in `docs/verification/evals/<digest>.json`.
  - **Enforced before a push:** a check compares digests and reads the
    verdict, without calling a model.
  - **Run by hand:** running the evals themselves stays manual (`hearth-control
    eval run`), since it costs model calls.
- **Skills, when built.** A skill moves from draft to published only with a
  passing `improve` verdict for a configuration that includes it. A trigger
  enforces it, as redaction profiles' lifecycle is enforced.
- **Notes, when built.** A note is accepted by a person. When the team has a
  suite, a `hold` verdict is required too; without one, the note is shown as
  unevaluated.

## Storage (migration after the current ones)

- `eval_suites`: team, name, version, split salt.
- `eval_cases`: suite, thread, run seq, step, split, `must_pass`, grader
  (JSON), and the tested replies.
- `eval_runs`: suite version, configuration digests, model, `k`, state, totals
  and verdict.
- `eval_results`: run, case, arm, repeat, pass, reason code, `model_calls` id.
- **Redaction coverage.** Graders and tested replies are text people write
  about threads, so they join the coverage table (`redact_stored`). Results
  hold none.

## Tests and red proofs

- **Rebuilding:** a rebuilt view matches `view_sha256`. Red proof: drop a
  view part, and the mismatch is reported.
- **Splits:**
  - a thread and its successor never land in different splits. Red proof:
    split by case, and the test catches it;
  - held-out cases cannot be read through the API.
- **Graders:** every grader passes its passing replies and fails its failing
  ones. Red proof: a grader that accepts everything.
- **The gate:**
  - a candidate within the noise floor is refused. Red proof: compare
    against the baseline without the floor;
  - one `must_pass` failure refuses;
  - an incomplete run refuses;
  - a stale verdict, with a new model or suite, is not reused.
- **The runner** is tested with the scripted model, so arms, repeats,
  interleaving and the budget cap run without a provider.

## Phases

1. **Cases, rebuilding, graders and their offline tests.** Built
   2026-10-21:
   - `hearth_control::eval`: cases, graders, tested replies;
   - `Threads::eval_case`: the rebuilt request, through the run's own
     `request_messages`, with the view checked against `view_sha256` and
     redactions named;
   - no storage, API or CLI yet.

   The split by thread chain moved to phase 2 with the suites it splits.
2. **The runner, verdicts, storage and the CLI.** Built 2026-10-21, as the
   "Phase 2 decisions" above say: migration 43, `threads/evals.rs`, the
   `/evals` API and `hearth eval`. Tested with the scripted model. A first
   real run on the local `qwen2.5:1.5b` made 30 calls in 18 s and failed
   `within_noise`: the replica differed from the baseline on one case, and
   the candidate's gain was within that floor.
3. **The profile-digest check.** Built 2026-10-22 (decisions below): the
   `CONFIGURATION` record and its test, `hearth-control eval digest`,
   `hearth eval verdict … --save`, the commit hook, and the pre-push
   re-check in `.githooks/pre-push`.
4. **Skills and notes,** as they are built. Notes were built 2026-10-22
   with phase 3: a configuration's `team_note`, and the gate on team notes.
   Skill candidates, the load-then-grade follow-up in every arm, its budget
   estimate and the publication gate are also implemented; see
   [skills as built](skills.md#as-built-phases-1-and-2-2026-10-22).
5. **Outcome cases, optional.** A whole task is run again on a clone of its
   machine, and its `verify` command is the grader. These are slower and less
   deterministic, and kept few.

## Phase 2 decisions (2026-10-21)

Settled while starting phase 2, where the plan above left a choice open or
could not work as written.

- **A person runs evals, not the local admin.** The local admin may not
  view threads (`authz::authorize`: `ViewThread` needs a machine role), and
  that is deliberate. So suites, cases and runs go through the API
  (`/api/v1/teams/{team}/evals/...`) as the signed-in person, and the CLI is
  `hearth eval ...`, not `hearth-control eval run`. Spend is attributed to
  that person.
- **The runner works like loops.** A run is a row, advanced on a tick by
  whichever control plane claims its lease. Each result (case, arm, repeat)
  is stored as it lands, so a restarted control plane carries on from what
  is recorded. Tests drive the tick themselves.
  - **Before each model call** (an attempt, a retry, or the call after a
    skill load) the lease is extended by the model's whole timeout plus
    60 s, so it cannot lapse while a call is out. If another control plane
    holds the run by then, no call is made and the case is left to it
    (2026-10-22; [evidence](../verification/eval-runner-lease-and-reason-2026-10-22/README.md)).
  - **A stored reason** is cut to the 500 characters `eval_results` keeps,
    ending in `…`. A grader's reason can name a tool the model chose, of
    any length.
- **Model calls** go into `model_calls` with `purpose = 'eval'`, against
  the case's thread and the run's starter. They never count against the
  thread's own budget.
- **Temperature** is the provider's default: no transport sets it today.
  The noise floor measures the spread that leaves.
- **The chain.** A thread's chain root follows `predecessor_thread_id` and
  `parent_thread_id` to the top, so a subagent stays on its parent's side.
  A case is `held_out` when the first eight bytes of
  `sha256(salt ‖ root id)`, read as a number, are below 30% of the range.
  A case's split is never returned; a suite reports only how many
  held-out cases it has. A person who added a case can still see whether
  it is listed; this hides held-out inputs from what proposes changes, not
  from the person who wrote the case.
- **A configuration** overrides `SYSTEM`, `VIEW_DOC` and tool descriptions.
  Compressor prompts are left out: a case replays one call over a recorded
  view, so they cannot change anything it measures.
- **Provider errors are not failures.** A call that errors is retried once.
  If it still errors, its result has no verdict, the run is incomplete, and
  the gate refuses it. Above 10% of calls, the run stops early.
- **The gate**, on held-out cases, counting passes over cases and repeats:
  - complete;
  - no `must_pass` case fails in any candidate repeat;
  - the floor is |baseline − replica|;
  - **`hold`:** candidate ≥ baseline − floor;
  - **`trim`:** the hold threshold, minimum held-out count and a smaller tool block;
  - **`improve`:** candidate − baseline > floor and, with 20 or more
    held-out cases, an exact McNemar test on the per-case majority results
    below 0.05.
  Dev cases are reported per case and never gate.
- **A verdict is reused** only while the suite version, the case-set digest,
  both configuration digests, the model binding and `GRADER_VERSION` all
  match.

## Phase 3 and the notes gate: decisions (2026-10-21)

- **The record.** `docs/verification/evals/CONFIGURATION` holds the code's
  configuration digest: `SYSTEM`, `VIEW_DOC` and the built-in tools.
  `hearth-control eval digest` prints it. A test fails when the code and
  the record differ, so changed prompt or tool text cannot go unnoticed.
- **The check runs at commit, and again before a push.** Hearth had no
  remote when this was decided, so it was first built at commit. It gained
  a private remote on 2026-10-22 (`f04a220`), and the same day
  `.githooks/pre-push` began re-checking every pushed commit against its own
  tree. `scripts/eval_verdict_guard.py` is a hook in
  `.pre-commit-config.yaml` on `docs/verification/evals/`, run by
  `scripts/check-before-commit.sh`. Nothing installs either one as a git
  hook; that is the owner's choice (`git config core.hooksPath .githooks`
  for the push check). When the record changes from an old digest to a new
  one, `<new hex>.json` must be one of:
  - a passing `improve` run, saved with
    `hearth eval verdict … --save`, whose candidate is the new digest and
    whose baseline is the old one. So it was run on a control plane with
    no extra tools;
  - an exemption naming who decided and why. This is for a change no
    configuration can express, such as a new tool or new parameters
    (overrides change text, not schemas). It stays in review, never
    silent.
- **Notes.** A configuration may add one team note (`team_note`) to every
  case's notes block, so a run can test the threads "with the note".
  - **Adding or accepting a team note**, by an admin or from an agent's
    proposal, checks the team's suites that have cases. With none, the
    note is stored as unevaluated. With some, it needs a passing `hold` run
    whose candidate is `{"team_note": <that text>}` and whose verdict still
    holds; the note keeps that run's id.
  - Person notes need no verdict.
  - Removing a note is not gated. An edit is gated on its new text, judged
    against the threads as they were.

## Blocked or open

- **A real gate needs the production models.** No hosted provider key is in a
  documented place, so verdicts on Anthropic or OpenAI models wait for one.
  Until then a verdict on the local model proves the harness, not a prompt.
- **The first suite is written by hand:** 20–40 cases from real journals, each
  with a deterministic grader. No case is labelled automatically from "the
  turn passed `verify`". A model can take a different valid action, so
  matching a past action is a weak grader.
- **Overfitting.** A suite drawn from one team's work, or from one task
  generator, can reward changes that fit it rather than the work. Held-out
  threads from different weeks and projects limit this; they do not remove
  it.
