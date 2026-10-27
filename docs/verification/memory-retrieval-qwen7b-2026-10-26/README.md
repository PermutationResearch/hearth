# Stronger-reader fixture rerun — initiated 2026-10-26

Reran the same three labeled Hearth histories and twelve questions with **Qwen2.5 7B Q4_K_M**, replacing Qwen2.5 1.5B Q4_K_M. Both budget profiles attempted all three arms: **72 arm cases**, one repetition each. The [original fixture run](../memory-retrieval-2026-10-26/README.md) and its labels are unchanged. This is synthetic-fixture evidence, not a production-history evaluation.

The harness uses the selected reader for **compression as well as answering**. Both roles therefore changed to 7B; this measures the whole path and is not a reader-only ablation. The published harness and OptChat source are unchanged. Source revision during inference: `168c9e53fddc23ed44d1d4e80a095c2aa2d0800d`.

## Quality and latency

**Parsed answer** is the unchanged primary rubric: an accepted exact answer in a parsed answer object. **Exact answer text** is a clearly separate, post-hoc diagnostic that also accepts a bare whole-answer string against the same frozen exact labels. Neither metric uses substring matches or an LLM judge. Failed cases score zero and stay in the denominator. **Gold citation match** additionally requires all labeled evidence groups and no citation outside the labeled set; it is strict label compliance, not an independent judgment that every extra citation is unsupported.

Query medians below use completed cases only, including completed wrong or unparseable answers. Setup + query means include all twelve attempts, including failures. These statistics have different populations; the JSON also retains medians over all attempts.

### Production-default budget

OptChat view 128,000 bytes, initial evidence 160,000 bytes, tool budget 40,000 bytes. No tree merges occurred.

| Arm | Completed | Parsed answer | Exact answer text | Gold citation match | Median query s | Mean setup + query s |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| OptChat | 9/12 | 1/12 | 5/12 | 0/12 | 1.839 | 66.500 |
| Raw retrieval + reranking | 8/12 | 2/12 | 4/12 | 1/12 | 17.655 | 41.307 |
| Hybrid | 9/12 | 3/12 | 9/12 | 2/12 | 19.424 | 77.704 |

Comparison with the prior 1.5B run, applying the supplemental exact-text rule uniformly to both readers:

| Arm | Parsed answer, 1.5B → 7B | Exact answer text, 1.5B → 7B | Median query s, 1.5B → 7B | Mean setup + query s, 1.5B → 7B |
| --- | ---: | ---: | ---: | ---: |
| OptChat | 1/12 → 1/12 | 3/12 → 5/12 | 1.211 → 1.839 | 23.969 → 66.500 |
| Raw retrieval + reranking | 5/12 → 2/12 | 5/12 → 4/12 | 7.031 → 17.655 | 7.447 → 41.307 |
| Hybrid | 3/12 → 3/12 | 5/12 → 9/12 | 7.063 → 19.424 | 31.093 → 77.704 |

[Unchanged primary report](default-7b-REPORT.md), [per-case diagnostics](default-7b-diagnostic.json).

### Scaled compaction stress budget

OptChat view 2,048 bytes, initial evidence 8,192 bytes, tool budget 8,192 bytes. Nine of twelve cases in each OptChat/hybrid arm exercise tree merging; raw has no compaction.

| Arm | Completed | Parsed answer | Exact answer text | Gold citation match | Median query s | Mean setup + query s |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| OptChat | 12/12 | 1/12 | 5/12 | 0/12 | 4.113 | 62.261 |
| Raw retrieval + reranking | 8/12 | 2/12 | 4/12 | 1/12 | 7.764 | 37.810 |
| Hybrid | 9/12 | 3/12 | 8/12 | 2/12 | 18.561 | 81.037 |

Comparison with the prior 1.5B run, applying the supplemental exact-text rule uniformly to both readers:

| Arm | Parsed answer, 1.5B → 7B | Exact answer text, 1.5B → 7B | Median query s, 1.5B → 7B | Mean setup + query s, 1.5B → 7B |
| --- | ---: | ---: | ---: | ---: |
| OptChat | 1/12 → 1/12 | 3/12 → 5/12 | 0.864 → 4.113 | 19.363 → 62.261 |
| Raw retrieval + reranking | 5/12 → 2/12 | 5/12 → 4/12 | 4.810 → 7.764 | 5.948 → 37.810 |
| Hybrid | 4/12 → 3/12 | 4/12 → 8/12 | 6.318 → 18.561 | 25.417 → 81.037 |

