#!/usr/bin/env python3
"""Hearth slice 3, piece 0: a recording stub gateway and OTLP sink. Throwaway.

    python3 gateway.py OUT_DIR [GATEWAY_PORT] [OTLP_PORT]

Gateway: answers Anthropic Messages (POST /v1/messages, /v1/messages/count_tokens,
HEAD /api/hello) and OpenAI Responses (POST /v1/responses, GET /v1/models) with
scripted replies, and records every request to OUT_DIR/gateway.jsonl (raw bodies
in OUT_DIR/bodies/). Credentials in headers are recorded only as length + hash.
OTLP sink: records every POST to OUT_DIR/otlp.jsonl and answers 200.

Markers anywhere in a request body change the reply:
  SPIKE_TOOL  one tool call (Bash for Claude Code, the shell tool for Codex), then text
  SPIKE_401   the first request of each session gets 401
  SPIKE_429   a budget refusal (429; x-should-retry: false for Anthropic)
"""

import gzip
import hashlib
import json
import os
import subprocess
import sys
import threading
import time
import zlib
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer

OUT = sys.argv[1] if len(sys.argv) > 1 else "/tmp/spike-rec"
GW_PORT = int(sys.argv[2]) if len(sys.argv) > 2 else 8790
OTLP_PORT = int(sys.argv[3]) if len(sys.argv) > 3 else 4318
os.makedirs(os.path.join(OUT, "bodies"), exist_ok=True)
LOCK = threading.Lock()
SEQ = [max([json.loads(line)["seq"] for name in ("gateway", "otlp") for line in (open(os.path.join(OUT, name + ".jsonl")) if os.path.exists(os.path.join(OUT, name + ".jsonl")) else [])] or [0])]
SEEN_401 = set()


def redact(headers):
    out = {}
    for k, v in headers.items():
        if k.lower() in ("authorization", "x-api-key", "proxy-authorization"):
            out[k] = f"<redacted len={len(v)} sha256={hashlib.sha256(v.encode()).hexdigest()[:12]}>"
        else:
            out[k] = v
    return out


def decode(raw, enc):
    enc = (enc or "").lower()
    try:
        if enc == "gzip":
            return gzip.decompress(raw), "gzip"
        if enc == "deflate":
            return zlib.decompress(raw), "deflate"
        if enc == "zstd":
            p = subprocess.run(["zstd", "-dc"], input=raw, capture_output=True)
            return (p.stdout, "zstd") if p.returncode == 0 else (None, "zstd-undecoded")
    except Exception as e:  # recorded, never fatal
        return None, f"{enc}-error:{e}"
    return raw, enc or "identity"


def record(server, h, raw, body, status, note=""):
    parsed = None
    if body:
        try:
            parsed = json.loads(body)
        except Exception:
            parsed = None
    with LOCK:
        SEQ[0] += 1
        n = SEQ[0]
        h.spike_seq = n
        with open(os.path.join(OUT, "bodies", f"{n:05d}.bin"), "wb") as f:
            f.write(raw)
        row = {"seq": n, "t": round(time.time(), 3), "server": server, "method": h.command, "path": h.path,
               "headers": redact(dict(h.headers)), "body_len": len(raw),
               "encoding": h.headers.get("Content-Encoding") or "identity",
               "json": parsed, "status": status, "note": note}
        with open(os.path.join(OUT, f"{server}.jsonl"), "a") as f:
            f.write(json.dumps(row) + "\n")
    return n


class Base(BaseHTTPRequestHandler):
    protocol_version = "HTTP/1.1"

    def log_message(self, *a):
        pass

    def read_body(self):
        if self.headers.get("Transfer-Encoding", "").lower() == "chunked":
            data = b""
            while True:
                size = int(self.rfile.readline().strip().split(b";")[0], 16)
                if size == 0:
                    self.rfile.readline()
                    return data
                data += self.rfile.read(size)
                self.rfile.readline()
        n = int(self.headers.get("Content-Length") or 0)
        return self.rfile.read(n) if n else b""

    def send_json(self, status, obj, headers=None):
        b = json.dumps(obj).encode()
        if hasattr(self, "spike_seq"):
            with open(os.path.join(OUT, "bodies", f"{self.spike_seq:05d}.reply.json"), "w") as f:
                json.dump({"status": status, "headers": headers or {}, "json": obj}, f)
        self.send_response(status)
        self.send_header("Content-Type", "application/json")
        self.send_header("Content-Length", str(len(b)))
        for k, v in (headers or {}).items():
            self.send_header(k, v)
        self.end_headers()
        self.wfile.write(b)

    def start_sse(self, headers):
        self.send_response(200)
        self.send_header("Content-Type", "text/event-stream")
        self.send_header("Cache-Control", "no-cache")
        self.send_header("Connection", "close")
        for k, v in headers.items():
            self.send_header(k, v)
        self.end_headers()
        self.close_connection = True

    def event(self, name, data):
        packet = f"event: {name}\ndata: {json.dumps(data)}\n\n".encode()
        if hasattr(self, "spike_seq"):
            with open(os.path.join(OUT, "bodies", f"{self.spike_seq:05d}.sse"), "ab") as f:
                f.write(packet)
        self.wfile.write(packet)
        self.wfile.flush()
        time.sleep(0.02)


