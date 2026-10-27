# Memory benchmark fixture run — 2026-10-26

Implemented the [three-arm benchmark](../../../experiments/memory-retrieval/README.md)
and ran the owner's chosen **labeled fixtures**, not organic conversations.
Three histories, twelve questions, one reader repetition per question and arm;
two budget profiles, **72 attempted arm cases** total. No production memory
change is promoted by this result.

Source base: Hearth `dfb9f0f2fe8be6d3eb51b63074f5bb20067b842a`. The implementation
was developed in an isolated `codex/memory-retrieval-benchmark` checkout. Each
run records source-file hashes and the frozen corpus hash. Before integration,
the primary checkout had advanced to `5bb444c`; its diff from the source base
does not change the OptChat core, production projection, model client, root
Cargo manifest or commit-check configuration inspected for this experiment.

## Measured results

The reader was cached Qwen2.5 1.5B Q4_K_M, the embedder Qwen3 Embedding 0.6B
Q8_0, and the reranker a qualified Qwen3 Reranker 0.6B Q8_0 conversion.
[Model hashes and host](hardware-models.json),
[reranker inference qualification](reranker-qualification.json).

Production-default OptChat view: **128,000 bytes**. The fixture does not force
tree merges at this budget. [Detailed report](default-final-REPORT.md).

| Arm | Completed | Exact answer recall | Citation-grounded recall | Median query seconds | Mean setup + query seconds |
| --- | ---: | ---: | ---: | ---: | ---: |
| OptChat | 12/12 | 8.3% | 8.3% | 1.211 | 23.969 |
| Raw retrieval + reranking | 12/12 | 41.7% | 8.3% | 7.031 | 7.447 |
| Hybrid | 11/12 | 25.0% | 0.0% | 7.063 | 31.093 |

Scaled OptChat view: **2,048 bytes**, common initial-evidence cap 8,192 bytes.
Nine of twelve OptChat/hybrid cases exercise tree merging. This profile is
explicitly a scaled stress experiment. [Detailed report](scaled-final-REPORT.md).

| Arm | Completed | Exact answer recall | Citation-grounded recall | Median query seconds | Mean setup + query seconds |
| --- | ---: | ---: | ---: | ---: | ---: |
| OptChat | 12/12 | 8.3% | 8.3% | 0.864 | 19.363 |
| Raw retrieval + reranking | 12/12 | 41.7% | 8.3% | 4.810 | 5.948 |
| Hybrid | 12/12 | 33.3% | 0.0% | 6.318 | 25.417 |

**Cost:** total measured local model API spend was **USD 0.00**. Total
infrastructure cost is unknown: hardware, electricity, idle and storage were
not priced. The optional compute-rate flag prices only measured model-request
time, not full infrastructure.

| Actual shared HTTP work | Calls | Reported prompt tokens | Reported output tokens | Request seconds |
| --- | ---: | ---: | ---: | ---: |
| Default profile | 172 | 243,611 | 13,142 | 475.507 |
| Scaled profile | 169 | 229,346 | 11,938 | 367.169 |

These counters include compression, embedding, reranking, reading and endpoint
qualification. Per-arm setup is logically charged to each arm that needs it;
actual shared setup calls occur once. Setup is replayed independently per
question, rather than amortized over a continuously running production thread.
Services were warm/shared and were not cache-flushed. Setup-inclusive latency
is **not** an independent cold-start measurement. Both profiles ran serially.

## What the evidence supports

The harness can execute all three paths, account for their stages, preserve
identical history cutoffs and exercise the actual OptChat merge path. Raw
retrieval produced more exact answers in this tiny-reader fixture pilot;
OptChat had lower median query latency. Grounding was poor across all arms.
This does not establish a production memory winner or reproduce RAW-RAG's scores.

The `source-retention` questions deliberately place a diagnostic outside
Hearth's production 2,000-character memory-log tool-output cap. Their category
is separate in the comparison JSON; they cannot diagnose summary quality alone.
All three arms scored zero exact recall on this category in these runs. The
small reader also failed every update-and-rationale exact-answer case.

The default profile has **one failed hybrid response**, because it reached its
generation limit. Its status is `incomplete`, exit 1, and that case stays in the
accuracy denominator. The scaled profile completed 36/36 arm cases, exit 0.
Both are experimental measurements, not release gates.

Post-run grading canonicalizes numeric citation IDs and scores factual recall
separately from citation-format compliance. It was applied uniformly to frozen
default responses using the exact original corpus and labels. Original per-case
grades and request/response evidence are preserved; the authoritative corrected
scores are in `comparison.json` and `REPORT.md`. The scaled run already used
this grader. A later metadata-only fix prevents raw-arm records from claiming
OptChat compaction; it does not change inference requests or costs.

## Validation

- **Passed:** 14 Python tests, including integration through the compiled
  production OptChat core; exact-answer polarity, numeric IDs, future/gold
  exclusion, source spans, reranking, chronology and all-stage accounting.
- **Passed:** 6 removed-guard proofs, each green intact and red when mutated.
  [Results and source hashes](regression-proofs/results.json).
- **Passed:** scoped driver strict Clippy; driver Rust formatting; Python AST
  syntax for all eight Python files; staged source whitespace checks.
- **Passed:** HSM shared-tree doctor (0 fatal, 0 warning) and red-squigglies.
  These check the parent workspace and do not qualify the Hearth application.
- **Not run:** full Hearth workspace/Control/database tests, production-history
  exports, hosted inference, deployment or push. The experiment changes no
  production crate or model configuration.

Final staged hooks use the repository wrapper, with the installed pre-commit
directory added to PATH. No hook was bypassed or weakened:

| Hook | Result |
| --- | --- |
| Merge conflicts | Passed |
| Case conflicts | Passed |
| Added large files | Passed |
| YAML | Skipped — no applicable files |
| TOML | Passed |
| JSON | Passed |
| ShellCheck | Passed |
| Gitleaks staged scan | Passed |
| Per-file rustfmt | Passed |
| Guarded-table columns | Skipped — no migrations |
| Migration numbers | Skipped — no migrations |
| Configuration-eval verdict | Skipped — no production configuration receipts |

## Retained failures and reproduction

The cached original reranker returned uniform scores and was excluded. The
corrected conversion passed relevant/irrelevant, swapped-order and second-topic
probes. Early previews also exposed compressor stop handling and grader defects;
their dispositions and actual accounting are retained in
[preview-failures.json](preview-failures.json) and [papercuts.md](papercuts.md).
The compiler reported an unavailable ra-jit daemon and fell back to rustc;
the driver built and the integration tests executed successfully.

Use the [frozen fixtures](fixtures.json) with the documented run commands. Full
model requests, responses, raw usage, per-case records and manifests are in
`default-final-evidence.tar.gz` and `scaled-final-evidence.tar.gz`.
[evidence-manifest.json](evidence-manifest.json) contains archive and per-file
SHA256 hashes. Extract into a new directory; the benchmark refuses existing
output directories. Temporary benchmark reranker processes were stopped and
the task-loaded Ollama models were unloaded after measurement.
