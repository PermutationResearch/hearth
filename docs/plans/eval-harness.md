# Trace-replay eval harness

**Status:** phase 1 built, 2026-10-21 (evidence:
[eval-phase1-2026-10-21](../verification/eval-phase1-2026-10-21/README.md)).
The rest is plan.

**Why.** Prompts, skills and notes change what the model does, and nothing in
Hearth measures that today. Red proofs test code; they cannot tell whether a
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
- **Two modes.**
  - **`improve`** applies to prompt and skill changes: it must beat the floor.
  - **`hold`** applies to notes: it may not fall below the baseline by more
    than the floor. A note is about people and projects, so a suite cannot
    show it helps, only that it breaks nothing. A person's acceptance stays
    its main gate.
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
2. **The runner, verdicts, storage and the CLI.** Tested with the scripted
   model. A first real run uses the local llama-server (`qwen2.5:1.5b`, already
   used for the real-model journey). It is too small to judge prompts, but
   enough to prove the harness end to end.
3. **The profile-digest check before a push.**
4. **Skills and notes,** as they are built.
5. **Outcome cases, optional.** A whole task is run again on a clone of its
   machine, and its `verify` command is the grader. These are slower and less
   deterministic, and kept few.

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
