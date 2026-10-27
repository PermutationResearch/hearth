# Fixture benchmark measurement

Corpus: **fixture**. Run status: **incomplete**.

Exact answers use the frozen accepted-answer rubric, normalized for case and punctuation.
Numeric source IDs are canonicalized to strings; answer recall is scored independently from citation-format compliance.
Grounded recall additionally requires every supporting source group and no unrelated citations.
Failures and unparseable answers receive zero; invalid citations receive zero grounding credit. Latency medians use completed calls.

| Arm | Completed | Exact answer recall | Grounded recall | Citation recall | Median query s | Mean setup + query s | Model API USD |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| optchat | 12/12 | 8.3% | 0.0% | 0.0% | 4.113 | 62.261 | 0.00 |
| raw | 8/12 | 16.7% | 8.3% | 16.7% | 7.764 | 37.810 | 0.00 |
| hybrid | 9/12 | 25.0% | 16.7% | 25.0% | 18.561 | 81.037 | 0.00 |

These are local model API charges. Hardware, electricity, storage and idle costs are unpriced; total infrastructure cost is unknown.
Setup is replayed independently for each question and logically charged to each relevant arm. Actual shared calls are retained once in requests.json.
No service cache was flushed. Setup-inclusive latency is not an independent cold-start measurement.
The source-retention category deliberately puts the answer outside the production memory log's tool-output cap; it is separate from summary/compaction quality.
This small-model fixture run validates the experiment and does not rank production Hearth memory systems.
