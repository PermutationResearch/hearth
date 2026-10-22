# Eval harness, phase 2 (2026-10-21)

**Plan:** [trace-replay eval harness](../../plans/eval-harness.md), phase 2,
with the decisions recorded there under "Phase 2 decisions".

**What was built:**

- **Storage** (migration 43):
  - `eval_suites`: a team's suites, each with a version and a random split
    salt;
  - `eval_cases`: decision points with their grader and tested replies.
    Insert-only, removed once; a removal or an addition bumps the suite's
    version;
  - `eval_runs`: the case set, the configuration digests, the model and its
    binding, the grader version, the budget and its estimate, a lease, and
    the verdict;
  - `eval_results`: one row per case, arm and repeat, with a reason code and
    the ledger row. Append-only.
  - `model_calls.purpose` gains `eval`. Graders, tested replies and a run's
    overrides join the redaction coverage.
- **Suites and cases** (`threads/evals.rs`), as the signed-in person:
  - a case is added only if its tested replies prove its grader and the
    adder can rebuild its decision point in the suite's team;
  - **its side** comes from its thread's chain: predecessors and parents
    followed to the root, hashed with the suite's salt, 30% held out;
  - **held-out cases are never listed or returned**, only counted. Dev cases
    are listed only to people who may view their threads.
- **Runs:**
  - **start:** every case is rebuilt as the starter first, so a run never
    starts on a case its starter cannot view. Its size is estimated per arm
    and refused over its budget. Candidate tool names are checked;
  - **the arms:** baseline, replica and candidate run in a rotated order per
    case and repeat. The candidate gets its system text, view doc and tool
    descriptions; the others get the rebuilt request as is;
  - **the runner** is a tick (`advance_evals`, in `serve` beside loops). It
    claims a run with a lease, records each result as it lands, and carries
    on from what is recorded after another control plane stops;
  - **model calls** go on the ledger as `eval`, against the case's thread
    and the starter;
  - **a provider error** is retried once. A second error leaves the result
    without a verdict, and above 10% of calls the run stops as
    `incomplete`.
- **The gate** (`eval::gate`): complete; no `must_pass` failure; on held-out
  cases a floor of |baseline − replica|; `hold` within it and `improve`
  beyond it; with 20 or more held-out cases, an exact McNemar test below
  0.05. **A verdict is reused** only while the suite version, case set,
  baseline, candidate, model, binding and `GRADER_VERSION` all match.
- **API:** `/api/v1/teams/{team}/evals[/{suite}/cases|runs|verdict]`.
- **CLI:** `hearth eval suites|suite|cases|add|rm|run|show|verdict`.
  `run --wait` follows a run and exits 1 unless it passes.

## A first run on a real model

`tests/eval_real_model.rs` (ignored by default) records five threads with
the scripted model, so the journals are the same every time. It then runs
the suite against `qwen2.5:1.5b`:

- **The server:** llama.cpp `llama-server` build 9910, `--jinja`, `-c 16384`,
  on Mac loopback, reached from fcnest at `host.lima.internal`. It serves
  the GGUF already in the Ollama store on LaCie; nothing was downloaded.
- **The suite:** three held-out cases and two dev cases.
- **The candidate:** changes one tool description. Two repeats.

| | |
|---|---|
| Calls | 30, all `ok` on the ledger as `eval`; none retried |
| Time | 18 s |
| Input | 137,494 tokens (about 4,580 a call); 379 output |
| Verdict | **fail, `within_noise`**: held out, baseline 4, replica 5, candidate 5, floor 1 |

The floor did its job. On "lists-with-a-command" the baseline and its
replica, sent the same request, answered differently: the model sometimes
called `read_file` instead of `bash`. That spread is the floor, and the
candidate's one extra pass is within it. A 1.5B model proves the harness;
it cannot judge a prompt. The run's report, with reason codes and no reply
text, is [real-model-run.json](real-model-run.json).

**Found:** the budget estimate (serialized bytes / 4) was 117,810 input
tokens against 137,494 counted: about 14% low on this model's tokenizer. A
run can pass the budget check and then use somewhat more. Left as found:
it is the same estimate (`telemetry::request_estimate`) that admits every
thread's model calls, so changing it is a change of its own.

## Tests

