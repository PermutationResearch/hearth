"""Dense retrieval, cross-encoder reranking and source-preserving packing."""

import math


def build_chunks(entries, chunk_chars=1024, overlap_chars=128):
    if type(chunk_chars) is not int or type(overlap_chars) is not int or not 0 <= overlap_chars < chunk_chars:
        raise ValueError("require 0 <= overlap_chars < chunk_chars")
    # Per-message windows keep speaker/time boundaries unambiguous. Source
    # offsets refer to original text, not the added search/render header.
    chunks = []
    for order, entry in enumerate(entries):
        text = entry["text"]
        for start in range(0, max(1, len(text)), chunk_chars - overlap_chars):
            end = min(start + chunk_chars, len(text))
            header = f'[{entry["id"]}] {entry["kind"]} at={entry["at"]} chars={start}:{end}\n'
            chunks.append({"id": f'{entry["id"]}:{start}:{end}', "order": order,
                           "text": header + text[start:end], "source_ids": [entry["id"]],
                           "source_spans": [{"id": entry["id"], "start": start,
                                             "end": end, "total_chars": len(text)}]})
            if end == len(text):
                break
    return chunks


def checked_vectors(vectors, count):
    if not isinstance(vectors, list) or len(vectors) != count:
        raise ValueError("embedding count mismatch")
    dimension = len(vectors[0]) if vectors else 0
    if not dimension:
        raise ValueError("empty embedding")
    for vector in vectors:
        if len(vector) != dimension or any(type(x) not in (int, float) or not math.isfinite(x) for x in vector):
            raise ValueError("embedding dimension mismatch or nonfinite component")
        if not any(vector):
            raise ValueError("zero embedding")
    return vectors


def build_index(chunks, embed):
    if not chunks:
        raise ValueError("cannot index empty history")
    vectors = checked_vectors(embed([chunk["text"] for chunk in chunks]), len(chunks))
    return {"chunks": chunks, "vectors": vectors}


def search(query, index, embed, rerank, candidates=128, top_k=15):
    if type(candidates) is not int or type(top_k) is not int or not 0 < top_k <= candidates:
        raise ValueError("require 0 < top_k <= candidates")
    vector = checked_vectors(embed([query]), 1)[0]
    if len(vector) != len(index["vectors"][0]):
        raise ValueError("query/index embedding dimensions differ")
    norm = math.sqrt(sum(x * x for x in vector))
    rows = []
    for chunk, other in zip(index["chunks"], index["vectors"], strict=True):
        similarity = sum(x * y for x, y in zip(vector, other, strict=True)) / (
            norm * math.sqrt(sum(y * y for y in other)))
        rows.append({**chunk, "dense_score": similarity})
    rows.sort(key=lambda row: (-row["dense_score"], row["order"], row["id"]))
    rows = rows[:candidates]
    scores = rerank(query, [row["text"] for row in rows])
    if len(scores) != len(rows) or any(type(x) not in (int, float) or not math.isfinite(x) for x in scores):
        raise ValueError("reranker returned invalid scores")
    ranked = [{**row, "rerank_score": score} for row, score in zip(rows, scores, strict=True)]
    ranked.sort(key=lambda row: (-row["rerank_score"], -row["dense_score"], row["order"], row["id"]))
    return {"selected": ranked[:top_k], "candidates": ranked}


def pack(selected, max_bytes):
    if type(max_bytes) is not int or max_bytes < 0:
        raise ValueError("max_bytes must be nonnegative")
    chosen, used, skipped = [], 0, []
    # Spend the budget on relevance first; restore chronology for presentation.
    for chunk in selected:
        size = len(chunk["text"].encode()) + (2 if chosen else 0)
        if used + size <= max_bytes:
            chosen.append(chunk)
            used += size
        else:
            skipped.append(chunk["id"])
    chosen.sort(key=lambda chunk: (chunk["order"], chunk["source_spans"][0]["start"]))
    spans = {}
    for chunk in chosen:
        for span in chunk["source_spans"]:
            spans.setdefault(span["id"], []).append(span)
    complete = []
    for source, fragments in spans.items():
        end = 0
        for fragment in sorted(fragments, key=lambda item: item["start"]):
            if fragment["start"] > end:
                break
            end = max(end, fragment["end"])
        if end == fragments[0]["total_chars"]:
            complete.append(source)
    return {"text": "\n\n".join(chunk["text"] for chunk in chosen), "chunks": chosen,
            "source_ids": sorted(spans), "complete_source_ids": sorted(complete),
            "clipped": bool(skipped), "omitted_chunk_ids": skipped}
