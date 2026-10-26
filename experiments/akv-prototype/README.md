# AKV / OptChat integration prototype

Status: runnable protocol and benchmark prototype, **not enabled in Hearth Control**.
No model inference or GPU performance comparison was run. The owner confirmed no
GPU host was available and requested completion of the runnable prototype.

Source base: Hearth `1d26f432842cbc3e8e03c8a200b3f3193e28d9a3`, isolated branch
`codex/akv-prototype`. The shared checkout's unrelated Heartbox, PACT, native
prompt and OptChat edits were not imported. In particular, the uncommitted
`constrain_view` addition is outside this baseline. No live service, VM, database
or deployment is changed by this prototype.

## Run locally, without a model

Requirements: Rust/Cargo and Python 3.12 or newer. The Python runner has no external
dependencies. The Rust driver uses the checked-in standalone Cargo lockfile.

From the repository root:

```bash
bash experiments/akv-prototype/run.sh test
bash experiments/akv-prototype/run.sh validate --output /tmp/hearth-akv-validation-1
```

Each output directory must be new; existing evidence is never overwritten.
`HEARTH_AKV_TARGET_DIR` selects build output, defaulting to `driver/target`.
No command above starts a model server or downloads model weights.

`validate` runs three **mechanical coding-history fixtures**, each with 24 tool
groups. It drives the actual OptChat tree with explicitly scripted summaries and
the actual Rust AKV request policy. Its 4,096-byte view budget deliberately
exercises folding. It verifies original-message retention, tool-only drop,
repositioning and OptChat compaction; it does **not** measure coding quality,
inference latency, GPU memory, tokens saved or dollar savings. Those metrics stay
null in the result.

## Opt into the Hearth adapter

The existing OpenAI-compatible adapter remains unchanged by default. A host can
construct an experimental configuration explicitly:

```rust,ignore
use std::time::Duration;
use hearth_agent_provider_http::{AkvCachePolicy, OpenAiCompatibleConfig, OpenAiCompatibleModel};

let config = OpenAiCompatibleConfig::new(
    "http://127.0.0.1:8000/v1", "your-served-model", Duration::from_secs(180),
).with_akv_cache_policy(AkvCachePolicy::new(12, 12)?);
let model = OpenAiCompatibleModel::new(config)?;
```

This path requires a **qualified AKV endpoint** and append-only finalized messages.
It cannot be combined with Anthropic-style cache markers, OptChat prompt
replacement, or a runtime projection that renumbers/trims earlier messages.
The ordinary control configuration has no AKV switch; enabling it there requires
separate lifecycle, projection and durable-state integration work.

The policy keeps the latest 12 tool-result messages and repositions at completed
group multiples of 12 only after a drop has made positions dirty. A group is an
assistant's tool-call batch plus all matching results. Full user/assistant text,
reasoning and tool declarations remain in `messages`. Every request carries the
complete historical `drop_message`/`reposition` schedule; retries and cloned
clients need no private mutable cache history. The serialized request digest
therefore includes the operations through the existing dispatch journal.

Configuration does not prove that an arbitrary server honors these extension
fields. The benchmark probes execution counters and refuses a server that ignores
them. The production adapter itself requires the host to qualify its endpoint.
AKV-specific counters are not remapped into Hearth's existing billing classes.

## Official implementation and policy compatibility