[Unchanged primary report](scaled-7b-REPORT.md), [per-case diagnostics](scaled-7b-diagnostic.json).

## Cost and actual model work

**Measured local provider API charges: USD 0.00. Total infrastructure cost: unknown.** Hardware, electricity, download, storage, and idle time were not priced. No hosted model calls were made. Request seconds and token counters below cover all actual requests, including failures and endpoint qualification. Per-arm setup is logically charged to every arm that needs it, while the actual shared compression/index calls are counted once globally.

| Profile / reader | Actual calls | Reported input tokens | Reported output tokens | Model-request seconds |
| --- | ---: | ---: | ---: | ---: |
| default / 1.5B | 172 | 243,611 | 13,142 | 475.507 |
| default / 7B | 198 | 290,433 | 9,176 | 1539.171 |
| scaled / 1.5B | 169 | 229,346 | 11,938 | 367.169 |
| scaled / 7B | 174 | 242,401 | 8,538 | 1454.813 |

Stage attribution for the new 7B runs:

| Profile / stage | Calls | Failed requests | Input tokens | Output tokens | Request seconds |
| --- | ---: | ---: | ---: | ---: | ---: |
| default / compressor | 57 | 0 | 72,309 | 4,815 | 658.516 |
| default / embedding | 45 | 0 | 19,869 | 0 | 27.957 |
| default / reader | 71 | 1 | 107,709 | 4,361 | 748.103 |
| default / rerank | 25 | 0 | 90,546 | 0 | 104.595 |
| scaled / compressor | 57 | 0 | 70,116 | 4,815 | 683.737 |
| scaled / embedding | 45 | 0 | 19,869 | 0 | 31.179 |
| scaled / reader | 47 | 1 | 61,870 | 3,723 | 610.563 |
| scaled / rerank | 25 | 0 | 90,546 | 0 | 129.334 |

Compression and index setup are rebuilt independently for each question, rather than amortized over a continuously running thread. Both profiles ran serially with warm services, rotating arm order, and no cache flush. Setup-inclusive measurements are not independent cold starts. Qualification/model downloads before the measured runs are preserved separately and excluded from the run totals.

## Failures and interpretation

The **default** run attempted 36 cases and completed 26; it finished with manifest status `incomplete` and process exit 1. Its failures were:

- OptChat: 3 × reader step limit exceeded.
- Raw retrieval + reranking: 3 × request exceeds conservative reader context admission bound; 1 × truncated model response.
- Hybrid: 3 × request exceeds conservative reader context admission bound.

The **scaled** run attempted 36 cases and completed 29; it finished with manifest status `incomplete` and process exit 1. Its failures were:

- OptChat: none.
- Raw retrieval + reranking: 2 × tool evidence budget exceeded; refusing unequal context; 1 × truncated model response; 1 × request exceeds conservative reader context admission bound.
- Hybrid: 3 × request exceeds conservative reader context admission bound.

The exact-text diagnostic exposes correct bare answers that the required JSON protocol rejects. It does not restore missing citations, rescue failed/truncated requests, or grant paraphrase credit. Three adapter controls verify bare exact answers, refusal of opposite-polarity text, and consistency for valid JSON; all passed. Original per-case grades and responses remain untouched.

Both 7B profiles score zero on the three source-retention questions in every arm. Those questions deliberately place the target diagnostic outside Hearth’s 2,000-character memory-log tool-output cap. They evaluate retention plus access/protocol behavior, not summary quality alone. Raw and hybrid can access the original longer records, but repeated tool reads can exceed the unchanged conservative reader admission bound. Default OptChat instead exhausts five reader rounds on this category.

A manual trace audit found genuine reader mistakes as well as formatting failures: for example, default OptChat returned the stale billing setting despite the correction being visible. It also found tool-interface friction: the read-history schema does not advertise its enforced maximum of four records, and the model sometimes requests ten, receives a refusal, then retries. No prompts, limits, or tool contracts were adjusted during this comparison.

