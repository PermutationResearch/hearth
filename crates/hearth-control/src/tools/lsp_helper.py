"""One language-server request on a Hearth machine, run by the lsp tools.

Hearth sends this program on stdin (`python3 - REQUEST`); nothing is
installed. It starts the configured server in the working directory, as the
person, over stdio (no port), makes one request and prints one JSON line.
The server is stopped before it exits; Hearth's process group kill covers a
timeout or a cancel.
"""
import hashlib, json, os, queue, re, shlex, subprocess, sys, threading, time
from urllib.parse import quote, unquote, urlparse

REQ = json.loads(sys.argv[1])
DEADLINE = time.monotonic() + float(REQ.get("timeout", 120))
ROOT = os.getcwd()
RETRY = {-32801, -32802, -32800}  # content modified, server/request cancelled
QUIET = 0.3  # seconds without a message after which a server not saying otherwise is ready
LANGUAGES = {"rs": "rust", "py": "python", "go": "go", "ts": "typescript", "tsx": "typescriptreact",
             "js": "javascript", "jsx": "javascriptreact", "c": "c", "h": "c", "cc": "cpp", "cpp": "cpp"}


def out(obj):
    sys.stdout.write(json.dumps(obj, sort_keys=True) + "\n")
    sys.stdout.flush()


def fail(message):
    out({"ok": False, "error": message})
    sys.exit(0)


def absolute(path):
    return path if os.path.isabs(path) else os.path.normpath(os.path.join(ROOT, path))


def to_uri(path):
    return "file://" + quote(absolute(path))


def from_uri(uri):
    path = unquote(urlparse(uri).path)
    rel = os.path.relpath(path, ROOT)
    return path if rel.startswith("..") else rel


def units(text, encoding):
    if encoding == "utf-8":
        return len(text.encode("utf-8"))
    if encoding == "utf-32":
        return len(text)
    return len(text.encode("utf-16-le")) // 2


def index_of(line, unit, encoding):
    """The str index of a position counted in the encoding's code units."""
    count = 0
    for i, ch in enumerate(line):
        if count >= unit:
            return i
        count += units(ch, encoding)
    return len(line)


argv = shlex.split(REQ["server"])
try:
    server = subprocess.Popen(argv, stdin=subprocess.PIPE, stdout=subprocess.PIPE,
                              stderr=subprocess.PIPE, cwd=ROOT)
except FileNotFoundError:
    fail(f"language server `{argv[0]}` is not installed on this machine")

inbox = queue.Queue()
errors = []


def read_messages():
    stream = server.stdout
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
        if length is None:
            continue
        inbox.put(json.loads(stream.read(length)))


def read_errors():
    for line in server.stderr:
        errors.append(line.decode("utf-8", "replace").rstrip())
        del errors[:-20]


threading.Thread(target=read_messages, daemon=True).start()
threading.Thread(target=read_errors, daemon=True).start()
next_id = [0]
progress = set()  # work-done progress the server has begun and not ended
status = {}  # the server's last experimental/serverStatus (rust-analyzer), if it sent one


def send(message):
    body = json.dumps(message).encode("utf-8")
    server.stdin.write(b"Content-Length: %d\r\n\r\n" % len(body) + body)
    server.stdin.flush()


def receive(timeout=None):
    remaining = DEADLINE - time.monotonic()
    if remaining <= 0:
        fail("the language server did not answer in time")
    try:
        message = inbox.get(timeout=remaining if timeout is None else min(timeout, remaining))
    except queue.Empty:
        if timeout is None:
            fail("the language server did not answer in time")
        return None
    if message is None:
        fail("the language server exited: " + " | ".join(errors[-5:]))
    return message


def answer(message):
    """Answer what the server asks the client, and note what it reports."""
    method = message["method"]
    params = message.get("params") or {}
    if "id" in message:
        items = params.get("items", [])
        result = [None] * len(items) if method == "workspace/configuration" else None
        send({"jsonrpc": "2.0", "id": message["id"], "result": result})
    elif method == "$/progress":
        kind = (params.get("value") or {}).get("kind")
        if kind == "begin":
            progress.add(json.dumps(params.get("token")))
        elif kind == "end":
            progress.discard(json.dumps(params.get("token")))
    elif method == "experimental/serverStatus":
        status.clear()
        status.update(params)


def settle(require_status=False):
    """Wait until the server has loaded the project. A server asked while it
    is still loading answers from what it has so far, often nothing (as
    rust-analyzer does). One that reports its status is ready once it says it
    is quiescent. Rust-analyzer must send that status before silence counts
    as readiness; other servers can use the quiet fallback when no work-done
    progress is open."""
    quiet_since = time.monotonic()
    while True:
        if status:
            if status.get("quiescent"):
                return
        elif not require_status and not progress and time.monotonic() - quiet_since >= QUIET:
            return
        if DEADLINE - time.monotonic() <= 0:
            fail("the language server was still loading the project when the time ran out")
        message = receive(0.1)
        if message is None:
            continue
        if "method" in message:
            answer(message)
        quiet_since = time.monotonic()


