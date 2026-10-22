"""A small debug adapter for Hearth's debug tool tests: real DAP framing over
stdio. The "program" is a text file, one statement per line:
`let NAME = VALUE`, `print TEXT`, or `hang` (never finishes). A breakpoint
stops before its line runs; the locals are the names set so far. The
adapter stays up until the client disconnects. An attach runs
`attached.txt` as the process's code; a disconnect that asks to terminate
the debuggee kills the attached process. With `--leaky` it starts a
stand-in debuggee (`sleep 3001`) and never stops it, as a careless adapter
might.

With `--gdb15` it behaves as gdb 15's adapter does: `launch` runs the
program at once with the breakpoints set so far, `configurationDone`
answers 'notStopped' (the program runs), an attach stops the process
(reason "attach") until the client continues, a Registers scope is not
marked expensive, and variables have types only if the client said it
supports them. With `--refuse-attach` too, an attach the person may not
make is answered as made, with no threads."""
import json, os, signal, subprocess, sys, time

LEAKY = "--leaky" in sys.argv
GDB15 = "--gdb15" in sys.argv
REFUSE = "--refuse-attach" in sys.argv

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
typed = True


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
        typed = not GDB15 or bool(args.get("supportsVariableType"))
        respond(req, {"supportsConfigurationDoneRequest": True})
        event("initialized")
    elif command == "launch":
        if LEAKY:
            subprocess.Popen(["sleep", "3001"])
        program = args["program"]
        lines = open(program, encoding="utf-8").read().split("\n")
        respond(req)
        if GDB15:
            run()
    elif command == "attach":
        respond(req)
        if not (GDB15 and REFUSE):
            attached = int(args["pid"])
            program = os.path.join(os.getcwd(), "attached.txt")
            lines = open(program, encoding="utf-8").read().split("\n")
            if GDB15:
                event("stopped", {"reason": "attach", "threadId": 1})
    elif command == "setBreakpoints":
        breaks |= {b["line"] for b in args.get("breakpoints", [])}
        respond(req, {"breakpoints": [{"verified": True, "line": b["line"]} for b in args["breakpoints"]]})
    elif command == "configurationDone":
        if GDB15:
            send({"type": "response", "request_seq": req["seq"], "success": False,
                  "command": command, "message": "notStopped"})
            continue
        respond(req)
        if (at + 1) in breaks:
            event("stopped", {"reason": "breakpoint", "threadId": 1})
        else:
            run()
    elif command == "threads":
        respond(req, {"threads": [{"id": 1, "name": "main"}] if lines else []})
    elif command == "stackTrace":
        respond(req, {"stackFrames": [{"id": 1, "name": "main", "line": at + 1, "column": 1,
                                       "source": {"path": program}}], "totalFrames": 1})
    elif command == "scopes":
        scopes = [{"name": "Locals", "presentationHint": "locals", "variablesReference": 7,
                   "expensive": False}]
        if GDB15:
            scopes.append({"name": "Registers", "presentationHint": "registers",
                           "variablesReference": 8, "expensive": False})
        respond(req, {"scopes": scopes})
    elif command == "variables":
        if args.get("variablesReference") == 8:
            values = [("pc", "0x400123"), ("sp", "0x7ffc0000")]
        else:
            values = sorted(local.items())
        respond(req, {"variables": [dict({"name": k, "value": v, "variablesReference": 0},
                                         **({"type": "int"} if typed else {}))
                                    for k, v in values]})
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
