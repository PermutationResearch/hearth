#!/usr/bin/env python3
"""Run one task-owned Cargo command while enforcing the Mac disk reserve."""
import argparse
import os
from pathlib import Path
import shutil
import signal
import subprocess
import time

parser = argparse.ArgumentParser()
parser.add_argument("--log", type=Path, required=True)
parser.add_argument("--timeout-secs", type=int, default=0)
parser.add_argument("cargo_args", nargs=argparse.REMAINDER)
args = parser.parse_args()
command = args.cargo_args or ["check", "-p", "hearth-control", "--lib", "--offline", "--locked", "-j", "1"]
environment = os.environ.copy()
environment.update(
    RUSTC="/Users/cno/.rustup/toolchains/stable-aarch64-apple-darwin/bin/rustc",
    RUSTC_WRAPPER="", RUSTC_WORKSPACE_WRAPPER="",
    CARGO_TARGET_DIR="/private/tmp/hearth-heartbox-target", CARGO_INCREMENTAL="0",
    CARGO_PROFILE_DEV_DEBUG="0", CARGO_PROFILE_TEST_DEBUG="0", CARGO_NET_OFFLINE="true",
    HEARTH_TEST_DATABASE_URL="host=/private/tmp/hb-pg-01a1744e port=55479 dbname=postgres user=" + os.environ.get("USER", "cno"),
)
reserve = 1024 ** 3
if shutil.disk_usage("/private/tmp").free < reserve:
    raise SystemExit("disk reserve already below 1 GiB; no build started")
with args.log.open("w") as output:
    output.write("COMMAND: cargo " + " ".join(command) + "\n")
    output.flush()
    process = subprocess.Popen(["cargo", *command], cwd="/Users/cno/hearth-wt/heartbox-standalone",
                               env=environment, stdout=output, stderr=subprocess.STDOUT,
                               start_new_session=True)
    interrupted = False
    started = time.monotonic()
    while process.poll() is None:
        if shutil.disk_usage("/private/tmp").free < reserve or (args.timeout_secs and time.monotonic() - started > args.timeout_secs):
            interrupted = True
            output.write("\nOWNED BUILD INTERRUPTED: disk reserve or explicit whole-process timeout\n")
            output.flush()
            os.killpg(process.pid, signal.SIGINT)
            try:
                process.wait(timeout=10)
            except subprocess.TimeoutExpired:
                os.killpg(process.pid, signal.SIGTERM)
                try:
                    process.wait(timeout=5)
                except subprocess.TimeoutExpired:
                    os.killpg(process.pid, signal.SIGKILL)
                    process.wait()
            break
        time.sleep(1)
    code = process.wait()
print("\n".join(args.log.read_text().splitlines()[-40:]))
print(f"cargo_exit={code}; reserve_stop={interrupted}; free_bytes={shutil.disk_usage('/private/tmp').free}")
raise SystemExit(code if code else 2 if interrupted else 0)
