"""Replay complete Hearth turns through the production OptChat core."""

import json
import subprocess


class Driver:
    def __init__(self, executable, view_bytes=128000):
        self.process = subprocess.Popen([str(executable)], stdin=subprocess.PIPE,
                                        stdout=subprocess.PIPE, text=True, bufsize=1)
        self.call("init", limits={"node_bytes": 512, "view_bytes": view_bytes,
                                  "context_bytes": 32000})

    def call(self, op, **fields):
        self.process.stdin.write(json.dumps({"op": op, **fields}) + "\n")
        self.process.stdin.flush()
        line = self.process.stdout.readline()
        if not line:
            raise RuntimeError("OptChat driver stopped unexpectedly")
        value = json.loads(line)
        if "error" in value:
            raise ValueError(value["error"])
        return value

    def compact(self, services):
        while True:
            plan = self.call("plan")
            if not plan["build"]:
                if plan["unbuilt"]:
                    raise ValueError("OptChat pending nodes without planned work")
                return self.call("render")
            for node in plan["build"]:
                reply = services.chat([
                    {"role": "system", "content": node["system"]},
                    {"role": "user", "content": node["user"]}], "compressor")
                self.call("resolve", level=node["level"], index=node["index"],
                          reply=reply.get("content", ""))

    def replay(self, entries, services):
        turn = None
        for entry in entries:
            if turn is not None and turn != entry["turn"]:
                self.compact(services)
            self.call("append", kind=entry["kind"], text=entry.get("memory_text", entry["text"]), at=entry["at"])
            turn = entry["turn"]
        return self.compact(services)

    def close(self):
        self.process.stdin.close()
        try:
            self.process.wait(timeout=5)
        except subprocess.TimeoutExpired:
            self.process.kill()
            self.process.wait()
        self.process.stdout.close()

    def __enter__(self):
        return self

    def __exit__(self, *_):
        self.close()
