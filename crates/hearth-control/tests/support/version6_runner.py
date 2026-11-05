"""Simulate snapshots emitted by the prior experimental version 6 runner."""
import base64
import hashlib
import json
import subprocess
import sys

runner = subprocess.run([sys.argv[1]], input=sys.stdin.buffer.read(), capture_output=True)
if runner.returncode:
    sys.stderr.buffer.write(runner.stderr)
    sys.exit(runner.returncode)
response = json.loads(runner.stdout)
if response["status"] == "call":
    snapshot = json.loads(base64.b64decode(response["snapshot"]))
    snapshot["version"] = 6
    encoded = json.dumps(snapshot, separators=(",", ":"), ensure_ascii=False).encode()
    response["snapshot"] = base64.b64encode(encoded).decode()
    response["sha256"] = hashlib.sha256(encoded).hexdigest()
sys.stdout.write(json.dumps(response, separators=(",", ":")))
