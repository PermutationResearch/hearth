# OptChat, raw retrieval and hybrid memory benchmark

This experiment compares three memory paths on identical frozen histories and
question cutoffs. The first measured corpus is **labeled synthetic fixtures**, as
requested by the owner. It is not an export of real Hearth conversations, a
production ranking, or a reproduction of RAW-RAG's paper scores.

## Run

Requirements: cached Cargo dependencies, Rust, Python 3.12+, a local Ollama reader
and embedding model, and a qualified local cross-encoder reranking endpoint.
The runner never downloads models or starts services automatically.

From the Hearth root:

```bash
bash experiments/memory-retrieval/run.sh test
python3 experiments/memory-retrieval/benchmark.py sample --output /tmp/memory-fixtures.json
bash experiments/memory-retrieval/run.sh run \
  --corpus /tmp/memory-fixtures.json --output /tmp/memory-default \
  --repetitions 3
python3 experiments/memory-retrieval/report.py /tmp/memory-default
```

The default OptChat view is the production **128,000 bytes**. The small fixtures
need a separately labeled scaled run to exercise tree merging:

```bash
bash experiments/memory-retrieval/run.sh run \
  --corpus /tmp/memory-fixtures.json --output /tmp/memory-scaled \
  --view-bytes 2048 --evidence-bytes 8192 --tool-budget-bytes 8192 \
  --repetitions 3
python3 experiments/memory-retrieval/report.py /tmp/memory-scaled
```

`HEARTH_MEMORY_TARGET_DIR` selects build output. Each result directory must be
new: existing requests and responses are never overwritten. `--limit N` selects
the first N questions for a pilot. Repetitions of a question reuse its
fixed compressor/index setup; they do not independently rerun compaction.

Default services:

- Ollama: `--ollama-url http://127.0.0.1:11434`, reader `qwen2.5:1.5b`, embedding
  `qwen3-embedding:0.6b`.
- Reranker: `--rerank-url http://127.0.0.1:18089/v1/rerank`, accepting
  `{query, documents, top_n}` and returning every original document index and
  a finite `relevance_score`.

Only loopback inference endpoints are accepted. A 1.5B reader is a harness smoke
model; scores must not be interpreted as capable-agent quality. The measurement
receipt records exact model hashes, service settings and qualification evidence.

## What each arm does

**OptChat:** the compiled driver uses the current production `hearth-optchat`
crate, its compressor prompts, `plan/request/line_from_reply/resolve/render`, and
default 512-byte nodes. It replays complete turns and freezes the view for each
question. The reader gets the production view documentation and `zoom`/`date`.
Leaf zoom uses the production 30,000-character head/tail cap. Compressor
length-stops are accepted, matching Control's `Model::complete` and tree line
bounding. Reader length-stops fail the case.

**Raw:** a flat dense index over original recorded text; cosine top-128 followed
by cross-encoder top-15. Whole selected windows are packed by relevance under the
evidence budget, then presented chronologically. No LLM summaries are indexed.
The reader can request original entry ranges with `read_history`.

**Hybrid:** the same frozen OptChat view plus raw retrieval packed into its
remaining evidence budget. Both retrieval tool surfaces are available.

All arms use the same reader, temperature 0, seed 0, 1,024-token answer allowance,
step cap, total initial-evidence cap and additional tool-evidence cap. Arm order
rotates by question and repetition. These are memory-path comparisons, including
their different retrieval tools, rather than identical-tool ablations.

Raw windows are **1,024 Unicode characters with 128-character overlap**, separated
at message boundaries. This is an explicit deviation from RAW-RAG's 256-token
cross-message windows. Every window retains source IDs, times and character
offsets. Partial windows never claim complete-message coverage. There is no
lexical fallback if embeddings or reranking fail.

The reader's 16,384-token context is protected by a conservative UTF-8 byte upper
bound, with template and output reserves. It refuses oversized requests instead
of allowing Ollama to silently truncate them. This is admission, not a tokenizer
estimate. Larger real histories may need a larger-context reader configuration;
do not simply relabel an oversized run as measured.

