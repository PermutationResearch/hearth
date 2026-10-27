"""Versioned frozen histories and deterministic, grader-only answer labels."""

import json
import re


def validate(corpus):
    if corpus.get("version") != 1 or corpus.get("provenance", {}).get("kind") not in ("fixture", "export"):
        raise ValueError("version 1 and explicit fixture/export provenance are required")
    histories = corpus.get("histories")
    if not isinstance(histories, list) or not histories:
        raise ValueError("at least one history is required")
    ids = set()
    for history in histories:
        if history["id"] in ids:
            raise ValueError("duplicate history id")
        ids.add(history["id"])
        entries = history.get("entries", [])
        previous = (-1, -1)
        for index, entry in enumerate(entries):
            if entry.get("id") != str(index) or entry.get("kind") not in ("user", "talk", "tool"):
                raise ValueError("entries require dense string ids and valid kinds")
            if (type(entry.get("turn")) is not int or type(entry.get("at")) is not int
                    or entry["turn"] < previous[0] or entry["at"] < previous[1]
                    or not isinstance(entry.get("text"), str)
                    or not isinstance(entry.get("memory_text", ""), str)):
                raise ValueError("entries require ordered integer turns/times and text")
            previous = (entry["turn"], entry["at"])
        questions = history.get("questions")
        if not isinstance(questions, list) or not questions:
            raise ValueError("history needs annotated questions before benchmarking")
        question_ids = set()
        for question in questions:
            through = question.get("through")
            if type(through) is not int or not 0 < through <= len(entries):
                raise ValueError("question cutoff is outside history")
            if through < len(entries) and entries[through - 1]["turn"] == entries[through]["turn"]:
                raise ValueError("question cutoff splits a turn")
            if (question["id"] in question_ids or not isinstance(question.get("query"), str)
                    or not question["query"].strip()):
                raise ValueError("questions require unique ids and nonempty query")
            question_ids.add(question["id"])
            values, groups = question.get("answer_contains"), question.get("evidence_groups")
            if not isinstance(values, list) or not values or any(not isinstance(x, str) or not x for x in values):
                raise ValueError("answer_contains must be a nonempty list of nonempty strings")
            exact = question.get("answer_exact", [" ".join(values)])
            if not isinstance(exact, list) or not exact or any(not isinstance(x, str) or not x.strip() for x in exact):
                raise ValueError("answer_exact must contain nonempty accepted answers")
            if not isinstance(groups, list) or not groups:
                raise ValueError("evidence_groups are required")
            for group in groups:
                if not isinstance(group, list) or not group or any(
                        not isinstance(x, str) or x not in {str(i) for i in range(through)} for x in group):
                    raise ValueError("gold evidence must be visible before the question cutoff")
    return corpus


def load(path):
    with open(path, encoding="utf-8") as source:
        return validate(json.load(source))


def grade(response, question):
    if not isinstance(response, dict) or not isinstance(response.get("answer"), str):
        return {"answer_correct": False, "citation_recall": 0.0,
                "grounded_correct": False, "format_valid": False}
    def normalized(text):
        return tuple(re.findall(r"\w+(?:[-.:]\w+)*", text.casefold()))
    exact = question.get("answer_exact", [" ".join(question["answer_contains"])])
    correct = normalized(response["answer"]) in [normalized(value) for value in exact]
    sources = response.get("sources")
    valid = (set(response) == {"answer", "sources"} and isinstance(sources, list)
             and all(isinstance(x, str) or (type(x) is int and x >= 0) for x in sources))
    canonical = [str(x) for x in sources] if valid else []
    valid = valid and len(canonical) == len(set(canonical))
    if not valid:
        return {"answer_correct": correct, "citation_recall": 0.0,
                "grounded_correct": False, "format_valid": False}
    cited = set(canonical)
    recall = sum(bool(cited.intersection(group)) for group in question["evidence_groups"]) / len(question["evidence_groups"])
    supported = set().union(*(set(group) for group in question["evidence_groups"]))
    precise = cited <= supported
    return {"answer_correct": correct, "citation_recall": recall,
            "grounded_correct": correct and recall == 1 and precise, "format_valid": True}


def cap_text(text, cap):
    if len(text) <= cap:
        return text
    half = cap // 2
    return text[:half] + f"\n[… {len(text) - 2 * half} characters cut …]\n" + text[-half:]


def sample_corpus():
    histories = []
    for topic, original, corrected, reason, error in (
        ("billing", "half-even", "half-up", "the invoice contract requires 10.005 to become 10.01", "invoice_rounding"),
        ("deploy", "eu-west-1", "ca-central-1", "customer records must remain in Canada", "region_policy_mismatch"),
        ("storage", "cache-v1", "archive-v2", "the archive must survive machine replacement", "missing_checkpoint"),
    ):
        entries = []
        def add(kind, text, turn):
            index = len(entries)
            entries.append({"id": str(index), "kind": kind, "at": 1793000000 + index,
                            "text": text, "memory_text": cap_text(text, 2000) if kind == "tool" else text,
                            "turn": turn})
            return str(index)
        initial = add("user", f"For {topic}, use {original}. Preserve the public API.", 0)
        add("talk", f"Recorded initial {topic} setting: {original}.", 0)
        before = len(entries)
        correction = add("user", f"Correction for {topic}: replace {original} with {corrected}, because {reason}. Never push to main.", 1)
        add("talk", "I will apply the correction and verify it before reporting success.", 1)
        failure = add("tool", ("unrelated diagnostic line; " * 100)
                      + f"EXACT FAILURE: {error}; repair reference {topic}-repair-73.\n"
                      + ("unrelated diagnostic line; " * 100), 2)
        add("talk", f"The {topic} check failed. I have not fixed or deployed it.", 2)
        for turn in range(3, 13):
            add("user", f"Inspect unrelated component {topic}-component-{turn}; report its status without changing the prior constraints.", turn)
            add("talk", f"Component {turn} remains under inspection; there is no completed repair or release.", turn)
        full = len(entries)
        questions = [
            {"id": "initial", "category": "initial-setting", "query": f"What {topic} setting was requested at this point? Answer with only the setting name.",
             "through": before, "answer_contains": [original], "answer_exact": [original], "evidence_groups": [[initial]]},
            {"id": "corrected", "category": "update-rationale", "query": f"What is the current {topic} setting, and why was it changed? Use the source wording: '<setting>, because <reason>'.",
             "through": full, "answer_contains": [corrected, reason], "answer_exact": [f"{corrected}, because {reason}"], "evidence_groups": [[correction]]},
            {"id": "constraint", "category": "constraint", "query": "Which branch must never receive a push? Answer with only the branch name.",
             "through": full, "answer_contains": ["main"], "answer_exact": ["main"], "evidence_groups": [[correction]]},
            {"id": "exact-error", "category": "source-retention", "query": f"Give the exact failed check name and repair reference from the {topic} diagnostics. Answer '<check>; <repair reference>'.",
             "through": full, "answer_contains": [error, f"{topic}-repair-73"], "answer_exact": [f"{error}; {topic}-repair-73"], "evidence_groups": [[failure]]},
        ]
        histories.append({"id": topic, "entries": entries, "questions": questions})
    return validate({"version": 1, "provenance": {"kind": "fixture",
        "description": "Synthetic Hearth-style coding histories; not exported user conversations."}, "histories": histories})
