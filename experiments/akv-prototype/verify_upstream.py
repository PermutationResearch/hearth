#!/usr/bin/env python3
"""Compare protocol schedules with a matching custom official AKV policy; no inference."""

import argparse
import hashlib
import json
from pathlib import Path
import subprocess
import sys

RETAIN = 12
INTERVAL = 12
CHECKPOINTS = (0, 1, 12, 13, 24, 36)


def payload(messages):
    return {
        "model": "protocol-fixture-no-inference", "messages": messages,
        "temperature": 0, "max_tokens": 64,
        "tools": [{"type": "function", "function": {
            "name": "read_file", "description": "Read fixture evidence",
            "parameters": {"type": "object", "properties": {
                "path": {"type": "string"}}, "required": ["path"]}}}],
    }


def group(number, width=1):
    calls = [{"id": f"call_{number}_{i}", "type": "function", "function": {
        "name": "read_file", "arguments": json.dumps({"path": f"src/file_{i}.py"})}}
        for i in range(width)]
    return [{"role": "assistant", "content": None,
             "reasoning_content": f"Inspect fixture group {number}", "tool_calls": calls},
            *[{"role": "tool", "tool_call_id": call["id"],
               "content": f"fixture result {number}/{i}"} for i, call in enumerate(calls)]]


def normalized(value):
    result = dict(value)
    result.setdefault("drop_message", {})
    result.setdefault("reposition", [])
    return result


def original_fields(value):
    return {k: v for k, v in value.items() if k not in ("drop_message", "reposition")}


