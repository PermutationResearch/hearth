# Console mutants: apply each to the VM copy of web/console, run the named
# vitest files, put the file back. Run inside the VM (scripts/lima-dev.sh shell).
import json, os, subprocess, sys
root = os.path.expanduser("~/hearth/web/console")
out = os.path.expanduser("~/mutants-template-lifecycle"); os.makedirs(out, exist_ok=True)
FILES = ["tests/format.test.ts", "tests/create-machine.test.tsx"]
MUTANTS = [
    # The form sends an image even when a template is chosen.
    ("console-template-sent-as-image", "src/format.ts",
     "      ...(form.template ? { template: form.template } : { image: form.image }),",
     "      ...{ image: form.image || form.template },"),
    # Templates ready on no host are offered.
    ("console-offers-unready-templates", "src/pages/CreateMachineDialog.tsx",
     "  const ready = (templates.data ?? []).filter((t) => t.hosts.length > 0);",
     "  const ready = templates.data ?? [];"),
]
results = []
for name, path, old, new in MUTANTS:
    p = os.path.join(root, path); src = open(p).read()
    assert src.count(old) == 1, f"{name}: target text found {src.count(old)} times"
    open(p, "w").write(src.replace(old, new))
    try:
        r = subprocess.run(["npx", "vitest", "run", *FILES], cwd=root, capture_output=True, text=True)
    finally:
        open(p, "w").write(src)
    log = r.stdout + r.stderr
    open(os.path.join(out, name + ".log"), "w").write(log)
    results.append({"mutant": name, "exit": r.returncode, "red": r.returncode != 0,
                    "summary": [l.strip() for l in log.splitlines() if "Tests" in l and ("failed" in l or "passed" in l)][-1:]})
    print(json.dumps(results[-1]), flush=True)
json.dump(results, open(os.path.join(out, "summary-console.json"), "w"), indent=1)
