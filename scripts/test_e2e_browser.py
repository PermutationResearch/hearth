"""The smoke tests' browser helper against a stub control plane and sign-in form.

The stub enforces what `guard` in crates/hearth-control/src/http.rs enforces: a
session cookie, the Origin and the CSRF header on anything that changes state. It
proves the helper's requests and failures, not a real provider or control plane;
the smoke tests that use it do that. No VM, Postgres or privilege is used.
"""
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path
import http.cookies
import json
import os
import re
import subprocess
import tempfile
import threading
import unittest
from urllib.parse import parse_qs, urlparse

LIBRARY = Path(__file__).parent / "lib" / "e2e.sh"
PASSWORD = "fixture-password"
TOKEN_CANNOT = re.compile(
    r"""(?:\bas(?:_alice)?(?: "[^"]+"| '[^']+'| \$\w+)?|"\$HEARTH"|'\$HEARTH')\s+"""
    r"(?:machine (?:create|stop|delete|share|resize|clone|restore|fence)|thread approve|team add)\b"
)


class Stub(BaseHTTPRequestHandler):
    def log_message(self, *args):
        pass

    def reply(self, status, body=b"", headers=()):
        self.send_response(status)
        for name, value in headers:
            self.send_header(name, value)
        self.send_header("Content-Length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)

    def json_reply(self, status, value):
        self.reply(status, json.dumps(value, separators=(",", ":")).encode())

    def session(self):
        cookie = http.cookies.SimpleCookie(self.headers.get("Cookie", ""))
        return cookie["hearth_session"].value if "hearth_session" in cookie else None

    def body(self):
        return self.rfile.read(int(self.headers.get("Content-Length") or 0)).decode()

    def do_GET(self):
        state = self.server.state
        path = urlparse(self.path).path
        if path == "/auth/web/login":
            state["forms"] += 1
            if state["no_form"]:
                self.reply(200, b"<html>no form here</html>")
            else:
                self.reply(200, b'<form action="/dex/auth/local/login?back=a&amp;req=b"></form>')
        elif path == "/auth/callback":
            state["sessions"] += 1
            token = f"session-{state['sessions']}"
            self.reply(303, headers=[
                ("Set-Cookie", f"hearth_session={token}; Path=/; HttpOnly; SameSite=Lax"),
                ("Location", "/"),
            ])
        elif path == "/":
            self.reply(200, b"console")
        elif path == "/api/v1/csrf":
            token = self.session()
            if token is None:
                self.json_reply(401, {"error": "signed out"})
            else:
                self.json_reply(200, {"csrf": f"csrf-{token}"})
        else:
            self.reply(404)

    def do_POST(self):
        path = urlparse(self.path).path
        if path == "/dex/auth/local/login":
            form = parse_qs(self.body())
            query = parse_qs(urlparse(self.path).query)
            self.server.state["signed_in"].append(form.get("login", [""])[0])
            good = form.get("password") == [PASSWORD] and query == {"back": ["a"], "req": ["b"]}
            self.reply(303, headers=[("Location", "/auth/callback" if good else "/")])
        else:
            self.change()

    do_PUT = do_PATCH = do_DELETE = lambda self: self.change()

    def change(self):
        state = self.server.state
        body = self.body()
        token = self.session()
        if token is None:
            return self.json_reply(401, {"error": "signed out"})
        if self.headers.get("Origin") != state["origin"]:
            return self.json_reply(403, {"error": "cross-site request refused (Origin)"})
        if self.headers.get("X-Hearth-CSRF") != f"csrf-{token}":
            return self.json_reply(403, {"error": "missing or wrong CSRF token"})
        state["requests"].append((self.command, self.path, json.loads(body) if body else None))
        status, value = state["answers"].get(self.path, (200, {"id": "new-id", "thread": "new-thread"}))
        if status == "stale-once":
            if token == "session-1":
                return self.json_reply(403, {"error": "sign in again", "code": "recent_sign_in_required"})
            status, value = 200, {"id": "new-id"}
        elif status == "always-stale":
            return self.json_reply(403, {"error": "sign in again", "code": "recent_sign_in_required"})
        self.json_reply(status, value)


class BrowserHelper(unittest.TestCase):
    def setUp(self):
        self.temporary = tempfile.TemporaryDirectory(prefix="hearth-browser-")
        self.addCleanup(self.temporary.cleanup)
        self.xdg = Path(self.temporary.name)
        (self.xdg / "email").write_text("alice@example.test")
        self.server = ThreadingHTTPServer(("127.0.0.1", 0), Stub)
        self.url = f"http://127.0.0.1:{self.server.server_address[1]}"
        self.state = self.server.state = {
            "origin": self.url, "forms": 0, "no_form": False, "sessions": 0,
            "signed_in": [], "requests": [], "answers": {},
        }
        thread = threading.Thread(target=self.server.serve_forever, daemon=True)
        thread.start()
        self.addCleanup(thread.join)
        self.addCleanup(self.server.server_close)
        self.addCleanup(self.server.shutdown)

    def run_helper(self, *words):
        script = 'source "$1"; E2E_SERVER="$2"; shift 2; set -euo pipefail; if "$@"; then echo yes; else echo "no $?"; fi'
        return subprocess.run(
            ["bash", "-c", script, "bash", str(LIBRARY), self.url, *words],
            capture_output=True, text=True, timeout=60,
            env={**os.environ, "E2E_DEX_URL": self.url, "E2E_PASSWORD": PASSWORD},
        )

    def in_browser(self, *words):
        return self.run_helper("e2e_in_browser", str(self.xdg), *words)

    def test_each_command_makes_the_request_the_console_would(self):
        machine = "/api/v1/teams/acme/machines"
        cases = [
            (("machine", "create", "acme/dev", "--image", "ubuntu", "--mem-mib", "512"),
             ("POST", machine, {"name": "dev", "image": "ubuntu", "mem_mib": 512})),
            (("machine", "create", "acme/dev", "--image", "nixos", "--vcpus", "2", "--disk-gib", "3"),
             ("POST", machine, {"name": "dev", "image": "nixos", "vcpus": 2, "disk_gib": 3})),
            (("machine", "stop", "acme/dev"), ("POST", f"{machine}/dev/stop", {})),
            (("machine", "delete", "acme/dev"), ("DELETE", f"{machine}/dev", None)),
            (("machine", "share", "acme/dev", "bob@example.test", "--role", "viewer"),
             ("PUT", f"{machine}/dev/grants/bob@example.test", {"role": "viewer"})),
            (("team", "add", "acme", "bob@example.test", "--role", "member"),
             ("POST", "/api/v1/teams/acme/members", {"email": "bob@example.test", "role": "member"})),
            (("thread", "approve", "t1", "c4"), ("POST", "/api/v1/threads/t1/tool-calls/c4/approve", None)),
            (("routine", "add", "acme/dev", "logger", "* * * * *", "say it", "--mode", "auto"),
             ("POST", f"{machine}/dev/routines",
              {"name": "logger", "schedule": "* * * * *", "message": "say it", "mode": "auto"})),
            (("routine", "pause", "r1"), ("PATCH", "/api/v1/routines/r1", {"enabled": False})),
            (("routine", "run", "r1"), ("POST", "/api/v1/routines/r1/run", None)),
        ]
        for words, expected in cases:
            with self.subTest(words=words):
                self.state["requests"].clear()
                done = self.in_browser(*words)
                self.assertIn("yes", done.stdout, done.stderr)
                self.assertEqual(self.state["requests"], [expected])
        self.assertEqual(self.state["sessions"], 1, "one sign-in serves them all")
        self.assertEqual(self.state["signed_in"], ["alice@example.test"])

    def test_commands_that_print_an_id_print_only_the_id(self):
        added = self.in_browser("routine", "add", "acme/dev", "l", "* * * * *", "m", "--mode", "auto")
        self.assertEqual(added.stdout.split(), ["new-id", "yes"], added.stderr)
        run = self.in_browser("routine", "run", "r1")
        self.assertEqual(run.stdout.split(), ["new-thread", "yes"], run.stderr)

    def test_a_stale_sign_in_signs_in_again_once_and_retries(self):
        path = "/api/v1/teams/acme/members"
        self.state["answers"][path] = ("stale-once", None)
        done = self.in_browser("team", "add", "acme", "bob@example.test", "--role", "member")
        self.assertIn("yes", done.stdout, done.stderr)
        self.assertEqual(self.state["sessions"], 2, "signed in again")
        self.assertEqual(len(self.state["requests"]), 2, "sent again")

    def test_a_sign_in_that_stays_stale_fails_and_says_so(self):
        path = "/api/v1/teams/acme/members"
        self.state["answers"][path] = ("always-stale", None)
        done = self.in_browser("team", "add", "acme", "bob@example.test", "--role", "member")
        self.assertIn("no 1", done.stdout)
        self.assertIn("recent_sign_in_required", done.stderr)
        self.assertEqual(self.state["sessions"], 2, "retried once, not forever")

    def test_a_refusal_fails_and_names_the_reply(self):
        self.state["answers"]["/api/v1/threads/t/tool-calls/c/approve"] = (403, {"error": "not the starter"})
        done = self.in_browser("thread", "approve", "t", "c")
        self.assertIn("no 1", done.stdout)
        self.assertIn("not the starter", done.stderr)

    def test_a_command_with_no_browser_path_is_a_usage_error_not_a_request(self):
        for words in (("machine", "fly", "acme/dev"), ("machine", "stop", "no-slash"),
                      ("machine", "create", "acme/dev", "--wings", "2"),
                      ("team", "add", "acme", "bob@example.test")):
            with self.subTest(words=words):
                self.assertIn("no 2", self.in_browser(*words).stdout)
        self.assertEqual(self.state["requests"], [])

    def test_no_sign_in_form_is_a_failure(self):
        self.state["no_form"] = True
        done = self.in_browser("machine", "stop", "acme/dev")
        self.assertIn("no 1", done.stdout)
        self.assertIn("no sign-in form", done.stderr)
        self.assertEqual(self.state["requests"], [])

    def refused(self, *words):
        return self.run_helper("e2e_refused_in_browser", str(self.xdg), *words).stdout

    def test_only_a_plain_refusal_counts_as_refused(self):
        approve = "/api/v1/threads/t/tool-calls/c/approve"
        self.state["answers"][approve] = (403, {"error": "not the starter"})
        self.assertIn("yes", self.refused("thread", "approve", "t", "c"))

    def test_being_refused_by_the_gate_itself_does_not_count(self):
        approve = "/api/v1/threads/t/tool-calls/c/approve"
        self.state["answers"][approve] = (403, {"error": "use a browser", "code": "browser_required"})
        self.assertIn("no", self.refused("thread", "approve", "t", "c"))

    def test_success_failure_and_typos_do_not_count_as_refused(self):
        approve = "/api/v1/threads/t/tool-calls/c/approve"
        self.assertIn("no", self.refused("thread", "approve", "t", "c"), "it was allowed")
        self.state["answers"][approve] = (500, {"error": "broken"})
        self.assertIn("no", self.refused("thread", "approve", "t", "c"), "a server error")
        self.assertIn("no", self.refused("thread", "fly", "t", "c"), "a typo")
        self.state["no_form"] = True
        (self.xdg / "browser-csrf").unlink()
        self.assertIn("no", self.refused("thread", "approve", "t", "c"), "could not sign in")


class Scripts(unittest.TestCase):
    def test_the_scan_recognizes_a_token_asking(self):
        for line in ('as "$ALICE" machine stop acme/dev', 'as_alice machine create "acme/x"',
                     'as machine delete acme/dev', '"$HEARTH" machine create acme/dev',
                     """bash -c "XDG_CONFIG_HOME='$B' '$HEARTH' thread approve '$T' c4\"""",
                     'as "$WORK/alice" team add acme bob@example.test'):
            self.assertRegex(line, TOKEN_CANNOT)
        for line in ('as "$ALICE" machine start acme/dev', 'as "$ALICE" thread deny "$T" c5',
                     'e2e_in_browser "$ALICE" machine stop acme/dev', 'hh machine stop alpha'):
            self.assertNotRegex(line, TOKEN_CANNOT)

    def test_no_script_asks_a_token_for_what_a_token_cannot_do(self):
        scripts = Path(__file__).parent
        found = [
            f"{path.name}:{number}: {line.strip()}"
            for path in sorted(scripts.glob("*.sh")) + sorted(scripts.glob("lib/*.sh"))
            for number, line in enumerate(path.read_text().splitlines(), 1)
            if TOKEN_CANNOT.search(line)
        ]
        self.assertEqual(found, [], "these need e2e_in_browser")


if __name__ == "__main__":
    unittest.main()