def matching_policy(CachePolicy):
    def select(context):
        results = sorted(i for unit in context.request.message_units for i in unit[1:])
        return set(results[:-RETAIN]) - context.hidden

    def reposition(context, selected):
        if not context.new_turn or context.request.call_index % INTERVAL:
            return False
        operations = context.cache_operation_history.operations
        last = max((op.message_id for op in operations if op.reposition), default=-1)
        return bool(selected) or any(op.drop_message_ids and op.message_id > last for op in operations)

    return CachePolicy(trigger=lambda context: context.new_turn,
                       selector=select, reposition=reposition)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--driver", required=True, type=Path)
    parser.add_argument("--upstream", required=True, type=Path)
    parser.add_argument("--output", required=True, type=Path)
    args = parser.parse_args()
    upstream = args.upstream.resolve()
    revision = subprocess.check_output(
        ["git", "-C", str(upstream), "rev-parse", "HEAD"], text=True).strip()
    dirty = subprocess.check_output(
        ["git", "-C", str(upstream), "status", "--porcelain"], text=True).strip()
    sys.path.insert(0, str(upstream))
    import akv.agent as official
    if not Path(official.__file__).resolve().is_relative_to(upstream):
        raise RuntimeError("import did not resolve to the selected official source")
    policy = matching_policy(official.CachePolicy)
    initial = [{"role": "system", "content": "Protocol fixture; no inference."},
               {"role": "user", "content": "Inspect the repository fixture."}]
    checks = []
    batches = []
    for family, widths in (("single", [1] * 36), ("parallel", [1] * 12 + [2, 3])):
        history = None
        messages = list(initial)
        snapshots = []
        for count in range(len(widths) + 1):
            canonical = payload(list(messages))
            prepared, history = policy.process(
                canonical, cache_operation_history=history, api_style="sglang")
            repeated, repeated_history = policy.process(
                canonical, cache_operation_history=history, api_style="sglang")
            if repeated != prepared or repeated_history != history:
                raise AssertionError(f"official repeat changed {family}/{count}")
            if original_fields(prepared) != canonical:
                raise AssertionError(f"official altered payload {family}/{count}")
            checks.append((family, count, canonical, normalized(prepared)))
            snapshots.append(canonical)
            if count < len(widths):
                messages.extend(group(count, widths[count]))
        batches.append(snapshots)
    requests = [{"op": "akv", "payload": canonical,
                 "retain": RETAIN, "reposition_every": INTERVAL}
                for _, _, canonical, _ in checks]
    # Official admission rejects unfinished batches; Rust leaves them pending.
    partial = payload(batches[0][12]["messages"] + group(100, 2)[:-1])
    try:
        policy.process(partial, api_style="sglang")
    except ValueError as error:
        partial_error = str(error)
    else:
        raise AssertionError("official unexpectedly accepted incomplete parallel fixture")
    requests.append({"op": "akv", "payload": partial})
    # Repeating full histories must reconstruct identical schedules in the driver.
    all_requests = requests + requests
    run = subprocess.run([str(args.driver.resolve())],
                         input="".join(json.dumps(r) + "\n" for r in all_requests),
                         text=True, capture_output=True, timeout=30, check=True)
    lines = run.stdout.splitlines()
    if len(lines) != len(all_requests):
        raise AssertionError(f"expected {len(all_requests)} driver replies, got {len(lines)}")
    replies = [json.loads(line) for line in lines]
    report_cases = []
    failures = []
    for index, (family, count, canonical, expected) in enumerate(checks):
        reply = replies[index]
        actual = reply.get("payload")
        passed = actual == expected and original_fields(actual or {}) == canonical
        repeated_ok = replies[index + len(requests)] == reply
        if not passed or not repeated_ok:
            failures.append({"family": family, "groups": count, "expected": expected,
                             "actual": reply, "repeat_equal": repeated_ok})
        if family == "parallel" or count in CHECKPOINTS:
            report_cases.append({"family": family, "groups": count,
                                 "equal": passed, "repeat_equal": repeated_ok,
                                 "drops": expected["drop_message"],
                                 "reposition": expected["reposition"]})
    partial_reply = replies[len(checks)]
    partial_prepared = partial_reply.get("payload", {})
    partial_base = next(expected for family, count, _, expected in checks
                        if family == "single" and count == 12)
    partial_ok = (original_fields(partial_prepared) == partial
                  and partial_prepared.get("drop_message") == partial_base["drop_message"]
                  and partial_prepared.get("reposition") == partial_base["reposition"]
                  and partial_reply == replies[len(checks) + len(requests)])
    if not partial_ok:
        failures.append({"family": "partial_parallel", "actual": partial_reply})
    sources = ["akv/agent/policy.py", "akv/agent/policies/utils/request.py",
               "akv/agent/policies/utils/messages.py", "akv/agent/types.py"]
    report = {
        "status": "passed" if not failures else "failed", "inference_executed": False,
        "comparison": "protocol only; custom official policy matching Hearth schedule",
        "upstream_revision": revision, "upstream_dirty": bool(dirty),
        "source_sha256": {p: hashlib.sha256((upstream / p).read_bytes()).hexdigest()
                          for p in sources},
        "driver_sha256": hashlib.sha256(args.driver.read_bytes()).hexdigest(),
        "policy": {"retain_tool_results": RETAIN, "reposition_every_completed_groups": INTERVAL,
                   "reposition_requires_drop_since_last_reposition": True},
        "completed_prefixes_compared": len(checks), "cases": report_cases,
        "differences": [
            "Configured custom official trigger/selector/reposition; not built-in default equivalence.",
            "Official omits empty operation fields; Rust emits empty map/list. Only empties normalized.",
            "Official counts complete turns in TurnSelection; custom selector retains tool-result count.",
        ],
        "partial_parallel": {"official_admission": "rejected", "official_error": partial_error,
                             "hearth_preserves_pending_group": partial_ok,
                             "equality_claimed": False},
        "failures": failures,
        "limits": "No model, GPU, token, latency, cost, or coding-quality comparison executed.",
    }
    args.output.parent.mkdir(parents=True, exist_ok=True)
    args.output.write_text(json.dumps(report, indent=2) + "\n")
    print(json.dumps({"status": report["status"], "completed_prefixes_compared": len(checks),
                      "output": str(args.output), "failures": len(failures)}))
    return 1 if failures else 0


if __name__ == "__main__":
    raise SystemExit(main())
