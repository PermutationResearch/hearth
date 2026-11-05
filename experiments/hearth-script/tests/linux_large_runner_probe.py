"""Exercise a combined large snapshot and result in a disposable Linux guest."""
import json
from pathlib import Path
import subprocess
import sys
import traceback

RUNNER = Path("/mnt/seed/runn")


def invoke(request):
    payload = json.dumps(request, separators=(",", ":")).encode()
    child = subprocess.run([str(RUNNER), "134217728"], input=payload,
                           capture_output=True, timeout=30)
    if child.returncode:
        raise RuntimeError(f"runner exited {child.returncode}: {child.stderr[:1024]!r}")
    return json.loads(child.stdout), len(payload)


def main():
    first, _ = invoke({"op": "start", "cell_id": 19, "fuel": 100000,
                       "source": "const keep = await tools.search({}); const value = await tools.lookup({}); return value;"})
    second, _ = invoke({"op": "resume", "cell_id": 19, "snapshot": first["snapshot"],
                        "sha256": first["sha256"], "call_id": first["call"]["id"],
                        "result": "x" * (6 * 1024 * 1024)})
    assert second["call"]["name"] == "lookup"
    result, request_bytes = invoke({"op": "resume", "cell_id": 19, "snapshot": second["snapshot"],
                                    "sha256": second["sha256"], "call_id": second["call"]["id"],
                                    "result": "y" * (5 * 1024 * 1024)})
    assert request_bytes > 12 * 1024 * 1024
    assert result["status"] == "done" and result["result"] == "y" * (5 * 1024 * 1024)
    print(f"HEARTH_LARGE_RUNNER_PASS request_bytes={request_bytes} rlimit_as=134217728", flush=True)


if __name__ == "__main__":
    try:
        main()
    except BaseException:
        print("HEARTH_LARGE_RUNNER_FAIL", flush=True)
        traceback.print_exc()
        sys.exit(1)
