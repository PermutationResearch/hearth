"""Harness contract tests. Scripted endpoints here never establish model quality."""

from contextlib import contextmanager
import io
import json
import os
from pathlib import Path
import tempfile
from types import SimpleNamespace
import unittest
from unittest.mock import patch

import benchmark
from workloads import TASKS


SOLUTIONS = (
    '''from decimal import Decimal
def cents(text):
 value=Decimal(text)*100
 if not value.is_finite() or value != value.to_integral_value(): raise ValueError('invalid cents')
 return int(value)
def balances(rows):
 result={}
 for row in rows: result[row['account']]=result.get(row['account'],0)+cents(row['amount'])
 return result
def deduplicate(rows):
 result=[]; seen={}
 for row in rows:
  identity=(row['account'],cents(row['amount']))
  if row['id'] in seen:
   if seen[row['id']] != identity: raise ValueError('conflicting id')
  else: seen[row['id']]=identity; result.append(row)
 return result
def transfer(state,source,destination,amount):
 n=cents(amount)
 if n <= 0 or source == destination or source not in state or state[source]<n: raise ValueError('invalid transfer')
 result=dict(state); result[source]-=n; result[destination]=result.get(destination,0)+n
 return result
def statement(rows,account):
 result=[]; balance=0
 for row in deduplicate(rows):
  if row['account'] == account: balance+=cents(row['amount']); result.append((row['id'],balance))
 return result
def reconcile(expected,observed):
 return [(k,observed.get(k,0)-expected.get(k,0)) for k in sorted(expected.keys()|observed.keys()) if observed.get(k,0)!=expected.get(k,0)]
''',
    '''import heapq
def normalize(graph):
 result={key:sorted(set(value)) for key,value in graph.items()}
 for key in list(result):
  for dep in result[key]: result.setdefault(dep,[])
 return result
def order(graph):
 graph=normalize(graph); ready=[key for key,value in graph.items() if not value]; heapq.heapify(ready); result=[]
 while ready:
  node=heapq.heappop(ready); result.append(node)
  for key,deps in graph.items():
   if node in deps:
    deps.remove(node)
    if not deps: heapq.heappush(ready,key)
 if len(result)!=len(graph): raise ValueError('cycle')
 return result
def affected(graph,changed):
 seen=set(changed)
 while True:
  previous=len(seen); seen.update(key for key,deps in graph.items() if set(deps)&seen)
  if len(seen)==previous: return sorted(seen)
def closure(graph,targets):
 seen=set(); todo=list(targets)
 while todo:
  node=todo.pop()
  if node not in seen: seen.add(node); todo.extend(graph.get(node,[]))
 return sorted(seen)
def layers(graph):
 graph=normalize(graph); result=[]
 while graph:
  ready=sorted(key for key,deps in graph.items() if not deps)
  if not ready: raise ValueError('cycle')
  result.append(ready); graph={key:sorted(set(deps)-set(ready)) for key,deps in graph.items() if key not in ready}
 return result
def plan(graph,targets):
 return order({key:graph.get(key,[]) for key in closure(graph,targets)})
''',
    '''import fnmatch
import hashlib
def clean_path(path):
 if path.startswith('/') or '\\x00' in path: raise ValueError('invalid path')
 parts=[]
 for part in path.split('/'):
  if part in ('','.'): continue
  if part == '..':
   if not parts: raise ValueError('escape')
   parts.pop()
  else: parts.append(part)
 if not parts: raise ValueError('empty')
 return '/'.join(parts)
def included(path,patterns):
 path=clean_path(path)
 return not any(fnmatch.fnmatchcase(path,p) for p in patterns)
def fingerprint(data):
 if not isinstance(data,bytes): raise TypeError('bytes required')
 return hashlib.sha256(data).hexdigest()
def manifest(files,patterns):
 result={}; seen=set()
 for path,data in files.items():
  path=clean_path(path)
  if path in seen: raise ValueError('duplicate')
  seen.add(path)
  if included(path,patterns): result[path]=fingerprint(data)
 return result
def changes(before,after):
 return {'added':sorted(after.keys()-before.keys()),'removed':sorted(before.keys()-after.keys()),'modified':sorted(key for key in before.keys()&after.keys() if before[key]!=after[key])}
def update(before,files,patterns):
 new=manifest(files,patterns)
 return new,changes(before,new)
''',
)


@contextmanager
def response(value):
    yield io.BytesIO(json.dumps(value).encode())


