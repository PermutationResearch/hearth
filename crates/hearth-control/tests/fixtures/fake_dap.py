"""A small debug adapter for Hearth's debug tool tests: real DAP framing over
stdio. The "program" is a text file, one statement per line:
`let NAME = VALUE`, `print TEXT`, or `hang` (never finishes). A breakpoint
stops before its line runs; the locals are the names set so far. The
adapter stays up until the client disconnects. An attach runs
`attached.txt` as the process's code; a disconnect that asks to terminate
the debuggee kills the attached process. With `--leaky` it starts a
stand-in debuggee (`sleep 3001`) and never stops it, as a careless adapter
might."""
import json, os, signal, subprocess, sys, time

LEAKY = "--leaky" in sys.argv

seq = [0]


def read():
    length = None
    while True:
        line = sys.stdin.buffer.readline()
        if not line:
            sys.exit(0)
        line = line.strip()
        if not line:
            break
        if line.lower().startswith(b"content-length:"):
            length = int(line.split(b":", 1)[1])
    return json.loads(sys.stdin.buffer.read(length))


def send(msg):
    seq[0] += 1
    msg["seq"] = seq[0]
    body = json.dumps(msg).encode()
    sys.stdout.buffer.write(b"Content-Length: %d\r\n\r\n" % len(body) + body)
    sys.stdout.buffer.flush()


def respond(req, body=None):
    send({"type": "response", "request_seq": req["seq"], "success": True,
          "command": req["command"], "body": body or {}})


def event(name, body=None):
    send({"type": "event", "event": name, "body": body or {}})


program, lines, breaks, at, local, attached = None, [], set(), 0, {}, None


def run():
    """Run from the current line to the next breakpoint or the end."""
    global at
    first = True
    while at < len(lines):
        if (at + 1) in breaks and not first:
            event("stopped", {"reason": "breakpoint", "threadId": 1})
            return
        first = False
        statement = lines[at].strip()
        if statement == "hang":
            while True:
                time.sleep(1)
        if statement.startswith("let "):
            name, value = statement[4:].split("=", 1)
            local[name.strip()] = value.strip()
        elif statement.startswith("print "):
            event("output", {"category": "stdout", "output": statement[6:] + "\n"})
        at += 1
    event("exited", {"exitCode": 0})
    event("terminated")


while True:
    req = read()
    command = req.get("command")
    args = req.get("arguments", {})
    if command == "initialize":
        respond(req, {"supportsConfigurationDoneRequest": True})
        event("initialized")
    elif command == "launch":
        if LEAKY:
            subprocess.Popen(["sleep", "3001"])
        program = args["program"]
        lines = open(program, encoding="utf-8").read().split("\n")
        respond(req)
    elif command == "attach":
        attached = int(args["pid"])
        program = os.path.join(os.getcwd(), "attached.txt")
        lines = open(program, encoding="utf-8").read().split("\n")
        respond(req)
    elif command == "setBreakpoints":
        breaks |= {b["line"] for b in args.get("breakpoints", [])}
        respond(req, {"breakpoints": [{"verified": True, "line": b["line"]} for b in args["breakpoints"]]})
    elif command == "configurationDone":
        respond(req)
        if (at + 1) in breaks:
            event("stopped", {"reason": "breakpoint", "threadId": 1})
        else:
            run()
    elif command == "threads":
        respond(req, {"threads": [{"id": 1, "name": "main"}]})
    elif command == "stackTrace":
        respond(req, {"stackFrames": [{"id": 1, "name": "main", "line": at + 1, "column": 1,
                                       "source": {"path": program}}], "totalFrames": 1})
    elif command == "scopes":
        respond(req, {"scopes": [{"name": "Locals", "variablesReference": 7, "expensive": False}]})
    elif command == "variables":
        respond(req, {"variables": [{"name": k, "value": v, "type": "int", "variablesReference": 0}
                                    for k, v in sorted(local.items())]})
    elif command == "continue":
        respond(req, {"allThreadsContinued": True})
        run()
    elif command == "disconnect":
        if attached and args.get("terminateDebuggee"):
            os.kill(attached, signal.SIGKILL)
        respond(req)
        sys.exit(0)
    else:
        send({"type": "response", "request_seq": req["seq"], "success": False,
              "command": command, "message": "unsupported"})
