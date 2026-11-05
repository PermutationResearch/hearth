import json, os, subprocess, sys, time, traceback
RUNNER = "/usr/local/bin/hearth-script"
def invoke(data):
    p = subprocess.run([RUNNER, "134217728"], input=json.dumps(data).encode(), capture_output=True, timeout=10)
    if p.returncode:
        raise RuntimeError(f"runner exited {p.returncode}: {p.stderr.decode(errors='replace')}")
    return json.loads(p.stdout)
try:
    request = {"op":"start", "cell_id":7, "source":"const r = await tools.search({query: \"open\"}); return r;", "fuel":100}
    a = invoke(request)
    b = invoke(request)
    assert a["status"] == "call" and a["call"]["name"] == "search", a
    assert a["snapshot"] == b["snapshot"] and a["sha256"] == b["sha256"]
    resumed = invoke({"op":"resume", "cell_id":7, "snapshot":a["snapshot"], "sha256":a["sha256"], "call_id":a["call"]["id"], "result":[1,2]})
    assert resumed["status"] == "done" and resumed["result"] == [1,2], resumed
    exhausted = invoke({"op":"start", "cell_id":8, "source":"return 1;", "fuel":0})
    assert exhausted["status"] == "fuel_exhausted", exhausted
    child = subprocess.Popen([RUNNER, "33554432"], stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=subprocess.PIPE)
    try:
        limits = None
        for _ in range(100):
            limits = open(f"/proc/{child.pid}/limits").read()
            line = next(line for line in limits.splitlines() if line.startswith("Max address space"))
            if "33554432" in line:
                break
            time.sleep(0.01)
        assert line.split()[-3:-1] == ["33554432", "33554432"], line
    finally:
        child.kill()
        child.communicate(timeout=5)
    print("HEARTH_LINUX_PROBE_PASS snapshot=deterministic resume=ok fuel=exhausted rlimit_as=33554432", flush=True)
except BaseException:
    print("HEARTH_LINUX_PROBE_FAIL", flush=True)
    traceback.print_exc()
    sys.exit(1)
