"""Red proofs for the replay rule: apply each mutant in the VM copy, run the
test that must catch it, put the file back. Like the earlier runners, plus a
time limit per mutant: a mutant may make a test wait instead of fail, and
the whole test process group is ended when the limit passes."""
import json, os, signal, subprocess, sys
sys.path.insert(0, os.path.dirname(__file__))
from mutants import MUTANTS  # mutants.py, beside this file
root = os.path.expanduser("~/hearth")
out = os.path.expanduser("~/mutants"); os.makedirs(out, exist_ok=True)
env = dict(os.environ, CARGO_TARGET_DIR=os.path.expanduser("~/hearth-target"), CARGO_INCREMENTAL="0",
           HEARTH_TEST_DATABASE_URL="host=/var/run/postgresql dbname=postgres")
base = ["cargo", "test", "--release", "--locked", "--offline", "-j2", "--config",
        "profile.release.package.hearth-control.opt-level=0"]
LIMIT = 900
results = []
only = sys.argv[1:]
for name, path, old, new, args, expect in MUTANTS:
    if only and name not in only: continue
    p = os.path.join(root, path); src = open(p).read()
    assert src.count(old) == 1, f"{name}: target text found {src.count(old)} times"
    open(p, "w").write(src.replace(old, new))
    timed_out = False
    try:
        package = [] if "-p" in args else ["-p", "hearth-control"]
        child = subprocess.Popen(base + package + args, cwd=root, env=env, text=True,
                                 stdout=subprocess.PIPE, stderr=subprocess.STDOUT,
                                 start_new_session=True)
        try:
            log, _ = child.communicate(timeout=LIMIT)
        except subprocess.TimeoutExpired:
            timed_out = True
            os.killpg(child.pid, signal.SIGKILL)
            log, _ = child.communicate()
    finally:
        open(p, "w").write(src)
        # A fresh time, newer than the mutant's build (lima-sync-rebuilds).
        os.utime(p)
    open(os.path.join(out, name + ".log"), "w").write(log)
    ran = [l for l in log.splitlines() if l.startswith("test result:")]
    results.append({"mutant": name, "exit": child.returncode, "timed_out": timed_out,
                    "red_at_expected": expect in log, "result": ran[-1] if ran else None})
    print(json.dumps(results[-1]), flush=True)
json.dump(results, open(os.path.join(out, "summary-" + ("-".join(only) or "all") + ".json"), "w"), indent=1)
