"""One debug session on a Hearth machine, run by the debug tool.

Hearth sends this program on stdin (`python3 - REQUEST`); nothing is
installed. It starts the configured debug adapter in the working directory,
as the person, over stdio (no port). It launches the program (or attaches
to a process the person may already trace), stops at the breakpoints,
records each stop's stack and locals, and then ends the session: a program
it launched is stopped; a process it attached to is detached and keeps
running. It prints one JSON line. Hearth's process group kill covers a
timeout or a cancel.
"""
import json, os, queue, shlex, signal, subprocess, sys, threading, time

REQ = json.loads(sys.argv[1])
DEADLINE = time.monotonic() + float(REQ.get("timeout", 60))
ATTACHED = bool(REQ.get("pid"))
ROOT = os.getcwd()
MAX_OUTPUT = 8000
EARLY = 1.0  # how long an adapter may take to send `initialized` unasked


def out(obj):
    sys.stdout.write(json.dumps(obj, sort_keys=True) + "\n")
    sys.stdout.flush()


def absolute(path):
    return path if os.path.isabs(path) else os.path.normpath(os.path.join(ROOT, path))


argv = shlex.split(REQ["adapter"])
try:
    adapter = subprocess.Popen(argv, stdin=subprocess.PIPE, stdout=subprocess.PIPE,
                               stderr=subprocess.PIPE, cwd=ROOT)
except FileNotFoundError:
    out({"ok": False, "error": f"debug adapter `{argv[0]}` is not installed on this machine"})
    # Every finished session ends the same way, so Hearth reads one exit
    # status for it (the group kill below).
    os.killpg(os.getpgrp(), signal.SIGKILL)

inbox = queue.Queue()
errors, events, responses = [], [], {}
seq = [0]
output = []
result = {"ok": True, "stops": [], "exit_code": None, "ended": "timeout"}


def read_messages():
    stream = adapter.stdout
    while True:
        length = None
        while True:
            header = stream.readline()
            if not header:
                inbox.put(None)
                return
            header = header.strip()
            if not header:
                break
            if header.lower().startswith(b"content-length:"):
                length = int(header.split(b":", 1)[1])
        if length is not None:
            inbox.put(json.loads(stream.read(length)))


def read_errors():
    for line in adapter.stderr:
        errors.append(line.decode("utf-8", "replace").rstrip())
        del errors[:-20]


threading.Thread(target=read_messages, daemon=True).start()
threading.Thread(target=read_errors, daemon=True).start()


class Ended(Exception):
    pass


def take(deadline):
    remaining = min(deadline, DEADLINE) - time.monotonic()
    if remaining <= 0:
        raise TimeoutError
    try:
        message = inbox.get(timeout=remaining)
    except queue.Empty:
        raise TimeoutError
    if message is None:
        raise Ended
    if message.get("type") == "response":
        responses[message["request_seq"]] = message
    elif message.get("type") == "event":
        if message["event"] == "output":
            text = message.get("body", {}).get("output", "")
            if sum(map(len, output)) < MAX_OUTPUT:
                output.append(text)
        else:
            events.append(message)
    return message


def send(command, arguments=None):
    seq[0] += 1
    body = json.dumps({"seq": seq[0], "type": "request", "command": command,
                       "arguments": arguments or {}}).encode("utf-8")
    adapter.stdin.write(b"Content-Length: %d\r\n\r\n" % len(body) + body)
    adapter.stdin.flush()
    return seq[0]


def wait_response(mine, deadline=float("inf")):
    while mine not in responses:
        take(deadline)
    response = responses.pop(mine)
    if not response.get("success"):
        raise RuntimeError(f"{response.get('command')}: {response.get('message', 'failed')}")
    return response.get("body") or {}


def request(command, arguments=None):
    return wait_response(send(command, arguments))


def wait_event(names, deadline=float("inf")):
    while True:
        for i, message in enumerate(events):
            if message["event"] in names:
                return events.pop(i)
        take(deadline)


def initialized_early():
    """Whether the adapter sends `initialized` before it is asked to launch.
    gdb (15) does, and its `launch` runs the program at once, refusing
    configuration while it runs; so the breakpoints must be set first."""
    try:
        wait_event({"initialized"}, time.monotonic() + EARLY)
        return True
    except TimeoutError:
        if time.monotonic() >= DEADLINE:
            raise
        return False