Upstream: [thu-nics/AKV](https://github.com/thu-nics/AKV), pinned for inspection and
comparison at `c567a429a058f1abce3b2879e69978b09e0fda4c`, Apache-2.0. The
prototype's Rust implementation is locally authored; the differential checker
imports the official pure `akv.agent` package from a separate source checkout.

```bash
git clone https://github.com/thu-nics/AKV /tmp/hearth-akv-upstream
git -C /tmp/hearth-akv-upstream checkout c567a429a058f1abce3b2879e69978b09e0fda4c
python3 experiments/akv-prototype/verify_upstream.py \
  --driver experiments/akv-prototype/driver/target/debug/hearth-akv-prototype-driver \
  --upstream /tmp/hearth-akv-upstream \
  --output /tmp/hearth-akv-upstream-policy.json
```

The check compares 52 complete history prefixes, including parallel tool batches,
against an **explicit custom official policy** matching this prototype's
result-count and reposition rules. It is not a claim of equivalence to AKV's
built-in default settings. Only omitted versus empty operation fields are
normalized. The official policy rejects incomplete parallel batches; Hearth's
transformer leaves pending batches intact. The benchmark dispatches only complete
batches, so it does not send those partial histories to the server.

## Run the matched inference comparison later

The official revision requires Linux, Python 3.12 and a compatible NVIDIA CUDA
GPU. Its reposition kernel explicitly requires CUDA tensors; the CPU planning
kernels do not provide CPU model inference. This Mac's CPU/Metal and ordinary
llama.cpp cannot execute that path. See the retained hardware evidence.

On an appropriate GPU host, install the pinned upstream source with its source
dependencies, following its README. A source-aware setup is:

```bash
cd /path/to/AKV
git checkout c567a429a058f1abce3b2879e69978b09e0fda4c
uv sync --no-dev
uv run python -m akv.system.launch_server \
  --model-path /path/to/a-supported-coding-model \
  --page-size 1 --attention-backend triton --port 8000
```

These Linux installation/server commands were **not executed here**. GPU/driver
compatibility, model fit and server startup remain to be qualified. Qwen3-0.6B is
upstream's documented tiny smoke model; it is not a credible coding-quality
benchmark model. Use a capable supported model for the real comparison. Never
substitute a different model for the OptChat arm.

With that endpoint reachable, from the Hearth repository:

```bash
bash experiments/akv-prototype/run.sh run \
  --base-url http://127.0.0.1:8000/v1 --model your-served-model \
  --output /tmp/hearth-akv-live-1 --repetitions 2
```

If needed, `AKV_API_KEY` supplies authorization without putting the key into
artifacts. Use a trusted endpoint. A remote endpoint receives the generated
benchmark code and transcripts. The runner uses three freshly created standard
library Python repositories: a currency ledger, dependency planner and workspace
index. Each has six sequential feature requests and six fixed acceptance tests.
They are small staged workloads, not SWE-bench or a production coding benchmark.
The test process executes generated Python locally, in a scratch directory;
this prototype is not an OS security sandbox.

Both arms use the same endpoint/model, task source, feature sequence, tool schema,
temperature, seed, output cap and step cap. The order alternates between
repetitions. Execution is serial, with shared server cache and no cache flush;
record that condition when interpreting latency. Each arm gets a fresh task
directory. Graders are outside the agent's write seam and compile current source
directly, avoiding stale-bytecode false passes.

- **OptChat:** actual `Tree::plan/request/line_from_reply/resolve/render`, with
  model-generated summaries and their full calls/usage included. The memory view
  is frozen within each feature-request turn, matching Hearth's turn boundary.
- **AKV:** full append-only wire transcript plus the exported adapter policy.
- **Common tools:** file listing/read/write, acceptance checks and retrieval of
  original journal entries. `read_history` is a small shared retrieval seam,
  rather than Hearth Control's full zoom tool surface.
- **Reasoning:** AKV preserves returned `reasoning_content`; OptChat's journal
  summarizes public replies/tool declarations, matching this prototype's memory
  log. This compares the complete memory paths, including that difference; a
  future result must not be attributed solely to cache-kernel operations.

The live view budget defaults to OptChat's actual 128,000 bytes. `--view-bytes`
can lower it for a scaled experiment, which must be labeled as such. A run counts
as exercising long context only if OptChat folds and the AKV arm schedules a
drop. The command exits nonzero when a model run fails or that condition is not
met. Finishing an easy task quickly is not evidence of long-context improvement.

`results.json` and per-arm artifacts preserve exact request bodies/hashes,
responses, raw usage, elapsed request times, compressor calls, journal entries,
acceptance output, limits and task hashes. They distinguish inference attempted,
observed responses and failed capability checks. Unknown usage remains unknown.
Dollar cost stays null: the prototype has no invented prices or mapping from
logical/dropped/repositioned tokens into provider billing. Price those fields
only after qualifying the chosen server's accounting contract.

## Evidence and next steps

See [the verification receipt](../../docs/verification/akv-prototype-2026-10-25/README.md)
for exact checks, initial failures, removed-guard proofs and fixture results.
No claims of faster inference, better task accuracy or cheaper operation are made.

Before production integration: qualify one real model/server and this matched
comparison; choose provider capability/configuration semantics; connect an
append-only request projection and cache-operation provenance to Control;
qualify restart/model-switch behavior and accounting. These are follow-up work,
not hidden dependencies of running the isolated prototype.
