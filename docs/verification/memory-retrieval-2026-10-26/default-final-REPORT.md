# Fixture benchmark measurement

Corpus: **fixture**. Run status: **incomplete**.

Exact answers use the frozen accepted-answer rubric, normalized for case and punctuation.
Numeric source IDs are canonicalized to strings; answer recall is scored independently from citation-format compliance.
Grounded recall additionally requires every supporting source group and no unrelated citations.
Failures and unparseable answers receive zero; invalid citations receive zero grounding credit. Latency medians use completed calls.

| Arm | Completed | Exact answer recall | Grounded recall | Citation recall | Median query s | Mean setup + query s | Model API USD |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| optchat | 12/12 | 8.3% | 8.3% | 33.3% | 1.211 | 23.969 | 0.00 |
| raw | 12/12 | 41.7% | 8.3% | 58.3% | 7.031 | 7.447 | 0.00 |
| hybrid | 11/12 | 25.0% | 0.0% | 33.3% | 7.063 | 31.093 | 0.00 |

These are local model API charges. Hardware, electricity, storage and idle costs are unpriced; total infrastructure cost is unknown.
Setup is replayed independently for each question and logically charged to each relevant arm. Actual shared calls are retained once in requests.json.
No service cache was flushed. Setup-inclusive latency is not an independent cold-start measurement.
The source-retention category deliberately puts the answer outside the production memory log's tool-output cap; it is separate from summary/compaction quality.
This small-model fixture run validates the experiment and does not rank production Hearth memory systems.
