import json, os, subprocess, sys
sys.path.insert(0, os.path.dirname(__file__))
from mutants import MUTANTS  # mutants.py, beside this file
root = os.path.expanduser("~/hearth")
out = os.path.expanduser("~/mutants-template-lifecycle"); os.makedirs(out, exist_ok=True)
env = dict(os.environ, CARGO_TARGET_DIR=os.path.expanduser("~/hearth-target"), CARGO_INCREMENTAL="0",
           HEARTH_TEST_DATABASE_URL="host=/var/run/postgresql dbname=postgres")
base = ["cargo", "test", "--release", "--locked", "--offline", "-j2", "--config",
        "profile.release.package.hearth-control.opt-level=0"]
results = []
only = sys.argv[1:]
for name, path, old, new, args, expect in MUTANTS:
    if only and name not in only: continue
    p = os.path.join(root, path); src = open(p).read()
    assert src.count(old) == 1, f"{name}: target text found {src.count(old)} times"
    open(p, "w").write(src.replace(old, new))
    try:
        package = [] if "-p" in args else ["-p", "hearth-control"]
        r = subprocess.run(base + package + args, cwd=root, env=env,
                           capture_output=True, text=True)
    finally:
        open(p, "w").write(src)
    log = r.stdout + r.stderr
    open(os.path.join(out, name + ".log"), "w").write(log)
    ran = [l for l in log.splitlines() if l.startswith("test result:")]
    results.append({"mutant": name, "exit": r.returncode, "red_at_expected": expect in log,
                    "result": ran[-1] if ran else None})
    print(json.dumps(results[-1]), flush=True)
json.dump(results, open(os.path.join(out, "summary-" + ("-".join(only) or "all") + ".json"), "w"), indent=1)
