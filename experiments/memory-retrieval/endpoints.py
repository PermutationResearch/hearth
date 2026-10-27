"""Audited HTTP calls and explicit cost accounting for the memory experiment."""

import hashlib
import json
import math
import time
import urllib.request


def digest(value):
    return hashlib.sha256(json.dumps(value, sort_keys=True).encode()).hexdigest()


class Services:
    def __init__(self, ollama_url, rerank_url, reader, embedding, timeout=180,
                 compute_usd_per_hour=None):
        self.ollama_url = ollama_url.rstrip("/")
        self.rerank_url = rerank_url
        self.reader = reader
        self.embedding = embedding
        self.timeout = timeout
        self.compute_usd_per_hour = compute_usd_per_hour
        self.calls = []

    def post(self, url, payload, stage):
        body = json.dumps(payload).encode()
        record = {"stage": stage, "url": url, "request": json.loads(body),
                  "request_sha256": digest(payload), "status": "pending"}
        self.calls.append(record)
        headers = {"Content-Type": "application/json"}
        started = time.perf_counter()
        try:
            request = urllib.request.Request(url, data=body, headers=headers)
            with urllib.request.urlopen(request, timeout=self.timeout) as response:
                value = json.load(response)
            record.update(response=value, status="ok")
            return value
        except Exception as error:
            record.update(status="failed", error=type(error).__name__ + ": " + str(error))
            raise
        finally:
            record["seconds"] = time.perf_counter() - started

    def chat(self, messages, stage="reader", tools=None):
        # Byte-level tokenizers cannot use more ordinary-text tokens than UTF-8
        # bytes. This deliberately conservative admission bound also reserves
        # space for template controls and generation; it is not a token estimate.
        visible_bytes = len(json.dumps({"messages": messages, "tools": tools}, ensure_ascii=False).encode())
        output_limit = 1024 if stage == "reader" else 256
        if visible_bytes + output_limit + 1024 > 16384:
            raise ValueError("request exceeds conservative reader context admission bound")
        payload = {"model": self.reader, "messages": messages, "stream": False,
                   "keep_alive": -1,
                   "options": {"temperature": 0, "seed": 0, "num_ctx": 16384,
                               "num_predict": output_limit}}
        if tools:
            payload["tools"] = tools
        result = self.post(self.ollama_url + "/api/chat", payload, stage)
        # Control's compressor.complete accepts length-limited text; the real
        # tree takes its first NODE_BYTES. Reader answers have a stricter seam.
        if result.get("done_reason") == "length" and stage == "reader":
            self.calls[-1].update(status="invalid", error="truncated model response")
            raise ValueError("truncated model response")
        message = result.get("message")
        if not isinstance(message, dict):
            raise ValueError("missing model message")
        return message

    def embed(self, texts):
        vectors = []
        for start in range(0, len(texts), 16):
            result = self.post(self.ollama_url + "/api/embed", {
                "model": self.embedding, "input": texts[start:start + 16],
                "truncate": False, "keep_alive": -1,
                "options": {"num_ctx": 4096}}, "embedding")
            batch = result.get("embeddings")
            if not isinstance(batch, list) or len(batch) != len(texts[start:start + 16]):
                raise ValueError("embedding endpoint returned the wrong batch size")
            vectors.extend(batch)
        return vectors

    def rerank(self, query, texts):
        result = self.post(self.rerank_url, {
            "query": query, "documents": texts, "top_n": len(texts)}, "rerank")
        rows = result.get("results", result.get("data"))
        if not isinstance(rows, list) or len(rows) != len(texts):
            raise ValueError("reranker must return every candidate with index and relevance_score")
        scores = [None] * len(texts)
        for row in rows:
            index, score = row.get("index"), row.get("relevance_score")
            if (type(index) is not int or not 0 <= index < len(texts)
                    or scores[index] is not None or type(score) not in (int, float)
                    or not math.isfinite(score)):
                raise ValueError("invalid or duplicate reranker score")
            scores[index] = score
        return scores

    def qualify(self):
        scores = self.rerank("What is the capital of France?", [
            "Paris is the capital of France.", "Bananas contain potassium."])
        if scores[0] <= scores[1]:
            raise ValueError("reranker qualification failed: relevant passage must score higher")
        return {"relevant_score": scores[0], "irrelevant_score": scores[1]}


def accounting(calls, compute_usd_per_hour=None):
    """Local HTTP API charges are zero; unpriced infrastructure remains unknown."""
    stages = {}
    for call in calls:
        item = stages.setdefault(call["stage"], {"calls": 0, "failed": 0, "seconds": 0.0,
                                               "input_tokens": 0, "output_tokens": 0,
                                               "usage_complete": True})
        item["calls"] += 1
        item["failed"] += call["status"] != "ok"
        item["seconds"] += call["seconds"]
        response = call.get("response", {})
        prompt = response.get("prompt_eval_count", response.get("usage", {}).get("prompt_tokens"))
        completion = response.get("eval_count", 0)
        if type(prompt) is int:
            item["input_tokens"] += prompt
            item["output_tokens"] += completion if type(completion) is int else 0
        else:
            item["usage_complete"] = False
    seconds = sum(row["seconds"] for row in stages.values())
    return {"stages": stages, "request_seconds": seconds,
            "provider_api_usd": 0.0, "billing": "local services; no API charge",
            "compute_usd_per_hour": compute_usd_per_hour,
            "total_cost_usd": (seconds * compute_usd_per_hour / 3600
                               if compute_usd_per_hour is not None else None),
            "cost_scope": "request wall time at configured compute rate; storage and idle time excluded"}
