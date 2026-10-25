#!/usr/bin/env python3
"""External AgentBox CLI fixture. It emulates filesystem namespaces, not isolation."""
import json
import os
from pathlib import Path
import subprocess
import sys

root = Path(__file__).resolve().parent
if sys.argv[1:] == ["--version"]:
    print("0.33.0")
    raise SystemExit(0)
args = sys.argv[1:]
if len(args) < 8 or args[0] != "shell" or "--" not in args:
    raise SystemExit("unsupported fixture CLI invocation")
box = args[1]
record = json.loads((root / "workers" / box / "fixture.json").read_text())
command = args[args.index("--") + 1 :]
if command == ["/usr/bin/id", "-u"]:
    print(record["uid"])
    raise SystemExit(0)
if command[:4] != [
    "/usr/bin/setpriv",
    "--no-new-privs",
    "/usr/bin/env",
    "-i",
]:
    raise SystemExit("fixture requires the qualified clean-environment prefix")
command = command[4:]
env = {}
while command and "=" in command[0] and not command[0].startswith("/"):
    key, value = command.pop(0).split("=", 1)
    env[key] = value
if not command:
    raise SystemExit("fixture received no worker program")
env["HOME"] = record["home"]
command = [arg.replace("/workspace", record["repo"]) for arg in command]
completed = subprocess.run(
    command,
    input=sys.stdin.buffer.read(),
    env=env,
    cwd=record["repo"],
    check=False,
)
raise SystemExit(completed.returncode)
