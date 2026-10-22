"""Red proofs: apply each mutant in the VM copy (or the copy at MUTANT_ROOT,
logs to MUTANT_LOGS), run the test that must catch it, put the file back with
a fresh time. A mutant's args are cargo test
arguments, ["vitest", <file>] for a console test, or ["python", <file>] for
a script's unittest. Each run has a time
limit, after which its whole process group is ended."""
import json, os, re, signal, subprocess, sys
sys.path.insert(0, os.path.dirname(__file__))
from mutants import MUTANTS  # mutants.py, beside this file
root = os.environ.get("MUTANT_ROOT", os.path.expanduser("~/hearth"))
out = os.environ.get("MUTANT_LOGS", os.path.expanduser("~/mutants")); os.makedirs(out, exist_ok=True)
env = dict(os.environ, CARGO_TARGET_DIR=os.path.expanduser("~/hearth-target"), CARGO_INCREMENTAL="0",
           HEARTH_TEST_DATABASE_URL="host=/var/run/postgresql dbname=postgres")
cargo = ["cargo", "test", "--release", "--locked", "--offline", "-j1", "--config",
         "profile.release.package.hearth-control.opt-level=0"]
LIMIT = 900
results = []
only = sys.argv[1:]
for name, path, old, new, args, expect in MUTANTS:
    if only and name not in only: continue
    p = os.path.join(root, path); src = open(p).read()
    assert src.count(old) == 1, f"{name}: target text found {src.count(old)} times"
    open(p, "w").write(src.replace(old, new))
    if args[0] == "vitest":
        command, cwd = ["npx", "vitest", "run", args[1]], os.path.join(root, "web/console")
    elif args[0] == "python":
        command, cwd = ["python3", "-m", "unittest", "-v", args[1]], root
    else:
        package = [] if "-p" in args else ["-p", "hearth-control"]
        command, cwd = cargo + package + args, root
    timed_out = False
    try:
        child = subprocess.Popen(command, cwd=cwd, env=env, text=True, stdout=subprocess.PIPE,
                                 stderr=subprocess.STDOUT, start_new_session=True)
        try:
            log, _ = child.communicate(timeout=LIMIT)
        except subprocess.TimeoutExpired:
            timed_out = True
            os.killpg(child.pid, signal.SIGKILL)
            log, _ = child.communicate()
    finally:
        open(p, "w").write(src)
        os.utime(p)  # newer than the mutant's build (lima-sync-rebuilds)
    # vitest colours its output even into a pipe; match on the plain text.
    log = re.sub(r"\x1b\[[0-9;]*m", "", log)
    open(os.path.join(out, name + ".log"), "w").write(log)
    ran = [l for l in log.splitlines() if l.startswith("test result:") or "Tests " in l]
    results.append({"mutant": name, "exit": child.returncode, "timed_out": timed_out,
                    "red_at_expected": expect in log, "result": ran[-1].strip() if ran else None})
    print(json.dumps(results[-1]), flush=True)
json.dump(results, open(os.path.join(out, "summary-" + ("-".join(only) or "all") + ".json"), "w"), indent=1)
