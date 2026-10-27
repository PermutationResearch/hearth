import copy
import json
import os
from pathlib import Path
import tempfile
from types import SimpleNamespace
import unittest

from benchmark import run, summarize
from corpus import grade, sample_corpus, validate
from endpoints import Services, accounting
from retrieval import build_chunks, build_index, pack, search


class CorpusTests(unittest.TestCase):
    def test_future_gold_and_partial_turn_cutoffs_are_rejected(self):
        corpus = sample_corpus()
        question = corpus["histories"][0]["questions"][0]
        question["evidence_groups"] = [["2"]]
        with self.assertRaisesRegex(ValueError, "gold evidence"):
            validate(corpus)
        corpus = sample_corpus()
        corpus["histories"][0]["questions"][0]["through"] = 1
        with self.assertRaisesRegex(ValueError, "splits a turn"):
            validate(corpus)

    def test_correct_answer_needs_all_supporting_groups_and_no_spurious_citations(self):
        question = {"answer_contains": ["changed", "because"], "evidence_groups": [["1"], ["2", "3"]]}
        self.assertFalse(grade({"answer": "changed because", "sources": ["1"]}, question)["grounded_correct"])
        self.assertTrue(grade({"answer": "changed because", "sources": ["1", "3"]}, question)["grounded_correct"])
        self.assertFalse(grade({"answer": "changed because", "sources": ["1", "3", "8"]}, question)["grounded_correct"])

    def test_sample_is_explicitly_synthetic_and_keeps_raw_middle(self):
        corpus = sample_corpus()
        self.assertEqual(corpus["provenance"]["kind"], "fixture")
        entry = corpus["histories"][0]["entries"][4]
        self.assertIn("billing-repair-73", entry["text"])
        self.assertNotIn("billing-repair-73", entry["memory_text"])

    def test_wrong_polarity_and_embedded_gold_words_do_not_pass(self):
        corpus = sample_corpus()
        constraint = corpus["histories"][0]["questions"][2]
        self.assertFalse(grade({"answer": "Push to main", "sources": ["2"]}, constraint)["answer_correct"])
        corrected = corpus["histories"][0]["questions"][1]
        wrong = "Do not use half-up; retain half-even, because " + corrected["answer_contains"][1]
        self.assertFalse(grade({"answer": wrong, "sources": ["2"]}, corrected)["answer_correct"])

    def test_numeric_source_ids_are_canonical_and_answer_quality_is_independent(self):
        question = {"answer_contains": ["blue"], "evidence_groups": [["0"]]}
        self.assertTrue(grade({"answer": "blue", "sources": [0]}, question)["grounded_correct"])
        malformed = grade({"answer": "blue", "sources": False}, question)
        self.assertTrue(malformed["answer_correct"])
        self.assertFalse(malformed["grounded_correct"])
        self.assertFalse(grade({"answer": "blue", "sources": [0, "0"]}, question)["format_valid"])


class RetrievalTests(unittest.TestCase):
    def test_reranker_can_promote_a_lower_dense_candidate(self):
        entries = [{"id": str(i), "kind": "user", "at": i, "text": text}
                   for i, text in enumerate(("wrong", "right", "distractor"))]
        chunks = build_chunks(entries)
        index = build_index(chunks, lambda _: [[1, 0], [.8, .2], [0, 1]])
        ranked = search("question", index, lambda _: [[1, 0]], lambda q, docs: [.1, .9], 2, 1)
        self.assertEqual(ranked["selected"][0]["source_ids"], ["1"])
        self.assertEqual(len(ranked["candidates"]), 2)

    def test_partial_windows_do_not_claim_complete_source_coverage(self):
        chunks = build_chunks([{"id": "0", "kind": "user", "at": 0, "text": "abcdefghij"}], 6, 2)
        self.assertEqual(pack(chunks[:1], 1000)["complete_source_ids"], [])
        self.assertEqual(pack(chunks, 1000)["complete_source_ids"], ["0"])
        self.assertEqual(pack(chunks, 0)["source_ids"], [])

    def test_chronology_restored_after_relevance_selection(self):
        chunks = build_chunks([{"id": str(i), "kind": "user", "at": i, "text": str(i)} for i in range(3)])
        packed = pack([chunks[2], chunks[0]], 1000)
        self.assertLess(packed["text"].index("[0]"), packed["text"].index("[2]"))

    def test_bad_embeddings_or_reranker_scores_fail_instead_of_fallback(self):
        chunks = build_chunks([{"id": "0", "kind": "user", "at": 0, "text": "x"}])
        with self.assertRaises(ValueError):
            build_index(chunks, lambda _: [[float("nan")]])
        index = build_index(chunks, lambda _: [[1, 0]])
        with self.assertRaises(ValueError):
            search("q", index, lambda _: [[1]], lambda *_: [0])
        with self.assertRaises(ValueError):
            search("q", index, lambda _: [[1, 0]], lambda *_: [])


