"""A small language server for Hearth's lsp tool tests: real LSP framing,
UTF-16 positions, over the *.txt files of its working directory. A symbol
is defined on a line `def NAME`; every whole-word occurrence is a reference;
a rename replaces them all. `--touch FILE` appends to FILE when the client
shuts it down after a rename (after the client read the files it renames),
as someone else's edit would."""
import json, os, re, sys
from urllib.parse import quote, unquote, urlparse

ROOT = os.getcwd()
TOUCH = sys.argv[sys.argv.index("--touch") + 1] if "--touch" in sys.argv else None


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
    sys.stdout.buffer.write(b"Content-Length: %d\r\n\r\n" % len(body) + body)
    sys.stdout.buffer.flush()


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


while True:
    msg = read()
    method, mid = msg.get("method"), msg.get("id")
    if method == "initialize":
        send({"jsonrpc": "2.0", "id": mid, "result": {"capabilities": {
            "positionEncoding": "utf-16", "definitionProvider": True,
            "referencesProvider": True, "renameProvider": True}}})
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