def request(method, params):
    while True:
        next_id[0] += 1
        mine = next_id[0]
        send({"jsonrpc": "2.0", "id": mine, "method": method, "params": params})
        while True:
            message = receive()
            if "method" in message:
                answer(message)
                continue
            if message.get("id") == mine:
                break
        if "error" in message:
            if message["error"].get("code") in RETRY and time.monotonic() < DEADLINE - 1:
                time.sleep(0.5)
                continue
            fail(f"{method} failed: {message['error'].get('message', message['error'])}")
        return message.get("result")


def notify(method, params):
    send({"jsonrpc": "2.0", "method": method, "params": params})


def stop():
    try:
        request("shutdown", None)
        notify("exit", None)
        server.wait(timeout=2)
    except Exception:
        pass
    if server.poll() is None:
        server.kill()


path = REQ["path"]
try:
    with open(absolute(path), "rb") as f:
        text = f.read().decode("utf-8")
except (OSError, UnicodeDecodeError) as e:
    fail(f"cannot read {path} as UTF-8 text: {e}")
lines = text.split("\n")
line_no = int(REQ["line"]) - 1
if not 0 <= line_no < len(lines):
    fail(f"{path} has no line {line_no + 1}")
symbol = REQ["symbol"]
word = re.escape(symbol)
if re.fullmatch(r"\w+", symbol):
    word = r"(?<!\w)" + word + r"(?!\w)"
found = re.search(word, lines[line_no])
if not found:
    fail(f"`{symbol}` is not on line {line_no + 1} of {path}")

init = request("initialize", {
    "processId": os.getpid(), "rootUri": to_uri(ROOT),
    "workspaceFolders": [{"uri": to_uri(ROOT), "name": os.path.basename(ROOT) or "root"}],
    "capabilities": {
        "general": {"positionEncodings": ["utf-8", "utf-16"]},
        "textDocument": {"definition": {}, "references": {}, "rename": {}, "synchronization": {}},
        "workspace": {"workspaceEdit": {"documentChanges": True}, "configuration": True},
        "window": {"workDoneProgress": True},
        "experimental": {"serverStatusNotification": True},
    },
}) or {}
encoding = init.get("capabilities", {}).get("positionEncoding", "utf-16")
notify("initialized", {})
ext = os.path.splitext(path)[1].lstrip(".")
notify("textDocument/didOpen", {"textDocument": {
    "uri": to_uri(path), "languageId": LANGUAGES.get(ext, ext), "version": 1, "text": text}})
server_info = init.get("serverInfo") or {}
settle(require_status=isinstance(server_info, dict) and server_info.get("name") == "rust-analyzer")
position = {"line": line_no, "character": units(lines[line_no][:found.start()], encoding)}
where = {"textDocument": {"uri": to_uri(path)}, "position": position}


def file_lines(p, cache={}):
    if p not in cache:
        try:
            with open(absolute(p), "rb") as f:
                cache[p] = f.read().decode("utf-8").split("\n")
        except (OSError, UnicodeDecodeError):
            cache[p] = []
    return cache[p]


op = REQ["op"]
if op in ("definition", "references"):
    if op == "definition":
        result = request("textDocument/definition", where)
    else:
        result = request("textDocument/references", dict(where, context={"includeDeclaration": True}))
    if isinstance(result, dict):
        result = [result]
    places = set()
    for item in result or []:
        uri = item.get("targetUri", item.get("uri"))
        rng = item.get("targetSelectionRange", item.get("range"))
        p = from_uri(uri)
        text_lines = file_lines(p)
        l = rng["start"]["line"]
        line_text = text_lines[l] if l < len(text_lines) else ""
        column = index_of(line_text, rng["start"]["character"], encoding) + 1
        places.add((p, l + 1, column, line_text.strip()[:200]))
    stop()
    out({"ok": True, "encoding": encoding,
         "places": [{"path": p, "line": l, "column": c, "text": t} for p, l, c, t in sorted(places)]})
elif op == "rename":
    result = request("textDocument/rename", dict(where, newName=REQ["new_name"])) or {}
    edits = {}
    for change in result.get("documentChanges", []):
        if "kind" in change:
            stop()
            fail(f"the rename needs a file {change['kind']}, which Hearth does not apply")
        edits.setdefault(change["textDocument"]["uri"], []).extend(change["edits"])
    for uri, items in result.get("changes", {}).items():
        edits.setdefault(uri, []).extend(items)
    files = []
    for uri, items in sorted(edits.items()):
        p = from_uri(uri)
        with open(absolute(p), "rb") as f:
            content = f.read()
        text_lines = content.decode("utf-8").split("\n")
        starts, at = [], 0
        for l in text_lines:
            starts.append(at)
            at += len(l.encode("utf-8")) + 1

        def offset(pos):
            l = pos["line"]
            if l >= len(text_lines):
                return len(content)
            i = index_of(text_lines[l], pos["character"], encoding)
            return starts[l] + len(text_lines[l][:i].encode("utf-8"))

        spans = sorted({(offset(e["range"]["start"]), offset(e["range"]["end"]), e["newText"]) for e in items})
        files.append({"path": p, "sha256": hashlib.sha256(content).hexdigest(),
                      "edits": [{"start": s, "end": e, "new_text": t} for s, e, t in spans]})
    stop()
    out({"ok": True, "encoding": encoding, "files": files})
else:
    stop()
    fail(f"unknown operation {op}")
