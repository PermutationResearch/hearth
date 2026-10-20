"""Replay immutable source regressions using disposable external-command fixtures."""
from pathlib import Path
from datetime import datetime, timezone
import argparse
import hashlib
import io
import json
import tempfile
import types
import unittest

root = Path(__file__).resolve().parent
manifest = json.loads((root / "manifest.json").read_text())
parser = argparse.ArgumentParser(description=__doc__)
parser.add_argument("--case", choices=[case["name"] for case in manifest["cases"]])
args = parser.parse_args()
for name, expected in manifest["sources"].items():
    actual = hashlib.sha256((root / name).read_bytes()).hexdigest()
    if actual != expected:
        raise SystemExit(f"source changed: {name}")
module = types.ModuleType("smoke_tests")
module.__file__ = str(root / "tests.py.txt")
exec(compile((root / "tests.py.txt").read_text(), module.__file__, "exec"), module.__dict__)
run = Path(tempfile.mkdtemp(prefix="run-" + datetime.now(timezone.utc).strftime("%Y%m%dT%H%M%SZ") + "-", dir=root))
results = []
for case in manifest["cases"]:
    if args.case and case["name"] != args.case:
        continue
    module.SMOKE = root / case["source"]
    selected = case["tests"]
    suite = (unittest.TestSuite(module.SmokeOwnershipTests(name) for name in selected)
             if selected else unittest.defaultTestLoader.loadTestsFromTestCase(module.SmokeOwnershipTests))
    output = io.StringIO()
    result = unittest.TextTestRunner(stream=output, verbosity=2).run(suite)
    (run / (case["name"] + ".log")).write_text(output.getvalue())
    observed = {"case":case["name"], "tests":result.testsRun,
                "failures":len(result.failures), "errors":len(result.errors),
                "skipped":len(result.skipped)}
    observed["expected_result"] = (result.testsRun == case["count"] and
                                  len(result.failures) == case["failures"] and
                                  not result.errors and not result.skipped)
    results.append(observed)
    (run / "results.json").write_text(json.dumps(results, indent=2) + "\n")
    print(json.dumps(observed), flush=True)
    if not observed["expected_result"]:
        raise SystemExit("Unexpected result; inspect " + str(run))
print("Evidence: " + str(run), flush=True)
