#!/usr/bin/env python3
"""Replay removed-guard proofs in disposable copies, preserving the real source."""

import argparse
import hashlib
import json
from pathlib import Path
import shutil
import subprocess
import sys
import tempfile


MUTANTS = [
    ("numeric-citations", "corpus.py", 'canonical = [str(x) for x in sources] if valid else []',
     'canonical = list(sources) if valid else []',
     "test_benchmark.CorpusTests.test_numeric_source_ids_are_canonical_and_answer_quality_is_independent"),
    ("wrong-polarity", "corpus.py", 'correct = normalized(response["answer"]) in [normalized(value) for value in exact]',
     'correct = all(value.casefold() in response["answer"].casefold() for value in question["answer_contains"])',
     "test_benchmark.CorpusTests.test_wrong_polarity_and_embedded_gold_words_do_not_pass"),
    ("future-gold", "corpus.py", 'x not in {str(i) for i in range(through)}', 'False',
     "test_benchmark.CorpusTests.test_future_gold_and_partial_turn_cutoffs_are_rejected"),
    ("reranker-order", "retrieval.py", '"rerank_score": score', '"rerank_score": 0',
     "test_benchmark.RetrievalTests.test_reranker_can_promote_a_lower_dense_candidate"),
    ("all-stage-cost", "endpoints.py", 'for call in calls:',
     'for call in calls:\n        if call["stage"] == "compressor":\n            continue',
     "test_benchmark.AccountingTests.test_all_stages_and_failed_attempts_count_and_missing_cost_stays_unknown"),
    ("reranker-qualification", "endpoints.py", 'if scores[0] <= scores[1]:', 'if False:',
     "test_benchmark.AccountingTests.test_constant_reranker_is_refused"),
]


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--output", required=True)
    args = parser.parse_args()
    output = Path(args.output)
    output.mkdir(parents=True, exist_ok=False)
    source = Path(__file__).parent
    results = []
    for name, filename, before, after, target in MUTANTS:
        with tempfile.TemporaryDirectory(prefix="hearth-memory-proof-") as temporary:
            work = Path(temporary)
            for path in source.glob("*.py"):
                shutil.copy2(path, work / path.name)
            original = (work / filename).read_text()
            if original.count(before) != 1:
                raise ValueError(f"{name}: mutation anchor changed")
            green = subprocess.run([sys.executable, "-m", "unittest", "-v", target],
                                   cwd=work, capture_output=True, text=True)
            (work / filename).write_text(original.replace(before, after))
            # Disable pyc reads: same-size edits must not reuse a green module.
            shutil.rmtree(work / "__pycache__", ignore_errors=True)
            red = subprocess.run([sys.executable, "-B", "-m", "unittest", "-v", target],
                                 cwd=work, capture_output=True, text=True)
            (output / f"{name}-green.log").write_text(green.stdout + green.stderr)
            (output / f"{name}-red.log").write_text(red.stdout + red.stderr)
            result = {"name": name, "source_sha256": hashlib.sha256(original.encode()).hexdigest(),
                      "green_exit": green.returncode, "red_exit": red.returncode,
                      "passed": green.returncode == 0 and red.returncode != 0 and "FAIL:" in red.stderr}
            results.append(result)
    (output / "results.json").write_text(json.dumps(results, indent=2) + "\n")
    print(json.dumps(results, indent=2))
    if not all(row["passed"] for row in results):
        raise SystemExit(1)


if __name__ == "__main__":
    main()
