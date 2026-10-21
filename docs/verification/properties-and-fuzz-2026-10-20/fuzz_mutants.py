"""Red proofs for the fuzz targets, run on the Mac from ~/hearth: plant each
bug, fuzz its target for up to three minutes with the nightly toolchain,
expect libFuzzer to report a crash, then restore the file. Results in
fuzz_mutants.json beside this file."""
import json, os, subprocess, sys

HERE = os.path.dirname(os.path.abspath(__file__))
ROOT = os.path.abspath(os.path.join(HERE, "..", "..", ".."))
MUTANTS = [
    ("framer-drops-a-byte", "sse_frames", "crates/agent/provider-http/src/generic.rs",
     "            self.pending.drain(..end + delimiter_len);",
     "            self.pending.drain(..(end + delimiter_len + 1).min(self.pending.len()));"),
    ("decoder-unwraps-usage", "codecs", "crates/agent/provider-http/src/openai.rs",
     '            total_tokens: parsed["usage"]["total_tokens"].as_u64(),',
     '            total_tokens: Some(parsed["usage"]["total_tokens"].as_u64().unwrap()),'),
    ("binding-panics-on-bad-names", "provider_binding", "crates/hearth-provider-registry/src/lib.rs",
     "        validate_name(&stored.snapshot.model_route)?;",
     "        validate_name(&stored.snapshot.model_route).unwrap();"),
]
results = []
only = sys.argv[1:]
os.makedirs(os.path.join(HERE, "mutant-artifacts"), exist_ok=True)
for name, target, path, old, new in MUTANTS:
    if only and name not in only:
        continue
    p = os.path.join(ROOT, path)
    src = open(p).read()
    assert src.count(old) == 1, f"{name}: target text found {src.count(old)} times"
    open(p, "w").write(src.replace(old, new))
    try:
        r = subprocess.run(
            ["cargo", "+nightly", "fuzz", "run", target, "--", "-max_total_time=180",
             f"-artifact_prefix={HERE}/mutant-artifacts/{name}-"],
            cwd=os.path.join(ROOT, "fuzz"), capture_output=True, text=True)
    finally:
        open(p, "w").write(src)
    log = r.stdout + r.stderr
    os.makedirs(os.path.join(HERE, "mutant-logs"), exist_ok=True)
    open(os.path.join(HERE, "mutant-logs", name + ".log"), "w").write(log[-20000:])
    found = "panicked" in log or "deadly signal" in log
    results.append({"mutant": name, "target": target, "exit": r.returncode, "crash_found": found,
                    "last": next((l for l in reversed(log.splitlines()) if l.startswith("#")), None)})
    print(json.dumps(results[-1]), flush=True)
json.dump(results, open(os.path.join(HERE, "fuzz_mutants.json"), "w"), indent=1)