def set_breakpoints():
    by_file = {}
    for bp in REQ.get("breakpoints", []):
        by_file.setdefault(absolute(bp["path"]), []).append({"line": int(bp["line"])})
    for path, lines in sorted(by_file.items()):
        request("setBreakpoints", {"source": {"path": path}, "breakpoints": lines})


def thread_of(stopped):
    thread = stopped.get("body", {}).get("threadId")
    if thread is None:
        thread = request("threads").get("threads", [{"id": 1}])[0]["id"]
    return thread


def snapshot(stopped):
    body = stopped.get("body", {})
    thread = thread_of(stopped)
    frames = request("stackTrace", {"threadId": thread, "startFrame": 0, "levels": 10}).get("stackFrames", [])
    stop = {"reason": body.get("reason", "stopped"), "frames": [], "locals": []}
    for frame in frames:
        source = frame.get("source") or {}
        path = source.get("path") or source.get("name") or "?"
        rel = os.path.relpath(path, ROOT) if os.path.isabs(path) else path
        stop["frames"].append({"name": frame.get("name", "?"),
                               "path": path if rel.startswith("..") else rel,
                               "line": frame.get("line", 0)})
    if frames:
        for scope in request("scopes", {"frameId": frames[0]["id"]}).get("scopes", []):
            # gdb marks no scope expensive, its registers included.
            if scope.get("expensive") or scope.get("presentationHint") == "registers":
                continue
            for var in request("variables", {"variablesReference": scope["variablesReference"]}).get("variables", [])[:50]:
                stop["locals"].append({"name": var.get("name"), "value": str(var.get("value"))[:200],
                                       "type": var.get("type")})
    return thread, stop


try:
    request("initialize", {"clientID": "hearth", "clientName": "Hearth", "adapterID": "hearth",
                           "linesStartAt1": True, "columnsStartAt1": True, "pathFormat": "path",
                           "supportsVariableType": True})
    early = initialized_early()
    if early:
        set_breakpoints()
    if ATTACHED:
        start = send("attach", {"pid": int(REQ["pid"])})
    else:
        start = send("launch", {"program": absolute(REQ["program"]), "args": REQ.get("args", []),
                                "cwd": ROOT, "stopOnEntry": False})
    if not early:
        wait_event({"initialized"})
        set_breakpoints()
    done = send("configurationDone")
    wait_response(start)
    try:
        wait_response(done)
    except RuntimeError as e:
        # 'notStopped' (a reason the DAP specification names): the program
        # already runs, as gdb's does from `launch`, so configuration is over.
        if str(e) != "configurationDone: notStopped":
            raise
    # gdb answers an attach it could not make (the process is not the
    # person's to trace, or is gone) as if it had made it.
    if ATTACHED and not request("threads").get("threads"):
        raise RuntimeError(f"the debugger did not attach to process {int(REQ['pid'])}: "
                           "it may not be the person's to trace, or it has ended")
    wanted = max(1, min(int(REQ.get("stops", 1)), 5))
    while True:
        message = wait_event({"stopped", "exited", "terminated"})
        if message["event"] == "exited":
            result["exit_code"] = message.get("body", {}).get("exitCode")
            continue
        if message["event"] == "terminated":
            result["ended"] = "terminated"
            break
        if message.get("body", {}).get("reason") in ("attach", "entry"):
            # Not a stop the person asked for: gdb stops a process it
            # attaches to, and no entry stop is requested.
            request("continue", {"threadId": thread_of(message)})
            continue
        thread, stop = snapshot(message)
        result["stops"].append(stop)
        if len(result["stops"]) >= wanted:
            result["ended"] = "stops"
            break
        request("continue", {"threadId": thread})
except TimeoutError:
    result["ended"] = "timeout"
except Ended:
    result["ended"] = "adapter exited"
    result["adapter_error"] = " | ".join(errors[-5:])
except RuntimeError as e:
    result = {"ok": False, "error": str(e)}
finally:
    # The session never outlives the call. A launched program is stopped; an
    # attached process was running before the call and is detached, not
    # killed. The adapter gets a few seconds past the time limit to do it
    # cleanly (remove its breakpoints, let go of the process).
    DEADLINE = float("inf")
    try:
        wait_response(send("disconnect", {"terminateDebuggee": not ATTACHED}), time.monotonic() + 3)
    except Exception:
        pass
    if adapter.poll() is None:
        adapter.kill()
    adapter.wait()
result["output"] = "".join(output)[:MAX_OUTPUT]
out(result)
# Nothing the session started outlives it, whatever the adapter did with
# the program: end the whole process group, this helper included.
os.killpg(os.getpgrp(), signal.SIGKILL)