class AccountingTests(unittest.TestCase):
    def test_compressor_length_stop_matches_production_but_reader_refuses_it(self):
        class Truncated(Services):
            def post(self, *args):
                self.calls.append({"status": "ok"})
                return {"done_reason": "length", "message": {"content": "summary"}}
        services = Truncated("local", "local", "reader", "embedding")
        self.assertEqual(services.chat([], "compressor")["content"], "summary")
        with self.assertRaisesRegex(ValueError, "truncated"):
            services.chat([], "reader")

    def test_all_stages_and_failed_attempts_count_and_missing_cost_stays_unknown(self):
        calls = [{"stage": "compressor", "status": "ok", "seconds": 2,
                  "response": {"prompt_eval_count": 10, "eval_count": 3}},
                 {"stage": "rerank", "status": "ok", "seconds": 1,
                  "response": {"usage": {"prompt_tokens": 20}}},
                 {"stage": "reader", "status": "failed", "seconds": 4}]
        result = accounting(calls)
        self.assertEqual(result["request_seconds"], 7)
        self.assertEqual(result["stages"]["rerank"]["input_tokens"], 20)
        self.assertEqual(result["stages"]["reader"]["failed"], 1)
        self.assertIsNone(result["total_cost_usd"])
        self.assertAlmostEqual(accounting(calls, 1)["total_cost_usd"], 7 / 3600)

    def test_constant_reranker_is_refused(self):
        class Constant(Services):
            def rerank(self, query, texts):
                return [0.5, 0.5]
        with self.assertRaisesRegex(ValueError, "qualification failed"):
            Constant("local", "local", "reader", "embed").qualify()

    def test_failed_cases_remain_in_accuracy_denominator(self):
        rows = [{"arm": arm, "status": "failed", "online_seconds": 1,
                 "setup_inclusive_seconds": 1, "setup_inclusive_accounting": {"total_cost_usd": None}}
                for arm in ("optchat", "raw", "hybrid")]
        result = summarize(rows, "fixture")
        self.assertEqual(result["status"], "incomplete")
        self.assertEqual(result["arms"]["raw"]["answer_accuracy"], 0)


class RealCoreIntegration(unittest.TestCase):
    def test_three_arms_use_identical_visible_histories_without_gold_in_requests(self):
        driver = os.environ.get("HEARTH_MEMORY_DRIVER")
        self.assertTrue(driver and Path(driver).exists(), "run through run.sh test to build the real OptChat core")
        class Fake:
            calls = []
            def qualify(self):
                return {"relevant_score": 1, "irrelevant_score": 0}
            def embed(self, texts):
                return [[1, .5] for _ in texts]
            def rerank(self, query, texts):
                return list(range(len(texts)))
            def chat(self, messages, stage="reader", tools=None):
                wire = json.dumps(messages)
                if "answer_contains" in wire or "evidence_groups" in wire or "FUTURE_SECRET" in wire:
                    raise AssertionError("gold or future evidence leaked")
                return {"role": "assistant", "content": '{"answer":"blue","sources":["0"]}'}
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            data = {"version": 1, "provenance": {"kind": "fixture"}, "histories": [{
                "id": "tiny", "entries": [
                    {"id": "0", "kind": "user", "at": 1, "turn": 0, "text": "The color is blue."},
                    {"id": "1", "kind": "user", "at": 2, "turn": 1, "text": "FUTURE_SECRET"}],
                "questions": [{"id": "q", "query": "What color?", "through": 1,
                               "answer_contains": ["blue"], "evidence_groups": [["0"]]}]}]}
            source = root / "corpus.json"
            source.write_text(json.dumps(data))
            args = SimpleNamespace(corpus=str(source), output=str(root / "result"),
                driver=driver, view_bytes=4096, evidence_bytes=8192, chunk_chars=1024,
                overlap_chars=128, candidates=128, top_k=15, repetitions=1, steps=3,
                tool_chars=30000, tool_budget_bytes=40000, compute_usd_per_hour=None, limit=0)
            result = run(args, Fake())
            self.assertEqual(result["status"], "complete")
            records = [json.loads(path.read_text()) for path in (root / "result").glob("case-*.json")]
            self.assertEqual(len({row["visible_sha256"] for row in records}), 1)
            self.assertTrue(all(row["grade"]["grounded_correct"] for row in records))


if __name__ == "__main__":
    unittest.main()
