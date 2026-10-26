#!/usr/bin/env python3
"""Replay benchmark regressions in temporary source copies, preserving the checkout."""

import argparse
import json
from pathlib import Path
import shutil
import subprocess
import sys
import tempfile


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--output", type=Path, required=True)
    args = parser.parse_args()
    args.output.mkdir(parents=True, exist_ok=False)
    source = Path(__file__).resolve().parent
    cases = [
        ("current-source-grading", "test_grader_uses_current_source_after_same_size_same_timestamp_edit",
         "exec(compile(source, app.__file__, 'exec'), app.__dict__)",
         "del sys.modules['app']; import app"),
        ("immutable-request-evidence", "test_request_evidence_does_not_change_when_conversation_grows",
         '"request": json.loads(body)', '"request": payload'),
        ("observed-probe-inference", "test_rejected_probe_still_records_that_a_response_was_observed",
         'result["inference_executed"] = any("response" in request for request in requests)',
         'result["inference_executed"] = False'),
    ]
    results = []
    for name, test, original, replacement in cases:
        with tempfile.TemporaryDirectory(prefix="hearth-akv-mutation-") as temporary:
            copied = Path(temporary)
            for filename in ("benchmark.py", "workloads.py", "test_benchmark.py"):
                shutil.copyfile(source / filename, copied / filename)
            path = copied / "benchmark.py"
            code = path.read_text()
            if code.count(original) != 1:
                raise RuntimeError(f"mutation anchor changed: {name}")
            path.write_text(code.replace(original, replacement))
            command = [sys.executable, "-m", "unittest", "-v", "test_benchmark.HarnessTests." + test]
            red = subprocess.run(command, cwd=copied, capture_output=True, text=True)
            (args.output / f"{name}-red.log").write_text(red.stdout + red.stderr)
            if red.returncode == 0 or "FAILED (failures=1)" not in red.stderr:
                raise RuntimeError(f"mutation did not produce its intended failing test: {name}")
            # Remove that exact injected defect and execute the identical test again.
            path.write_text(code)
            green = subprocess.run(command, cwd=copied, capture_output=True, text=True)
            (args.output / f"{name}-green.log").write_text(green.stdout + green.stderr)
            if green.returncode or "Ran 1 test" not in green.stderr:
                raise RuntimeError(f"restored test did not pass: {name}")
            results.append({"case": name, "red_exit": red.returncode, "green_exit": green.returncode})
    (args.output / "results.json").write_text(json.dumps(results, indent=2) + "\n")
    print(json.dumps(results, indent=2))


if __name__ == "__main__":
    main()
