"""Small, staged coding repositories; no downloads or third-party test runners."""

from dataclasses import dataclass
from pathlib import Path


@dataclass(frozen=True)
class Task:
    name: str
    phases: tuple[str, ...]
    tests: str

    def prepare(self, root: Path) -> None:
        root.mkdir(parents=True, exist_ok=False)
        (root / "app.py").write_text('"""Implement the requested functions here using the Python standard library."""\n')
        (root / "README.md").write_text("\n\n".join(self.phases) + "\n")


TASKS = (
    Task(
        "ledger",
        (
            "In app.py implement cents(text): parse a finite decimal currency amount exactly into integer cents. Reject fractions of a cent with ValueError; support negative and zero amounts. Do not use binary floating point.",
            "Implement balances(rows): rows are dicts with account and amount strings. Return account -> summed integer cents using cents(). Include zero balances. Preserve the input.",
            "Implement deduplicate(rows): each row has id/account/amount. Return first occurrences in original order. Same id with a different account or numeric amount raises ValueError; numerically equivalent amounts are duplicates. Do not modify rows.",
            "Implement transfer(state, source, destination, amount): state maps accounts to integer cents; amount is a positive decimal string. Return a new mapping. Refuse missing source, insufficient balance, or same-account transfer with ValueError. Destination may be new; input must remain unchanged, even on failure.",
            "Implement statement(rows, account): deduplicate, filter by account, and return a list of (id, running_balance_cents) tuples in input order. Handle empty input.",
            "Implement reconcile(expected, observed): mappings contain integer-cent balances. Return a sorted list of (account, observed_minus_expected) for nonzero differences, treating missing accounts as zero. Run all checks and fix any regressions across every earlier phase.",
        ),
        '''import unittest
import app
class Ledger(unittest.TestCase):
 def test_01_cents(self):
  self.assertEqual([app.cents(x) for x in ['12.30','-0.01','0','1.230']], [1230,-1,0,123])
  for x in ['0.001','NaN','Infinity']:
   with self.assertRaises(ValueError): app.cents(x)
 def test_02_balances(self):
  rows=[{'account':'a','amount':'1.01'},{'account':'a','amount':'-1.01'},{'account':'b','amount':'9'}]
  self.assertEqual(app.balances(rows), {'a':0,'b':900}); self.assertEqual(rows[0]['amount'],'1.01')
 def test_03_deduplicate(self):
  a={'id':'x','account':'a','amount':'1.00'}; b=dict(a,amount='1.0')
  self.assertEqual(app.deduplicate([a,b]),[a])
  with self.assertRaises(ValueError): app.deduplicate([a,dict(a,account='b')])
 def test_04_transfer(self):
  state={'a':200}; self.assertEqual(app.transfer(state,'a','b','1.25'), {'a':75,'b':125}); self.assertEqual(state,{'a':200})
  for source,dest,amount in [('a','b','3'),('a','a','1'),('a','b','0'),('x','b','1')]:
   with self.assertRaises(ValueError): app.transfer(state,source,dest,amount)
  self.assertEqual(state,{'a':200})
 def test_05_statement(self):
  rows=[{'id':'x','account':'a','amount':'1.00'},{'id':'x','account':'a','amount':'1.0'},{'id':'y','account':'a','amount':'-0.25'}]
  self.assertEqual(app.statement(rows,'a'), [('x',100),('y',75)]); self.assertEqual(app.statement([],'a'),[])
 def test_06_reconcile(self):
  self.assertEqual(app.reconcile({'a':100,'c':3},{'b':2,'a':125}), [('a',25),('b',2),('c',-3)])
if __name__ == '__main__': unittest.main()
''',
    ),
    Task(
        "dependency-planner",
        (
            "In app.py implement normalize(graph): graph maps package names to dependency-name lists. Return a new mapping of all named packages (including dependency-only names) to sorted unique dependency lists. Do not mutate input.",
            "Implement order(graph): return a topological build order, dependencies first. Whenever multiple nodes are available choose the lexicographically smallest. Raise ValueError for cycles, including self-cycles.",
            "Implement affected(graph, changed): return sorted changed nodes and all transitive dependants, including unknown changed names. Handle cycles without looping.",
            "Implement closure(graph, targets): return a sorted list of targets and all transitive dependencies. Unknown targets are leaves. Handle cycles without looping.",
            "Implement layers(graph): return parallel build layers. Each layer contains all currently dependency-free nodes sorted alphabetically. Raise ValueError for a cycle. Empty graph returns [].",
            "Implement plan(graph, targets): return the lexicographically deterministic topological order of just the targets and their transitive dependencies. Ignore cycles outside that subset; reject cycles inside it. Run all checks and preserve earlier functions.",
        ),
        '''import unittest
import app
G={'web':['api','ui','api'],'api':['db'],'ui':[]}
class Planner(unittest.TestCase):
 def test_01_normalize(self):
  self.assertEqual(app.normalize(G),{'web':['api','ui'],'api':['db'],'ui':[],'db':[]}); self.assertEqual(G['web'],['api','ui','api'])
 def test_02_order(self):
  self.assertEqual(app.order(G),['db','api','ui','web'])
  for g in [{'x':['x']},{'a':['b'],'b':['a']}]:
   with self.assertRaises(ValueError): app.order(g)
 def test_03_affected(self):
  self.assertEqual(app.affected(G,['db','unknown']),['api','db','unknown','web'])
  self.assertEqual(app.affected({'a':['b'],'b':['a']},['a']),['a','b'])
 def test_04_closure(self):
  self.assertEqual(app.closure(G,['api','unknown']),['api','db','unknown'])
  self.assertEqual(app.closure({'a':['b'],'b':['a']},['a']),['a','b'])
 def test_05_layers(self):
  self.assertEqual(app.layers(G),[['db','ui'],['api'],['web']]); self.assertEqual(app.layers({}),[])
  with self.assertRaises(ValueError): app.layers({'x':['x']})
 def test_06_plan(self):
  g=dict(G,bad=['bad']); self.assertEqual(app.plan(g,['api']),['db','api'])
  with self.assertRaises(ValueError): app.plan(g,['bad'])
if __name__ == '__main__': unittest.main()
''',
    ),
    Task(
        "workspace-index",
        (
            "In app.py implement clean_path(path): normalize a POSIX relative file path, collapsing '.' and internal '..'. Reject absolute paths, empty results, NUL, and paths escaping above the root with ValueError. Backslash is an ordinary POSIX filename character.",
            "Implement included(path, patterns): normalize path with clean_path and return False if any fnmatch.fnmatchcase pattern matches it, otherwise True. Matching is case sensitive.",
            "Implement fingerprint(data): accept bytes and return the lowercase SHA256 hex digest. Unicode text is not bytes and must raise TypeError.",
            "Implement manifest(files, patterns): files maps relative paths to bytes. Return normalized included paths mapped to fingerprints. Reject duplicate normalized paths with ValueError rather than silently overwrite; leave input unchanged.",
            "Implement changes(before, after): fingerprint mappings produce {'added': sorted paths, 'removed': sorted paths, 'modified': sorted paths}; unchanged entries appear nowhere. Preserve inputs.",
            "Implement update(before, files, patterns): return (new_manifest, changes(before,new_manifest)). Apply the same path and duplicate checks; preserve both inputs on success or failure. Run all checks and fix earlier regressions.",
        ),
        '''import hashlib
import unittest
import app
class Index(unittest.TestCase):
 def test_01_paths(self):
  self.assertEqual(app.clean_path('a/./b/../c'),'a/c'); self.assertEqual(app.clean_path('a\\\\b'),'a\\\\b')
  for p in ['/a','../a','a/../../b','.','a/..','a\\x00b']:
   with self.assertRaises(ValueError): app.clean_path(p)
 def test_02_included(self):
  self.assertFalse(app.included('src/./x.py',['*.py'])); self.assertTrue(app.included('src/X.PY',['*.py']))
 def test_03_fingerprint(self):
  self.assertEqual(app.fingerprint(b'abc'),hashlib.sha256(b'abc').hexdigest())
  with self.assertRaises(TypeError): app.fingerprint('abc')
 def test_04_manifest(self):
  files={'a/./b':b'x','cache.pyc':b'y'}; self.assertEqual(app.manifest(files,['*.pyc']),{'a/b':app.fingerprint(b'x')}); self.assertEqual(len(files),2)
  with self.assertRaises(ValueError): app.manifest({'a/b':b'x','a/./b':b'y'},[])
 def test_05_changes(self):
  self.assertEqual(app.changes({'b':'1','a':'1','c':'3'},{'b':'2','c':'3','d':'4'}),{'added':['d'],'removed':['a'],'modified':['b']})
 def test_06_update(self):
  before={'a':'old'}; files={'a':b'new','b':b'x'}; new,delta=app.update(before,files,[])
  self.assertEqual(delta,{'added':['b'],'removed':[],'modified':['a']}); self.assertEqual(new,app.manifest(files,[])); self.assertEqual(before,{'a':'old'})
if __name__ == '__main__': unittest.main()
''',
    ),
)