class HarnessTests(unittest.TestCase):
    def test_graders_reject_empty_accept_reference_and_detect_regression(self):
        for task, solution in zip(TASKS, SOLUTIONS):
            with self.subTest(task=task.name), tempfile.TemporaryDirectory() as temporary:
                root = Path(temporary) / "repo"
                task.prepare(root)
                self.assertNotEqual(benchmark.check(task, root, 6)["exit_code"], 0)
                (root / "app.py").write_text(solution)
                grade = benchmark.check(task, root, 6)
                self.assertEqual(grade["exit_code"], 0, grade["output"])
                self.assertIn("Ran 6 tests", grade["output"])
                last_function = ("reconcile", "plan", "update")[TASKS.index(task)]
                (root / "app.py").write_text(solution + f"\ndef {last_function}(*args): return None\n")
                self.assertNotEqual(benchmark.check(task, root, 6)["exit_code"], 0)
                self.assertEqual(benchmark.check(task, root, 1)["exit_code"], 0)

    def endpoint(self):
        return benchmark.Endpoint(SimpleNamespace(base_url="http://localhost:8000/v1", model="fixture",
                                                  max_tokens=100, timeout=1))

    def test_endpoint_that_ignores_akv_is_refused(self):
        value = {"choices": [{"message": {"content": "OK"}}], "usage": {"prompt_tokens": 100}}
        with patch("urllib.request.urlopen", return_value=response(value)):
            endpoint = self.endpoint()
            with self.assertRaisesRegex(RuntimeError, "did not report executed AKV"):
                endpoint.preflight()
            self.assertEqual(len(endpoint.requests), 1)

    def test_rejected_probe_still_records_that_a_response_was_observed(self):
        value = {"choices": [{"message": {"content": "OK"}}], "usage": {}}
        with tempfile.TemporaryDirectory() as temporary, patch("urllib.request.urlopen", return_value=response(value)):
            args = SimpleNamespace(base_url="http://localhost:8000/v1", model="fixture", max_tokens=10,
                                   timeout=1, driver=Path(__file__), output=Path(temporary),
                                   view_bytes=128000, retain=12, reposition_every=12)
            result = benchmark.comparison(args)
        self.assertTrue(result["inference_attempted"])
        self.assertTrue(result["inference_executed"])
        self.assertIn("did not report executed AKV", result["error"])
        self.assertEqual(result["runs"], [])

    def test_probe_accepts_executed_counters_and_preserves_raw_usage(self):
        usage = {"prompt_tokens": 100, "prompt_tokens_details": {"drop_skipped_tokens": 3, "repos_tokens": 97}}
        value = {"choices": [{"message": {"content": "OK"}}], "usage": usage}
        with patch("urllib.request.urlopen", return_value=response(value)):
            endpoint = self.endpoint()
            endpoint.preflight()
            self.assertEqual(endpoint.requests[0]["usage"], usage)
            self.assertEqual(endpoint.requests[0]["request"]["drop_message"], {"4": [2]})

    def test_failed_model_request_is_recorded_once_without_retry(self):
        with patch("urllib.request.urlopen", side_effect=TimeoutError("fixture timeout")) as send:
            endpoint = self.endpoint()
            with self.assertRaises(TimeoutError):
                endpoint.call(endpoint.payload([]), "agent")
            self.assertEqual(send.call_count, 1)
            self.assertEqual(endpoint.requests[0]["error"], "fixture timeout")

    def test_request_evidence_does_not_change_when_conversation_grows(self):
        value = {"choices": [{"message": {"content": "OK"}}]}
        messages = [{"role": "user", "content": "first"}]
        with patch("urllib.request.urlopen", return_value=response(value)):
            endpoint = self.endpoint()
            endpoint.call(endpoint.payload(messages), "agent")
        messages.append({"role": "assistant", "content": "later"})
        evidence = endpoint.requests[0]
        self.assertEqual(len(evidence["request"]["messages"]), 1)
        self.assertEqual(benchmark.digest(evidence["request"]), evidence["request_sha256"])

    def test_grader_uses_current_source_after_same_size_same_timestamp_edit(self):
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary) / "repo"
            TASKS[0].prepare(root)
            source = root / "app.py"
            source.write_text(SOLUTIONS[0])
            before = source.stat()
            self.assertEqual(benchmark.check(TASKS[0], root, 6)["exit_code"], 0)
            edited = SOLUTIONS[0].replace("return int(value)", "return int(0    )")
            self.assertEqual(len(edited), len(SOLUTIONS[0]))
            source.write_text(edited)
            os.utime(source, ns=(before.st_atime_ns, before.st_mtime_ns))
            grade = benchmark.check(TASKS[0], root, 6)
            self.assertNotEqual(grade["exit_code"], 0, "grader reused stale passing bytecode")

    def test_tool_seam_keeps_grader_and_other_paths_unwritable(self):
        task = TASKS[0]
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary) / "repo"
            task.prepare(root)
            call = {"function": {"name": "write_file", "arguments":
                    json.dumps({"path": "../outside.py", "content": "bad"})}}
            with self.assertRaisesRegex(ValueError, "unavailable path"):
                benchmark.use_tool(call, task, root, [])
            self.assertFalse((Path(temporary) / "outside.py").exists())

    def test_both_arms_run_same_staged_task_but_short_run_is_not_long_evidence(self):
        executable = Path(os.environ["HEARTH_AKV_DRIVER"])
        task = TASKS[0]
        for arm in ("optchat", "akv"):
            with self.subTest(arm=arm), tempfile.TemporaryDirectory() as temporary:
                class ScriptedEndpoint:
                    requests = []
                    count = 0
                    def payload(self, messages, tools=None):
                        return {"messages": messages, "tools": tools or []}
                    def call(self, payload, kind):
                        self.requests.append({"kind": kind, "usage": None})
                        self.count += 1
                        if kind == "compressor":
                            return {"content": "FIXTURE ONLY prior task facts; retrieve originals."}
                        if self.count % 2:
                            return {"tool_calls": [{"id": str(self.count), "type": "function", "function": {
                                "name": "write_file", "arguments": json.dumps({"path": "app.py", "content": SOLUTIONS[0]})}}]}
                        return {"content": "Fixture phase complete."}
                args = SimpleNamespace(driver=executable, view_bytes=128000, max_steps=4, retain=12, reposition_every=12)
                result = benchmark.run_arm(args, ScriptedEndpoint(), task, arm, Path(temporary) / "repo")
                self.assertEqual(result["status"], "completed", result.get("error"))
                self.assertEqual(result["acceptance"]["exit_code"], 0)
                self.assertFalse(result["long_context_exercised"])
                self.assertIsNone(result["cost_usd"])


if __name__ == "__main__":
    unittest.main()
