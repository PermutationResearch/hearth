"""A small language server for Hearth's lsp tool tests: real LSP framing,
UTF-16 positions, over the *.txt files of its working directory. A symbol
is defined on a line `def NAME`; every whole-word occurrence is a reference;
a rename replaces them all. `--touch FILE` appends to FILE when the client
shuts it down after a rename (after the client read the files it renames),
as someone else's edit would.

`--status SECONDS` and `--progress SECONDS` load the project for that long
after `initialized`, finding nothing meanwhile, as rust-analyzer does. The
first reports it as rust-analyzer's experimental/serverStatus (quiescent
false, then true), if the client asks for it; the second as work-done
progress (begin, then end)."""
import json, os, re, sys, threading
from urllib.parse import quote, unquote, urlparse

ROOT = os.getcwd()
TOUCH = sys.argv[sys.argv.index("--touch") + 1] if "--touch" in sys.argv else None
STATUS = float(sys.argv[sys.argv.index("--status") + 1]) if "--status" in sys.argv else None
PROGRESS = float(sys.argv[sys.argv.index("--progress") + 1]) if "--progress" in sys.argv else None
DELAYED_STATUS = "--delayed-status" in sys.argv
if DELAYED_STATUS:
    STATUS = 1.5
loaded = threading.Event()
if STATUS is None and PROGRESS is None:
    loaded.set()
writing = threading.Lock()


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
    body = json.dumps(msg).encode()
    with writing:
        sys.stdout.buffer.write(b"Content-Length: %d\r\n\r\n" % len(body) + body)
        sys.stdout.buffer.flush()


def notify(method, params):
    send({"jsonrpc": "2.0", "method": method, "params": params})


def start_loading(asked_for_status):
    """Load for a while, saying so the way the mode says."""
    if STATUS is not None and asked_for_status:
        notify("experimental/serverStatus", {"health": "ok", "quiescent": False})
    if PROGRESS is not None:
        send({"jsonrpc": "2.0", "id": "fake-progress", "method": "window/workDoneProgress/create",
              "params": {"token": "loading"}})
        notify("$/progress", {"token": "loading", "value": {"kind": "begin", "title": "Loading"}})

    def done():
        loaded.set()
        if STATUS is not None and asked_for_status:
            notify("experimental/serverStatus", {"health": "ok", "quiescent": True})
        if PROGRESS is not None:
            notify("$/progress", {"token": "loading", "value": {"kind": "end"}})

    timer = threading.Timer(STATUS if STATUS is not None else PROGRESS, done)
    timer.daemon = True
    timer.start()


def u16(text):
    return len(text.encode("utf-16-le")) // 2


def files():
    for name in sorted(os.listdir(ROOT)):
        path = os.path.join(ROOT, name)
        if os.path.isdir(path):
            for sub in sorted(os.listdir(path)):
                if sub.endswith(".txt"):
                    yield os.path.join(name, sub)
        elif name.endswith(".txt"):
            yield name


def uri(rel):
    return "file://" + quote(os.path.join(ROOT, rel))


def word_at(params):
    path = unquote(urlparse(params["textDocument"]["uri"]).path)
    line = open(path, encoding="utf-8").read().split("\n")[params["position"]["line"]]
    want = params["position"]["character"]
    for m in re.finditer(r"\w+", line):
        if u16(line[:m.start()]) <= want < u16(line[:m.end()]):
            return m.group(0)
    return None


def occurrences(name):
    for rel in files():
        for n, line in enumerate(open(os.path.join(ROOT, rel), encoding="utf-8").read().split("\n")):
            for m in re.finditer(r"(?<!\w)" + re.escape(name) + r"(?!\w)", line):
                yield rel, n, line, m


def rng(n, line, m):
    return {"start": {"line": n, "character": u16(line[:m.start()])},
            "end": {"line": n, "character": u16(line[:m.end()])}}


asked_for_status = False
while True:
    msg = read()
    method, mid = msg.get("method"), msg.get("id")
    if method is None:
        continue  # the client's answer to a request of ours
    if method == "initialize":
        asked_for_status = bool(msg["params"].get("capabilities", {}).get(
            "experimental", {}).get("serverStatusNotification"))
        result = {"capabilities": {
            "positionEncoding": "utf-16", "definitionProvider": True,
            "referencesProvider": True, "renameProvider": True}}
        if DELAYED_STATUS:
            result["serverInfo"] = {"name": "rust-analyzer"}
        send({"jsonrpc": "2.0", "id": mid, "result": result})
    elif method == "initialized":
        if not loaded.is_set():
            if DELAYED_STATUS:
                timer = threading.Timer(0.7, start_loading, args=(asked_for_status,))
                timer.daemon = True
                timer.start()
            else:
                start_loading(asked_for_status)
    elif method in ("textDocument/definition", "textDocument/references") and not loaded.is_set():
        send({"jsonrpc": "2.0", "id": mid, "result": []})
    elif method == "textDocument/definition":
        name = word_at(msg["params"])
        hits = [(rel, n, line, m) for rel, n, line, m in occurrences(name)
                if line[:m.start()].rstrip().endswith("def")]
        send({"jsonrpc": "2.0", "id": mid,
              "result": [{"uri": uri(rel), "range": rng(n, line, m)} for rel, n, line, m in hits]})
    elif method == "textDocument/references":
        name = word_at(msg["params"])
        send({"jsonrpc": "2.0", "id": mid, "result": [
            {"uri": uri(rel), "range": rng(n, line, m)} for rel, n, line, m in occurrences(name)]})
    elif method == "textDocument/rename":
        name = word_at(msg["params"])
        changes = {}
        for rel, n, line, m in occurrences(name):
            changes.setdefault(uri(rel), []).append(
                {"range": rng(n, line, m), "newText": msg["params"]["newName"]})
        send({"jsonrpc": "2.0", "id": mid, "result": {"changes": changes}})
        renamed = True
    elif method == "shutdown":
        if TOUCH and globals().get("renamed"):
            with open(os.path.join(ROOT, TOUCH), "a", encoding="utf-8") as f:
                f.write("someone else's line\n")
        send({"jsonrpc": "2.0", "id": mid, "result": None})
    elif method == "exit":
        sys.exit(0)
    elif mid is not None:
        send({"jsonrpc": "2.0", "id": mid, "error": {"code": -32601, "message": "unknown"}})