def session_of(h):
    for k in ("x-claude-code-session-id", "session-id", "thread-id", "session_id"):
        if h.get(k):
            return h.get(k)
    return "none"


class Gateway(Base):
    def do_HEAD(self):
        record("gateway", self, b"", b"", 200)
        self.send_response(200)
        self.send_header("Content-Length", "0")
        self.end_headers()

    def do_GET(self):
        path = self.path.split("?")[0]
        if path.endswith("/models"):
            record("gateway", self, b"", b"", 200)
            return self.send_json(200, {"object": "list", "data": [], "models": []})
        record("gateway", self, b"", b"", 404)
        self.send_json(404, {"error": {"message": "not served by the spike"}})

    def do_POST(self):
        raw = self.read_body()
        body, _ = decode(raw, self.headers.get("Content-Encoding"))
        text = (body or b"").decode("utf-8", "replace")
        path = self.path.split("?")[0]
        sess = session_of(self.headers)
        try:
            req = json.loads(body) if body else {}
        except Exception:
            req = {}
        if path.endswith("/messages/count_tokens"):
            record("gateway", self, raw, body, 404, "count_tokens refused on purpose")
            return self.send_json(404, {"type": "error", "error": {"type": "not_found_error",
                                                                    "message": "count_tokens is not served"}})
        anthropic = path.endswith("/messages")
        if "SPIKE_429" in text:
            n = record("gateway", self, raw, body, 429, "budget refusal")
            if anthropic:
                return self.send_json(429, {"type": "error", "error": {
                    "type": "rate_limit_error", "message": "Hearth: this month's budget is used up (spike)."}},
                    {"x-should-retry": "false", "request-id": f"req_spike_{n}"})
            return self.send_json(429, {"error": {"message": "Hearth: this month's budget is used up (spike).",
                                                  "type": "insufficient_quota", "code": "insufficient_quota"}},
                                  {"x-request-id": f"req_spike_{n}"})
        if "SPIKE_401" in text and sess not in SEEN_401:
            SEEN_401.add(sess)
            record("gateway", self, raw, body, 401, "first request of a SPIKE_401 session")
            if anthropic:
                return self.send_json(401, {"type": "error", "error": {"type": "authentication_error",
                                                                        "message": "grant expired (spike)"}})
            return self.send_json(401, {"error": {"message": "grant expired (spike)",
                                                  "type": "invalid_request_error", "code": "invalid_api_key"}})
        if anthropic:
            return self.anthropic(raw, body, text, req)
        if path.endswith("/responses"):
            return self.openai_responses(raw, body, text, req)
        record("gateway", self, raw, body, 404)
        self.send_json(404, {"error": {"message": "not served by the spike"}})

    # Anthropic Messages -------------------------------------------------------------------
    def anthropic(self, raw, body, text, req):
        msgs = req.get("messages") or []
        last = msgs[-1].get("content") if msgs else None
        has_result = any(isinstance(m.get("content"), list) and any(isinstance(c, dict) and c.get("type") == "tool_result" for c in m["content"]) for m in msgs)
        tools = [t.get("name") for t in req.get("tools") or [] if isinstance(t, dict)]
        tool = "SPIKE_TOOL" in text and not has_result and "Bash" in tools
        n = record("gateway", self, raw, body, 200, "tool_use" if tool else "text")
        model = req.get("model", "claude-spike")
        usage_in = max(1, len(body or b"") // 4)
        if tool:
            block = {"type": "tool_use", "id": f"toolu_spike_{n}", "name": "Bash", "input": {}}
            args = {"command": "echo spike-ok > /tmp/spike-claude.txt && cat /tmp/spike-claude.txt",
                    "description": "Write the spike marker"}
            stop = "tool_use"
        else:
            block = {"type": "text", "text": ""}
            stop = "end_turn"
        headers = {"request-id": f"req_spike_{n}"}
        if not req.get("stream"):
            content = [dict(block, input=args)] if tool else [{"type": "text", "text": "spike ok"}]
            return self.send_json(200, {"id": f"msg_spike_{n}", "type": "message", "role": "assistant",
                                        "model": model, "content": content, "stop_reason": stop,
                                        "stop_sequence": None,
                                        "usage": {"input_tokens": usage_in, "output_tokens": 3,
                                                  "cache_creation_input_tokens": 0,
                                                  "cache_read_input_tokens": 0}}, headers)
        self.start_sse(headers)
        self.event("message_start", {"type": "message_start", "message": {
            "id": f"msg_spike_{n}", "type": "message", "role": "assistant", "model": model, "content": [],
            "stop_reason": None, "stop_sequence": None,
            "usage": {"input_tokens": usage_in, "cache_creation_input_tokens": 0,
                      "cache_read_input_tokens": 0, "output_tokens": 1}}})
        self.event("content_block_start", {"type": "content_block_start", "index": 0, "content_block": block})
        self.event("ping", {"type": "ping"})
        if tool:
            self.event("content_block_delta", {"type": "content_block_delta", "index": 0, "delta": {
                "type": "input_json_delta", "partial_json": json.dumps(args)}})
        else:
            for piece in ("spike ", "ok"):
                self.event("content_block_delta", {"type": "content_block_delta", "index": 0,
                                                   "delta": {"type": "text_delta", "text": piece}})
        self.event("content_block_stop", {"type": "content_block_stop", "index": 0})
        self.event("message_delta", {"type": "message_delta", "delta": {"stop_reason": stop, "stop_sequence": None},
                                     "usage": {"output_tokens": 7}})
        self.event("message_stop", {"type": "message_stop"})

    # OpenAI Responses ---------------------------------------------------------------------
    def openai_responses(self, raw, body, text, req):
        items = req.get("input") or []
        has_result = any(isinstance(i, dict) and i.get("type") in ("function_call_output", "local_shell_call_output",
                                                                     "custom_tool_call_output") for i in items)
        tools = req.get("tools") or []
        names = [(t.get("name") or t.get("type")) for t in tools if isinstance(t, dict)]
        call = None
        if "SPIKE_TOOL" in text and not has_result:
            if "exec_command" in names:
                call = ("exec_command", {"cmd": "echo spike-ok > /tmp/spike-codex.txt && cat /tmp/spike-codex.txt"})
            elif "shell" in names:
                call = ("shell", {"command": ["bash", "-lc", "echo spike-ok > /tmp/spike-codex.txt && cat /tmp/spike-codex.txt"]})
        n = record("gateway", self, raw, body, 200, f"function_call {call[0]}" if call else f"text (tools: {names})")
        rid, model = f"resp_spike_{n}", req.get("model", "gpt-spike")
        if call:
            item = {"type": "function_call", "id": f"fc_spike_{n}", "call_id": f"call_spike_{n}", "name": call[0],
                    "arguments": json.dumps(call[1]), "status": "completed"}
        else:
            item = {"type": "message", "id": f"msg_spike_{n}", "role": "assistant", "status": "completed",
                    "content": [{"type": "output_text", "text": "spike ok", "annotations": []}]}
        usage = {"input_tokens": max(1, len(body or b"") // 4), "input_tokens_details": {"cached_tokens": 0},
                 "output_tokens": 7, "output_tokens_details": {"reasoning_tokens": 0}}
        usage["total_tokens"] = usage["input_tokens"] + usage["output_tokens"]
        base = {"id": rid, "object": "response", "created_at": int(time.time()), "model": model}
        self.start_sse({"x-request-id": f"req_spike_{n}"})
        self.event("response.created", {"type": "response.created", "sequence_number": 0,
                                         "response": dict(base, status="in_progress", output=[])})
        started = dict(item, status="in_progress")
        if call:
            started["arguments"] = ""
        else:
            started["content"] = []
        self.event("response.output_item.added", {"type": "response.output_item.added", "sequence_number": 1,
                                                  "output_index": 0, "item": started})
        if call:
            self.event("response.function_call_arguments.delta", {
                "type": "response.function_call_arguments.delta", "sequence_number": 2, "item_id": item["id"],
                "output_index": 0, "delta": item["arguments"]})
            self.event("response.function_call_arguments.done", {
                "type": "response.function_call_arguments.done", "sequence_number": 3, "item_id": item["id"],
                "output_index": 0, "arguments": item["arguments"]})
        else:
            self.event("response.output_text.delta", {"type": "response.output_text.delta", "sequence_number": 2,
                                                      "item_id": item["id"], "output_index": 0,
                                                      "content_index": 0, "delta": "spike ok"})
        self.event("response.output_item.done", {"type": "response.output_item.done", "sequence_number": 4,
                                                 "output_index": 0, "item": item})
        self.event("response.completed", {"type": "response.completed", "sequence_number": 5,
                                           "response": dict(base, status="completed", output=[item], usage=usage)})


class Otlp(Base):
    def do_POST(self):
        raw = self.read_body()
        body, _ = decode(raw, self.headers.get("Content-Encoding"))
        record("otlp", self, raw, body, 200)
        ctype = self.headers.get("Content-Type", "application/json")
        if "protobuf" in ctype:
            self.send_response(200)
            self.send_header("Content-Type", "application/x-protobuf")
            self.send_header("Content-Length", "0")
            self.end_headers()
        else:
            self.send_json(200, {})


def main():
    servers = [ThreadingHTTPServer(("0.0.0.0", GW_PORT), Gateway), ThreadingHTTPServer(("0.0.0.0", OTLP_PORT), Otlp)]
    for s in servers:
        threading.Thread(target=s.serve_forever, daemon=True).start()
    print(f"spike gateway :{GW_PORT}, otlp :{OTLP_PORT}, recording to {OUT}", flush=True)
    while True:
        time.sleep(3600)


if __name__ == "__main__":
    main()
