#!/usr/bin/env python3
"""Measure complete one-shot runner invocations on an isolated Linux guest."""
import hashlib
import json
import math
import platform
from pathlib import Path
import statistics
import subprocess
import time
import traceback


RUNNER = Path("/mnt/seed/runn")
WARMUPS = 10
SAMPLES = 100
CASES = {
    "return": ({"op": "start", "cell_id": 1, "fuel": 100, "source": "return 1;"}, "done"),
    "park": ({"op": "start", "cell_id": 1, "fuel": 100,
              "source": "const r = await tools.search({query: \"open\"}); return r;"}, "call"),
}


def main():
    result = {
        "boundary": "python subprocess start through response and process exit; includes runner setup and protocol",
        "runner_sha256": hashlib.sha256(RUNNER.read_bytes()).hexdigest(),
        "platform": platform.platform(),
        "warmups_per_case": WARMUPS,
        "samples_per_case": SAMPLES,
        "unit": "microseconds",
        "cases": {},
    }
    for name, (request, expected) in CASES.items():
        payload = json.dumps(request, separators=(",", ":")).encode()
        samples = []
        for index in range(WARMUPS + SAMPLES):
            start = time.perf_counter_ns()
            child = subprocess.run([str(RUNNER), "134217728"], input=payload,
                                   capture_output=True, timeout=10)
            elapsed = time.perf_counter_ns() - start
            if child.returncode or json.loads(child.stdout)["status"] != expected:
                raise RuntimeError(f"{name} failed: {child.returncode} {child.stderr!r}")
            if index >= WARMUPS:
                samples.append(elapsed // 1000)
        ordered = sorted(samples)
        result["cases"][name] = {
            "min": ordered[0],
            "median": statistics.median(ordered),
            "p95": ordered[math.ceil(0.95 * len(ordered)) - 1],
            "max": ordered[-1],
            "samples": samples,
        }
    print("HEARTH_RUNNER_BENCHMARK=" + json.dumps(result, separators=(",", ":")), flush=True)


if __name__ == "__main__":
    try:
        main()
    except BaseException:
        print("HEARTH_RUNNER_BENCHMARK_FAILED", flush=True)
        traceback.print_exc()
        raise
