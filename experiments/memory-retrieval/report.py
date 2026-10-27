#!/usr/bin/env python3
"""Render frozen benchmark records without new inference or changing evidence."""

import argparse
import json
from pathlib import Path
import statistics
import hashlib

from corpus import grade, load
from endpoints import digest


def aggregate(rows):
    if not rows:
        return None
    valid = [row for row in rows if row["status"] == "ok"]
    stages = {}
    for row in rows:
        for name, stage in row["setup_inclusive_accounting"]["stages"].items():
            target = stages.setdefault(name, {"calls": 0, "input_tokens": 0, "output_tokens": 0, "seconds": 0.0, "usage_complete": True})
            for key in ("calls", "input_tokens", "output_tokens", "seconds"):
                target[key] += stage[key]
            target["usage_complete"] = target["usage_complete"] and stage.get("usage_complete", False)
    return {"n": len(rows), "completed": len(valid),
            "exact_answer_recall": sum(row.get("grade", {}).get("answer_correct", False) for row in rows) / len(rows),
            "grounded_recall": sum(row.get("grade", {}).get("grounded_correct", False) for row in rows) / len(rows),
            "citation_recall": statistics.mean(row.get("grade", {}).get("citation_recall", 0) for row in rows),
            "valid_format": sum(row.get("grade", {}).get("format_valid", False) for row in rows) / len(rows),
            "median_online_seconds": statistics.median(row["online_seconds"] for row in valid) if valid else None,
            "mean_setup_inclusive_seconds": statistics.mean(row["setup_inclusive_seconds"] for row in rows),
            "provider_api_usd": sum(row["setup_inclusive_accounting"]["provider_api_usd"] for row in rows),
            "stages": stages}


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("run", type=Path)
    parser.add_argument("--corpus", type=Path, help="regrade frozen responses with the current validated grader")
    args = parser.parse_args()
    manifest = json.loads((args.run / "manifest.json").read_text())
    rows = [json.loads(path.read_text()) for path in sorted(args.run.glob("case-*.json"))]
    grading = None
    if args.corpus:
        corpus = load(args.corpus)
        if digest(corpus) != manifest["corpus_sha256"]:
            raise ValueError("regrading requires the exact frozen corpus, including its original labels")
        questions = {(history["id"], question["id"]): question for history in corpus["histories"] for question in history["questions"]}
        for row in rows:
            if row["status"] == "ok":
                row["grade"] = grade(row.get("reply"), questions[row["history"], row["question"]])
        grading = {"grader_sha256": hashlib.sha256((Path(__file__).parent / "corpus.py").read_bytes()).hexdigest(),
                   "corpus_sha256": hashlib.sha256(args.corpus.read_bytes()).hexdigest(),
                   "note": "Frozen responses regraded consistently; original requests and per-case records preserved."}
    result = {"all": {}, "by_category": {}}
    result["grading"] = grading
    for arm in ("optchat", "raw", "hybrid"):
        result["all"][arm] = aggregate([row for row in rows if row["arm"] == arm])
        for category in sorted({row["category"] for row in rows}):
            result["by_category"].setdefault(category, {})[arm] = aggregate(
                [row for row in rows if row["arm"] == arm and row["category"] == category])
    (args.run / "comparison.json").write_text(json.dumps(result, indent=2) + "\n")
    lines = ["# Fixture benchmark measurement", "",
             f"Corpus: **{manifest['provenance']['kind']}**. Run status: **{manifest['status']}**.", "",
             "Exact answers use the frozen accepted-answer rubric, normalized for case and punctuation.",
             "Numeric source IDs are canonicalized to strings; answer recall is scored independently from citation-format compliance.",
             "Grounded recall additionally requires every supporting source group and no unrelated citations.",
             "Failures and unparseable answers receive zero; invalid citations receive zero grounding credit. Latency medians use completed calls.", "",
             "| Arm | Completed | Exact answer recall | Grounded recall | Citation recall | Median query s | Mean setup + query s | Model API USD |",
             "| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: |"]
    for arm, item in result["all"].items():
        if not item:
            continue
        median = f"{item['median_online_seconds']:.3f}" if item["median_online_seconds"] is not None else "unknown"
        lines.append(f"| {arm} | {item['completed']}/{item['n']} | {item['exact_answer_recall']:.1%} | {item['grounded_recall']:.1%} | {item['citation_recall']:.1%} | {median} | {item['mean_setup_inclusive_seconds']:.3f} | {item['provider_api_usd']:.2f} |")
    lines.extend(["", "These are local model API charges. Hardware, electricity, storage and idle costs are unpriced; total infrastructure cost is unknown.",
                  "Setup is replayed independently for each question and logically charged to each relevant arm. Actual shared calls are retained once in requests.json.",
                  "No service cache was flushed. Setup-inclusive latency is not an independent cold-start measurement.",
                  "The source-retention category deliberately puts the answer outside the production memory log's tool-output cap; it is separate from summary/compaction quality.",
                  "This small-model fixture run validates the experiment and does not rank production Hearth memory systems.", ""])
    (args.run / "REPORT.md").write_text("\n".join(lines))
    print("\n".join(lines))


if __name__ == "__main__":
    main()