These ran in the Lima VM `fcnest` through `scripts/lima-dev.sh` with one
compile job (`-j1`: the VM has 2.5 GB of memory and no swap), against
PostgreSQL 16.15.

| Run | Result |
|---|---|
| `tests/eval_gate.rs` (offline) | 9 passed |
| `tests/eval_runs.rs` | 8 passed |
| `tests/eval_cases.rs`, `tests/eval_graders.rs` (phase 1) | 5 and 12 passed |
| `hearth-cli` `tests/evals.rs` | 6 passed |
| `cargo test -p hearth-control --no-fail-fast` | 98 suites: 542 passed, 0 failed, 6 ignored |
| The same, as `hearth_app` | 98 suites: 542 passed, 0 failed, 6 ignored |
| `tests/eval_real_model.rs --ignored` against `qwen2.5:1.5b` | 1 passed, the run above |

The sixth ignored test is the real-model one. Neither full run printed a
warning or a "never executed" line.

**`tests/eval_runs.rs`** (real PostgreSQL, scripted models, FakeRpc hosts;
one model records the threads, another answers the eval):

- **The split by chain.** A successor stays on its root's side, and
  held-out cases are not listed by the service or the API. The suite's salt
  is chosen so that a split by case would put the successor on the other
  side.
- **Adding a case** needs a grader its replies prove, a point the adder can
  rebuild, and a name not in use. Removal is once, and only by someone who
  may view the case.
- **A run calls every arm in rotation.** Each request is checked: only the
  candidate's carries its system text and tool description. Twelve `eval`
  rows land on the ledger as the starter's, and the verdict passes with
  counts only.
- **A verdict is reused** for the same candidate and model, and not for
  another model, the baseline's digest, or a suite with a new case.
- **A run carries on** from a result another control plane recorded before
  its lease lapsed, calling only what is missing.
- **Provider errors** stop a run as incomplete: each call is asked twice,
  never counted as the candidate's failure.
- **Refused before any call:** a run over its budget, on a case its starter
  cannot view, or describing a tool that does not exist.
- **The API end to end:** a dev case reported per case, nothing for a team
  member who may not view it, and 404 for a verdict that does not hold.

## Red proofs

Each mutant was applied in the VM copy, the named test run, and the file put
back (`run_mutants.py`, at one compile job; `mutants.py`). Logs are in
`mutant-logs/`, results in `mutants.json`. All 17 were red at their test on
the first run, and each failed at its test's own assertion.

| Mutant | What it breaks | Caught by |
|---|---|---|
| `split-by-case` | the side comes from the case's thread, not its chain's root | the successor lands on dev |
| `held-out-listed` | the dev listing reads held-out cases too | held-out cases listed |
| `candidate-not-applied` | every arm gets the baseline's request | the candidate's request checked |
| `not-on-the-eval-ledger` | eval calls recorded as turns | the ledger rows checked |
| `verdict-ignores-the-suite` | reuse without the suite version and case set | a verdict reused after a new case |
| `verdict-ignores-the-model` | reuse without the model and its binding | a verdict reused on another model |
| `lapsed-lease-never-taken` | a run another control plane left is never resumed | the resume test |
| `recorded-results-called-again` | recorded results are called again | the resume test |
| `provider-error-as-failure` | a provider error counts as a failed candidate | the run is not stopped as incomplete |
| `no-second-attempt` | an error is not retried | one request, not two |
| `budget-unchecked` | the budget is not checked | a run over budget starts |
| `dev-results-unfiltered` | dev results shown to anyone in the team | bob sees a case he may not view |
| `arms-never-rotate` | the baseline always goes first | `arms_take_turns_going_first` |
| `no-noise-floor` | the floor is zero | a candidate within noise passes |
| `must-pass-ignored` | a `must_pass` failure does not refuse | `one_must_pass_failure_refuses…` |
| `incomplete-judged` | a run with unjudged calls is judged | `an_incomplete_run…` |
| `digest-unescaped` | the CLI puts the digest in the URL as is | the request line checked |

**Not proven red:**
- **Lowering the McNemar threshold below 20 held-out cases.** No test has
  19, so applying the test from 19 would pass every test. Raising it to 21
  is caught: the 20-case test that expects `not_significant` would pass.
- **The claim's `FOR UPDATE SKIP LOCKED`.** Proving it needs two control
  planes claiming at the same moment.