These measurements support a narrow conclusion about these frozen cases. Hybrid improves exact-answer text on both profiles, but formatting and operational failures prevent a clean production ranking. Twelve correlated fixture questions, one repetition, coupled compressor/reader changes, and strict exact-answer labels are insufficient for a general quality claim.

## Reproducibility and host limits

Apple M4, 16 GiB unified memory, macOS 26.5.1. During the default run the shared host reported only 12% free memory and 6,691 MiB swap used. No user applications were stopped. The larger model’s timing therefore includes resource pressure; it cannot be attributed solely to parameter count. The embedding model remains Qwen3 Embedding 0.6B Q8_0 and the qualified reranker remains Qwen3 Reranker 0.6B Q8_0.

The isolated Ollama server used official runtime 0.40.6 to match the prior run. The reader weights, runtime archive, embedding identity and reranker hash are retained in [metadata](metadata.json) and [model verification](model-verification.json). Earlier readiness attempts and their failures are retained in `readiness-probes.tar.gz`; their differing probe shapes do not establish a runtime regression. The final canary passed the actual five-round benchmark tool loop and the embedding/reranking qualification.

Fixture file SHA256: `4192de607df22507ab17273d177648a6dcf5cd837c4c37aeaf174c26c94d0ab9`. [Paired verification](paired-verification.json) checks all 36 case identities per profile, identical visible-history hashes and corpus hashes, and configuration differences limited to reader selection, endpoint and artifact paths. Temperature 0, seed 0, 16,384 reader context, 1,024 reader output tokens, 256 compressor output tokens, five reader rounds, 128 dense candidates, rerank top 15, 1,024-character chunks/128 overlap and all original budgets are unchanged. Runtime determinism is not assumed to be bitwise across executions.

Run from the Hearth repository; use a fresh output directory:

```sh
PYTHONDONTWRITEBYTECODE=1 python3 experiments/memory-retrieval/benchmark.py run \
  --corpus docs/verification/memory-retrieval-2026-10-26/fixtures.json \
  --output /path/to/new-default-7b \
  --driver /path/to/hearth-memory-benchmark-driver \
  --reader qwen2.5:7b --ollama-url http://127.0.0.1:18090 --repetitions 1
```

For the scaled profile, add `--view-bytes 2048 --evidence-bytes 8192 --tool-budget-bytes 8192`. Reranker endpoint is the unchanged default `http://127.0.0.1:18089/v1/rerank`. Re-render with `python3 experiments/memory-retrieval/report.py /path/to/run`. Supplemental diagnostics can be reproduced with the [retained adapter](compare_readers.py), `--fixtures`, `--input` (run directory or evidence archive), and `--output`; it imports the unchanged grader from the enclosing Hearth repository.

Full per-case records, HTTP requests/responses, usage and manifests are retained in the two `*-7b-evidence.tar.gz` archives. [Evidence manifest](evidence-manifest.json) records archive and member SHA256 hashes; every member was read back and verified. Keep the earlier evidence directory alongside this receipt to reproduce the baseline diagnostics.

## Validation

- **Passed this session:** 14 benchmark tests, including integration through the compiled production OptChat core, using `PYTHONDONTWRITEBYTECODE=1 HEARTH_MEMORY_TARGET_DIR=/private/tmp/hearth-memory-benchmark-target RUSTC_WRAPPER= bash experiments/memory-retrieval/run.sh test`. The unavailable ra-jit daemon triggered the documented rustc fallback; the driver built and the tests ran.
- **Passed:** paired case/history/config verification, three supplemental adapter controls, Python AST syntax, archive round-trip/hash validation. The raw evidence secret scan found no leaks across 19.71 MB; staged hook results are retained in `validation.json`.
- **Not rerun:** the prior six removed-guard proofs, strict driver Clippy, or full Hearth application checks. The harness, production Rust and production model configuration did not change. No deployment or hosted inference was performed.

Commit hook results and source integration qualification are recorded in `validation.json`. No hook is bypassed or weakened. Source integration changes documentation/evidence only; it does not update the running installation. The isolated models were unloaded and both task-owned servers were stopped; the original Ollama service was preserved.
