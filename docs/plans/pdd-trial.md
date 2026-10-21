# A trial of PDD: prompts as the source, on a Hearth machine

**Status:** plan, 2026-10-21. Not run. Two approvals are needed before it
can start (below).

**Why.** Prompt-Driven Development keeps prompts as the source and treats
code as something generated from them. It might suit agents better than
editing code: a change is a change to a prompt, and the code is generated
again. Trying it needs nothing new in Hearth:
- a repository with prompt files on a machine;
- a thread whose task is a change to a prompt;
- a `verify` command that runs PDD's own checks.

This plan says how to run the trial, what to measure, and when to drop it.

## What PDD is

Facts as of 2026-10-21, from the project's README
(<https://raw.githubusercontent.com/promptdriven/pdd/main/README.md>),
`docs/contract_check.md` and PyPI (`pdd-cli`):

- **The source.** A module's source is a prompt file:
  `<basename>_<language>.prompt`, or, in the architecture layout, a path
  that mirrors the output (`src/models/user_Python.prompt` gives
  `src/models/user.py`).
  - **What is generated:** the code, a short usage example and unit tests.
  - **Where PDD keeps state:** fingerprints and run reports in `.pdd/meta/`.
- **`pdd sync <module>`** runs every step a module needs: dependencies,
  generate, example, crash, verify, test, fix, update. It skips steps whose
  inputs have not changed. `--dry-run` shows what it would do.
- **These commands change code.** `verify` has a model judge a program's
  output and then fixes the code until the judge agrees (`--max-attempts`,
  default 3; `--budget`, default $5). `fix`, `crash` and `update` change
  code or prompts too.
  - **So none of them can be a gate.** A gate must only check.
- **These only check:**
  - `pdd checkup contract check` is a deterministic lint, with no model in
    its default path. `--strict` fails on warnings, and `--json` gives
    output for a machine.
  - `pdd checkup gate` reads evidence that other commands write when run
    with `--evidence`, and fails on what is stale or not validated.
  - `pdd context <prompt> --threshold N` fails a prompt too large for its
    model.
- **Cost.**
  - **Budgets are per command,** with no total across them. `sync` defaults
    to $20.
  - **`--strength` defaults to 1.0,** the strongest model.
  - **`--output-cost <csv>`** logs each run's cost.
- **Install.** `uv tool install pdd-cli` (Python 3.12 or later, MIT). Its
  dependencies are large: litellm, pandas, boto3, Google Cloud's client,
  langchain, z3.
  - **Pinning.** It updates itself unless `PDD_AUTO_UPDATE=false`. The
    latest release is 0.0.310 (2026-09-09), and it changes often.
- **Models.**
  - **Local mode.** `--local` or `PDD_FORCE_LOCAL=1` keeps it off PDD's
    cloud.
  - **Keys.** It calls models with provider keys through LiteLLM, or through
    rows of `.pdd/llm_model.csv` that give an OpenAI-compatible
    `base_url`.
  - **Local servers.** These rows are skipped unattended unless
    `PDD_MODEL_DEFAULT` names one. The README warns that local models often
    answer with prose instead of code.
  - **Agentic commands** (`update`, the agentic fallbacks, the issue-driven
    commands) also need `claude`, `codex` or another agent CLI on the
    machine.

## What the trial needs

- **An approval to download.** Before installing, list the exact package
  version and its dependency set, with total size. The install is `uv tool
  install pdd-cli==0.0.310` on the trial machine, with
  `PDD_AUTO_UPDATE=false`.
- **A model for PDD's own calls.** One of these, chosen by the owner:
  - **Hearth's keyless gateway.** Once it serves an OpenAI-compatible route
    to the machine, a `.pdd/llm_model.csv` row points at it, and no key sits
    on the machine. It is the right answer, but the gateway's production
    path is unfinished (C07 in the [completion
    plan](implementation-completion.md)).
  - **A provider key on the trial machine** for the trial only. Faster, but
    it puts a key where Hearth's design says none goes. It needs the owner's
    approval, and the key is removed after.
  - **The local model server.** Proves the plumbing only: the README's
    warning about local models applies, and the model Hearth has locally is
    small.
- **Hearth's own model** for the thread, as for any thread.

## The trial

- **A small project, new, not Hearth itself:** a library or command-line
  tool of 3–5 modules with real tests. It is written as prompts first, and
  its code and tests are generated with `pdd sync`.
- **Tasks.** 10–15 change requests, written before the trial starts:
  features, bug fixes, refactors. They are run twice:
  - **PDD arm:** a thread whose instructions say to change prompt files,
    run `pdd --local sync <module> --budget <cap>`, run the tests and
    commit. Code is never edited by hand.
  - **Plain arm:** a thread that edits code as usual, on a copy of the same
    project at the same starting commit.
- **The gate**, as each thread's `verify`, checks only:
  - the project's tests;
  - `pdd checkup contract check --strict`;
  - `pdd checkup gate`, when the trial records evidence;
  - in the PDD arm, that no generated file changed unless its prompt
    changed in the same commit. A short script compares the commit's paths
    with the prompt-to-output mapping.
- **Hearth's tools** give the record:
  - each thread's journal and its tool calls;
  - `model_calls`, for Hearth's spend;
  - PDD's `--output-cost` CSV, for its own;
  - a [loop](loops.md), when built, for tasks that take more than one
    thread, with the gate as its `exit`.

## What to measure

| Measure | From |
|---|---|
| Tasks that pass the gate, and on which try | `verify` results in each journal |
| Tokens and cost: the thread's, and PDD's own | `model_calls`, `--output-cost` |
| Time to a passing gate | thread times |
| Generated code edited by hand | the gate's mapping check |
| A person's review time per task | written down by the reviewer |
| What broke that the tests did not catch | review notes |

## When to stop, and what decides

- **Drop it** if the PDD arm passes fewer tasks than the plain arm, or
  costs more than twice as much for the same passes, or needs hand edits to
  generated code to get through.
- **Keep going** to a second, larger project if it passes at least as many
  tasks at comparable cost, and the review of prompt diffs is no slower than
  of code diffs.
- **What adopting it would mean,** written up separately:
  - a machine image with PDD installed and pinned;
  - its model rows pointing at the gateway;
  - a starting prompt for PDD threads.

  The trial changes nothing in Hearth.

## Risks

- **Fast-moving 0.0.x software.** Commands and defaults change between
  releases, so the version is pinned and recorded with the results.
- **Cost defaults are high.** `--strength 1.0` and a $20 `sync` budget
  apply to every call unless set lower. The trial sets both explicitly.
- **Hidden network and credentials.** Agentic commands want an agent CLI
  and sometimes a GitHub token on the machine. The trial avoids those
  commands; a step that needs one is recorded and skipped.
- **A small trial.** 10–15 tasks on one project can show a large
  difference, not a small one. The result is a direction, not a benchmark.

## Open

- Which project to use, and who writes its prompts and tasks.
- Which model for PDD's own calls (above).
