#!/usr/bin/env python3
"""Validate saved comparison evidence; no downloads, evaluator or VM needed."""
import hashlib,json,pathlib,sys
p=pathlib.Path(sys.argv[1])
for f in p.glob('*.json'):json.loads(f.read_text())
rows=json.load(open(p/'runs.json'));assert len(rows)==42
success=[r for r in rows if not r['label'].startswith('failure-')]
assert len(success)==36 and all(r['exit']==0 and r['guard'] is None for r in success)
fail=[r for r in rows if r['label'].startswith('failure-')];assert len(fail)==6 and all(r['exit']==1 for r in fail)
summary=json.load(open(p/'summary.json'));assert summary['source_hashes_unchanged']
assert all(r['paths_match'] and r['all_succeeded'] for r in summary['path_checks'].values())
warm=json.load(open(p/'precise-warm.json'));assert len(warm)==15 and all(r['exit']==0 for r in warm)
assert len({r['stdout'] for r in success if r['label'].startswith(('warm-','uncached-'))}|{r['stdout'] for r in warm})==1
for regime in ('warm','uncached'):
 for profile in ('nix','iets-1','iets-4'):
  assert summary['benchmarks'][regime+'-'+profile]['n']==3
native=[l for l in (p/'native-audit.execve').read_text().splitlines() if 'execve(' in l]
assert len(native)==1 and '"/home/cno.guest/hearth-iets-spike-20261018/iets"' in native[0]
hashes=json.load(open(p/'source-hashes.json'));assert hashes=={f.name:hashlib.sha256(f.read_bytes()).hexdigest() for f in (p/'flake').iterdir()}
assert json.load(open(p/'environment.json'))['overcommit_restored']=='0'
failures=json.load(open(p/'failure-summary.json'));assert len(failures)==6
assert {(x['case'],x['errors'][0].get('code')) for x in failures if x['client']=='iets-1'}=={('missing-attr','missing-attr'),('type-error','throw'),('syntax-error','parse')}
assert all(not e.get('hint') for x in failures for e in x['errors'])
assert 'ENOMEM' in (p/'startup.strace').read_text()
assert 'overcommit=0' in (p/'cleanup.txt').read_text()
print('PASS: 36 success checks, 6 expected failures, 15 precise samples; paths, source hashes, native execution, error fields and restored setting')