## Corpus and grading

`sample_corpus()` creates three coding histories with twelve questions total:
initial settings, corrected settings plus rationale, branch constraints, and
exact diagnostic identifiers. Every question has an exclusive completed-turn
cutoff. Future support, split turns, duplicate IDs and empty labels are refused.

Entries contain `text` (raw recorded evidence) and optional `memory_text` (the
production memory-log projection). The fixtures deliberately apply Hearth's
2,000-character tool-output cap to `memory_text`; the raw diagnostic remains
available in `text`. Therefore **source-retention** results are reported
separately from summary/compaction behavior. OptChat cannot recover evidence
already absent from its memory log, even with perfect zoom.

Grader-only labels never enter embeddings, summaries or reader requests.
`answer_exact` supplies accepted complete answers normalized for case and
punctuation. `answer_contains` records identifying values; if no exact answers
are supplied, their space-joined text is the sole accepted complete answer.
Substring presence alone is never answer correctness. The exact-answer metric
can reject valid paraphrases; it measures the prescribed fixture recall format,
not open-ended semantic judgment.

The final reply is `{answer: string, sources: string[]}`; nonnegative integer
source IDs are canonicalized to strings. Answer recall is independent from
citation-format compliance. Grounded recall needs
an accepted answer, at least one citation from every required evidence group,
and no unrelated citations. Unparseable answers, truncated replies and operational
failures receive zero and remain in the denominator. Invalid citations receive
zero grounding credit. Citation recall is also
reported separately. No LLM judge receives hidden labels.

For future organic histories, first establish a complete journal export and a
verified production projection, including predecessor chains and redactions.
Saved real-model scenario summaries are insufficient. This experiment does not
capture or reconstruct real conversations automatically.

## Cost, latency and evidence

Every request records its exact body/hash, response, raw usage, elapsed HTTP
time and outcome. Source hashes, corpus hash, limits, provenance, reranker
qualification and cache conditions are in `manifest.json`.

- Per-arm `online_seconds` includes query embedding, reranking, packing and all
  reader/tool steps. Latency medians use completed cases; failure counts remain
  visible.
- `setup_inclusive_seconds` adds replay/compression or index-building work for
  the relevant arm. **This is not independent cold-start latency:** shared
  services are not flushed. Setup is independent per question, and shared
  artifacts are charged logically to each arm; actual requests occur once.
- `actual-accounting.json` counts actual shared HTTP work once, including
  qualification and failed attempts. Per-arm accounting includes compressor,
  embedding, reranking and reader stages; unknown token usage stays flagged.
- Local model API spend is zero. Hardware, electricity, idle and storage costs
  are unknown. `--compute-usd-per-hour` optionally prices measured model-request
  wall time only; it does **not** establish total infrastructure cost.

`REPORT.md` and `comparison.json` report strict recall, grounding, citation recall,
format compliance, latency, stage usage and source-retention categories. A failed
setup affects only arms that require it; it cannot hide a raw-arm result or
silently drop a difficult question.

## Verification

```bash
bash experiments/memory-retrieval/run.sh test
python3 experiments/memory-retrieval/verify_regressions.py --output /tmp/memory-red-proofs
cargo clippy --manifest-path experiments/memory-retrieval/driver/Cargo.toml --locked --offline -- -D warnings
```

The tests drive the actual Rust core and check identical history cutoffs, no
future/gold leakage, strict answer grading, dense-to-rerank promotion, source
coverage, chronology, invalid endpoint refusal and all-stage accounting. Removed
guard proofs run in temporary copies and retain green/red logs.

Design references: [RAW-RAG](https://arxiv.org/pdf/2610.30755),
[Qwen reranker scoring](https://huggingface.co/Qwen/Qwen3-Reranker-0.6B), and the
[qualified GGUF conversion](https://huggingface.co/Voodisss/Qwen3-Reranker-0.6B-GGUF-llama_cpp).
