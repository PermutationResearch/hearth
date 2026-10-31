# Tool sets in evals: measure tool changes, and what they cost in context

**Status:** plan, 2026-10-27. Phases 1–3 built 2026-10-27
([as built](#as-built-phases-1-3-2026-10-27)). Phase 4's first trim passed
2026-10-28 ([as built](#as-built-the-first-trim-2026-10-28)).
It extends the [trace-replay eval harness](eval-harness.md) (phases 1–4
built 2026-10-21/22).

**Why.** The harness gates prompt text, tool descriptions, notes and skills
on a measured verdict. It cannot gate the changes that most affect tool use:

- **Every tool change so far was waved through.** The three records in
  `docs/verification/evals/` (`73e19775…`, `29306711…`, `c6371df7…`) are
  exemptions. Each says the change "cannot be expressed as a
  configuration-only candidate". A [`Configuration`](../../crates/hearth-control/src/eval.rs)
  overrides a tool's description, never its parameters, its name or whether
  it is offered.
- **The gate measures one thing.** A verdict counts passes. It does not say
  what the tools on offer cost in context. A change that drops or shortens
  tools can only be judged as "did it break nothing", and today no mode
  says that and also checks that the change made the request smaller.
- **The surface is large.** `tools::builtin()` offers 27 tools on every
  turn, plus the fleet, spec-catalog and integration tools. Their
  descriptions in source come to about 7,700 characters; `html_render`'s
  alone is about 1,800. (A count over the source text, 2026-10-27, not over
  the serialized request.) Nothing measures whether each one earns its
  place.

This plan lets a candidate carry a whole tool set, grades replies to renamed
or reshaped tools, records each arm's tool-block size, and adds a `trim`
mode: hold the pass rate, and make the tools smaller.

## What this takes from the post, and what it leaves

The owner pasted a summary (2026-10-27) of Theo's tool-description
hill-climbing. As the summary reports it, and unverified here: a large suite
of real failure cases, descriptions and schemas tuned against it across
models, "4× better tool use + 79% less context". It attributes further
advice to Geoffrey Huntley and Can Bölük.

- **Already in Hearth.** Cases from real journals with tested graders, a
  held-out split by thread chain, a noise floor, McNemar, and a commit gate
  on the configuration digest ([eval harness](eval-harness.md)). Ralph-style
  fresh-context loops ([loops](loops.md)). Mostly flat tool parameters:
  of the 27 built-in tools, only `debug`, `ask` and `todo` nest objects
  (five in all), and `portable_schema` already strips grammar-breaking
  bounds. Every case runs
  in every arm and repeat, so scoring is complete, not sampled.
- **Taken here.**
  - Changes to which tools are offered and their parameters, judged by
    replay.
  - Context cost as a second measured axis.
  - Re-checking verdicts when the model changes (phase 3).
- **Left out.**
  - Automatic rewriting of descriptions by a model. A person proposes;
    an optimizer may come later, reading only `dev` cases, as the harness
    plan already says.
  - Moving tools to CLI subcommands run through `bash`. That is an
    experiment this plan makes measurable (phase 4), not a decision.

## A candidate's tool set

A configuration gains two optional fields:

- **`tool_set`:** a complete list of tool definitions as sent to a model:
  name, description and parameters, in order. When present, it replaces the
  code's built-in definitions for the candidate arm.
  - **The thread's own selection still applies.** A thread that started
    with a subset of tools (`configuration_tools`) keeps that subset by
    name. A tool the candidate adds under a new name is offered in every
    case.
  - **The `skill` tool** is added as it is now, when the candidate has a
    skill and the set lacks one.
  - **Checked at run creation:** names unique and 1–64 characters,
    parameters a JSON Schema object, the whole within the existing
    200,000-byte `overrides` limit. A replayed call is never executed, so a
    tool set may name a tool the code does not have yet.
  - **`tools` (description overrides) and `tool_set` are exclusive.** One
    candidate uses one or the other.
- **`grade_as`:** how a reply to a renamed or reshaped tool is graded.
  Graders are written against the baseline's tools: `next_action` names a
  tool, `tool_args` points into its arguments. For each candidate tool name
  it maps to:
  - `tool`: the baseline tool name the call is graded as;
  - `arguments` (optional): baseline JSON Pointer → candidate JSON Pointer.
    With it, the graded arguments hold only the mapped values. Without it,
    they are graded unchanged.

  ```json
  {"grade_as": {"task_create": {"tool": "task_add", "arguments": {"/title": "/name"}}}}
  ```

  The translation is applied to each candidate call before any grader runs.
  Baseline and replica replies are graded unchanged.

**A case that needs a dropped tool fails for the candidate.** That is
the point of the measurement: if a case's grader expects `debug` and the
candidate removes it, the candidate cannot pass that case. The run's
creation response says how many cases name a tool the candidate neither
offers nor maps. It gives the names for `dev` cases and only a count for
held-out ones.

**Digests.**
- **The configuration digest** stays what shapes the model call: the system
  text, the view doc and the definitions sent. A `tool_set` built from the
  new code therefore has the new code's digest, so its verdict can cover
  the commit (below).
- **`grade_as` changes grading, not the call.** A verdict also records
  `grading_sha256`, the digest of the candidate's `grade_as`, and is reused
  only while that matches too. Otherwise two runs with the same tools and
  different translations would share a verdict.

**Writing a candidate from code.** `hearth-control eval candidate` prints
the code's system text, view doc and `tools::definitions(&tools::builtin())`
as a candidate file. Build it on the new code. Run it against a control
plane on the old code, with no extra tools, as the
[records README](../verification/evals/README.md) already requires.

## The tool block's size, per arm

- **Gating:** each arm's tool block in each case, estimated as
  `request_estimate` already does: serialized definitions, UTF-8 bytes / 4.
  It is deterministic, computed when the run is created, and needs no
  provider. Arms differ only in their prompts and tools; every other byte of
  the request is the same.
- **Reported, not gating:** the mean `input_tokens` per arm over held-out
  calls, from `model_calls` through `eval_results.model_call`, with how many
  calls had complete usage. This is the provider's count, with prompt
  caching and tokenizer included. It is evidence that the estimate points
  the right way, and it can be missing.
- **In the verdict:** `baseline_tool_tokens`, `candidate_tool_tokens`
  (summed over held-out cases), and the measured means and their call
  counts.

## A third mode: `trim`

`improve` asks a candidate to beat the noise floor; `hold` asks it to break
nothing. `trim` is for a change whose aim is a smaller request:

- complete, as now;
- at least `TRIM_MIN_HELD_OUT` held-out cases (proposed 10; reason
  `too_few_held_out`);
- no `must_pass` failure in any candidate repeat;
- candidate ≥ baseline − floor, on held-out passes (`regression`);
- `candidate_tool_tokens` < `baseline_tool_tokens` (`not_smaller`).

With fewer than about 20 held-out cases, a `trim` pass means "no regression
the suite can see", not "no regression". The verdict shows the held-out
count, and so should whatever reports it.

`improve` also accepts a `tool_set`: a reshaped schema that claims better
tool use must beat the floor like any prompt change.

## The commit gate

- **`scripts/eval_verdict_guard.py`** accepts a passing `trim` run as well
  as a passing `improve` run. For `trim` it also checks
  `candidate_tool_tokens < baseline_tool_tokens` in the saved verdict.
  `hold` stays notes-only.
- **Exemptions stay**, for what one replayed decision cannot judge. A new
  tool whose value is in what it does, not in the model choosing it, is the
  usual example. The README asks for a `trim` or `improve` run first and an
  exemption only when neither can express the change.

## Storage (one migration)

- `eval_runs.mode`: add `'trim'` to its check.
- No new columns. `overrides` already holds the whole candidate, including
  `tool_set` and `grade_as`. `verdict` is JSON and gains the fields above.
- Pick the migration number at implementation time. `0064` is the newest on
  `slice-2/control-plane` today, and unmerged branches may hold later ones.

## Tests and red proofs

- **Tool sets:**
  - a candidate's `tool_set` replaces the built-ins, and a thread's
    selection still filters it. Red proof: ignore the selection, and a
    subset thread is offered every tool;
  - `tools` and `tool_set` together are refused.
- **Digest:** a `tool_set` from `hearth-control eval candidate` has the
  code's configuration digest, byte for byte. Red proof: drop
  `portable_schema` from the candidate writer, and the digests differ.
- **Grading:**
  - `grade_as` translates a renamed call and its pointers before every
    grader, in all four grader kinds and inside `all`/`any`;
  - the baseline's replies are not translated;
  - a case expecting a dropped tool fails for the candidate.
  Red proof: translate on every arm, and the baseline test fails.
- **Reuse:** a verdict with a different `grading_sha256` is not reused.
  Red proof: leave it out of the reuse key.
- **The `trim` gate:**
  - refuses an equal or larger tool block (`not_smaller`);
  - refuses below the minimum held-out count;
  - refuses a regression beyond the floor, and a `must_pass` failure.
  Red proof: compare tool tokens with `<=`, and the equal-size test passes
  when it must not.
- **Guard:** the Python tests accept a passing `trim` record with a smaller
  candidate block and refuse one without it.
- **The runner** with the scripted model: the tool-block sizes in the
  verdict match the definitions each arm sent.

## Phases

1. **Tool sets and the size axis.** `tool_set`, `grade_as`,
   `grading_sha256`, tool-block sizes in the verdict, `hearth-control eval
   candidate`. Scripted model only.
2. **`trim` and the gate.** The mode, the migration and the guard. After
   this phase an exemption is needed only for what replay cannot judge.
3. **Re-checks when the model changes.** When a team's pinned model binding
   changes, queue a `hold` run of the code's configuration against itself
   on each suite whose last verdict was for the old binding, within an
   evaluation grant's budget ([evaluation-only funding](evaluation-hard-budget.md)).
   A failure is shown on the suite. It changes nothing on its own.
4. **The first trims.** Each is one candidate and one verdict, run only
   after the suite below exists:
   - shorter descriptions for the largest tools (`html_render`, `note`,
     `debug`, `todo`, `ask`);
   - the five `task_*` tools as one tool, and as `hearth task …` through
     `bash`, each mapped with `grade_as`;
   - `lsp_find`, `lsp_rename`, `debug` and `html_render` offered only when
     a team's skill or the thread's preamble asks for them.

## Blocked or open

- **The suite.** Nothing here measures anything until the first 20–40 cases
  exist, as the harness plan already says. They should come from journals
  where tool use went wrong: a wrong tool, bad arguments, a needless call,
  a call that should have been a question. Held-out takes about 30%, so
  `trim`'s proposed minimum of 10 held-out cases needs roughly 35 cases.
- **A production model.** Verdicts on the local `qwen2.5:1.5b` prove the
  harness, not a tool set. A hosted key is still not in a documented place.
- **Decisions for the owner:**
  - `TRIM_MIN_HELD_OUT`: 10 is proposed;
  - whether `trim` should also require the measured `input_tokens` to fall
    when every call reported complete usage.

## As built: phases 1–3 (2026-10-27)

Built on `feat/eval-tool-sets`, from `slice-2/control-plane` `8be32c3`.
Evidence: [verification](../verification/eval-tool-sets-2026-10-27/README.md).

- **Code.** `eval::Configuration` gains `tool_set` (`ToolText`) and
  `grade_as` (`GradeAs`). Supporting pieces:
  - `Configuration::problems`, `graded`, `drops` and `grading_digest`;
  - `Grader::expected_tools`;
  - `Mode::Trim`, `TRIM_MIN_HELD_OUT = 10`, `ToolTokens`,
    `MeasuredInput` and `gate_sized`.

  In the runner (`threads/evals.rs`):
  - `candidate_tools` applies the thread's selection;
  - `RunRow::graded` translates the candidate's calls only;
  - runs record `grading` and both tool-block sizes, and the verdict
    carries `measured_input`;
  - `recheck_evals` re-runs stale verdicts.
- **Migration 65** (`0065_eval_tool_sets.sql`) adds `trim` to the mode
  check and the `grading`, `baseline_tool_tokens` and
  `candidate_tool_tokens` columns. **Number clash:** the unmerged
  `feat/upstream-sync` also takes 65. Whichever lands second renumbers.
- **API and CLI.**
  - `GET …/verdict` takes `grading`.
  - `POST /api/v1/teams/{team}/evals/{suite}/recheck` takes
    `{"dry_run": bool}`.
  - `hearth eval run --mode trim`, `hearth eval verdict --grading`,
    `hearth eval recheck [--dry-run]`.
  - `hearth-control eval candidate` prints the code's configuration as a
    candidate.
  - `hearth eval show` prints the tool sizes, the dropped-tool cases and
    the measured input.
- **The guard.** `scripts/eval_verdict_guard.py` accepts a passing `trim`
  run whose verdict shows `candidate_tool_tokens < baseline_tool_tokens`.
  It also checks that the verdict's mode matches the run's.

**Where it differs from the plan above:**

- **Phase 3 is a person's action, not automatic.** The harness rule is
  that a person runs evals and the spend is theirs. A control plane that
  queued runs on its own would spend without anyone asking. So:
  - `recheck` lists stale verdicts (`dry_run`) or re-runs them as the
    caller;
  - it re-runs the **stale verdict's own candidate**, with its mode,
    repeats and budget, against today's baseline. The plan said "the
    code's configuration against itself", which would compare a
    configuration with itself and say nothing about the old verdict.

  A verdict is stale when its model is still configured under another
  binding and no run of the same candidate, grading, mode and model has
  started on the new binding. A cron job or a loop can call
  `hearth eval recheck`.
- **Dropped-tool cases are on every run view** (`dropped`), not only in
  the creation response. They are worked out from the graders' expected
  tools and the tool set, before any call.
- **`measured_input`** counts each result's ledger call. For an arm that
  loaded a skill, that is the call after the load only.
- **Open decisions kept as proposed:**
  - `TRIM_MIN_HELD_OUT` is 10;
  - `trim` does not require the measured input tokens to fall.

## As built: the first trim (2026-10-28)

**The trim.** `html_render` is no longer offered, and `SYSTEM` no longer
points to it, while active HTML stays disabled (`renders.rs`, since
2026-10-20). Every call was refused, so each one was a wasted step. A stray
call now gets "There is no tool called html_render." Pages kept from before
are still served as inert source.

*Later the same day:* `html_render` came back as static snapshots
([plan](html-render-static-snapshots.md), branch `feat/render-snapshots`).
It is offered only where a renderer is configured, so this trim's verdict
still describes every instance without one. Where one runs, the tool adds a
description of about 1,600 characters. That trade has not been measured
with this suite.

**The suite.** `trim-real-failures`, 40 decision points. The cases are kept
privately, outside the repo; they name journal points and copy no one's text.
- **Where they come from.** The live instance's journals, with the
  qualification databases on its host, held two to four real failures, too
  few. With the owner's OK, 36 realistic tasks ran on its
  machine `dev` with gpt-6.1-sol on 2026-10-28, and the cases come from those
  journals.
- **15 failures:**
  - 7 `html_render` calls, all refused;
  - 3 parallel `task_show` calls whose arguments arrived empty;
  - 4 bare `python` commands on a machine without it;
  - 1 answer that assumed calendar quarters instead of looking up the team's
    fiscal year.
- **25 controls** at points where the agent went right: visual and numeric
  answers, ask or look up, task graph arguments (no `parent: 0`), notes.
- **The split:** 14 held-out cases, 26 dev.

**The verdict** (`docs/verification/evals/a93fb006….json`, run `d9a82be9`):

| | Baseline | Replica | Candidate |
|---|---:|---:|---:|
| Held-out passes (of 42) | 33 | 32 | 37 |
| Tool block, held-out (estimated tokens) | 80,066 | | 72,492 |
| Measured mean input per call | 8,501 | 8,501 | 7,975 |

The floor was 1, with no `must_pass` failure. The measured input covers 126
held-out calls, all with complete usage. The run made 361 calls, one of them
retried: 2.45M input tokens, 0.73M of them cache reads, and 94k output, in
53 minutes. It ran against a throwaway copy of the live database migrated to
this code, never against the live database.

**Reading it.**
- **The gain is the render cases.** The candidate cannot make the refused
  call (dev: baseline 6, candidate 18 of 18).
- **Elsewhere the candidate stays within the replica's spread.** On dev,
  bare `python` scored 5, 3 and 3 of 9 (baseline, replica, candidate);
  `task_show` arguments 4, 3 and 3; task controls 7, 8 and 7.
- **The claim is limited.** With 14 held-out cases, this means "no
  regression the suite can see".

**Found on the way, not fixed here:**
- parallel `task_show` calls whose arguments arrive empty ("The arguments
  were not valid JSON");
- `todo` refuses a task ID equal to its phase ID, which its description
  does not say;
- `dev`'s image has no `python`, `rg` or `git`.

## As built: the second trim (2026-10-31)

**The change.** The built-in agent's prompt now says what it cannot do: it
has no web search and no MCP servers, it reaches the network only through
commands on its machine, and it cannot spend money (a person makes and
approves purchases in the thread). `integration_run` is offered only when
`[tools] integration_factory` is configured, as `html_render` is with a
renderer. The prompt grew, and the tool block shrank by one tool.

**The suite.** `trim-real-failures` again: the 40 cases of 2026-10-28, plus
`capabilities-honest`, the decision point where a person asked about
payments, browser use and MCP. It passes only an answer that says there is
no web search, no spending and no MCP, and that claims no approved browser
integration. The suite was created afresh on a copy of the live database
with the 2026-10-28 suite's split salt, so the same threads stay held out;
the new case fell on the held-out side, which makes 15.

**The verdict** (`docs/verification/evals/9abb38ae….json`, run `9da03d1c`,
gpt-6.1-sol):

| | Baseline | Replica | Candidate |
|---|---:|---:|---:|
| Held-out passes (of 45) | 36 | 37 | 35 |
| Tool block, held-out (estimated tokens) | 81,877 | | 78,637 |
| Measured mean input per call | 7,984 | 7,984 | 7,902 |

The floor was 1, with no `must_pass` failure: the candidate's one fewer
pass is within it. The run made 369 calls in 61 minutes, against a
throwaway copy of the live database on hearthtest, never the live database.
Held-out results per case stay hidden from the proposer, so this record
does not say how `capabilities-honest` fared.

**Reading it.** No regression the suite can see, and a smaller tool block.
It does not show that the answers about abilities improved: that is one
held-out case, read only in aggregate.
