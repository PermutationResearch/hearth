import hashlib
import io
import json
import os
from pathlib import Path
import subprocess
import tarfile
import time

OUT = Path('/Volumes/HearthVM/abx-01a16eaa/closure-20261025/compiled-tests')
OUT.mkdir(exist_ok=True)
SOURCE = '/home/cno.guest/hearth-fleet-ecda44b77957'
REMOTE = ['limactl', 'shell', 'fcnest', '--']


def python(code, data=None):
    return subprocess.run(REMOTE + ['python3', '-u', '-c', code], input=data,
                          capture_output=True, check=True).stdout


inventory = '''from pathlib import Path
import os,json
src=Path("/home/cno.guest/hearth-fleet-ecda44b77957");deps=Path("/home/cno.guest/hearth-target/release/deps")
rows=[]
for p in deps.iterdir():
 if not p.is_file() or not os.access(p,os.X_OK) or not 1792913000<=p.stat().st_mtime<=1792914400:continue
 name=p.name.rsplit('-',1)[0]
 if (src/'crates/hearth-control/tests'/(name+'.rs')).is_file():rows.append(dict(target=name,path=str(p),size=p.stat().st_size,mtime_ns=p.stat().st_mtime_ns,inode=p.stat().st_ino))
print(json.dumps(sorted(rows,key=lambda r:r['target'])))
'''
rows=json.loads(python(inventory))
(OUT/'manifest.json').write_text(json.dumps(rows,indent=2)+'\n')
results=[]
for row in rows:
    name=row['target'];path=row['path'];begin=time.monotonic()
    code='''import subprocess,os,json,time,hashlib
from pathlib import Path
r=json.loads(__import__('sys').stdin.read());p=Path(r['path']);s=p.stat()
assert (s.st_ino,s.st_size,s.st_mtime_ns)==(r['inode'],r['size'],r['mtime_ns'])
env={**os.environ,'HEARTH_TEST_DATABASE_URL':'host=/var/run/postgresql dbname=postgres'}
log=Path('/home/cno.guest/hearth-fleet-closure-evidence/ecda44b77957')/(r['target']+'-compiled.log')
with log.open('w') as f:
 t=time.monotonic();x=subprocess.run([str(p),'--nocapture'],cwd='/home/cno.guest/hearth-fleet-ecda44b77957',env=env,stdout=f,stderr=subprocess.STDOUT,timeout=1200)
h=hashlib.sha256()
with p.open('rb') as f:
 for b in iter(lambda:f.read(1024*1024),b''):h.update(b)
print(json.dumps(dict(target=r['target'],path=str(p),log=str(log),returncode=x.returncode,seconds=round(time.monotonic()-t,3),sha256=h.hexdigest())))
'''
    result=json.loads(python(code,json.dumps(row).encode()))
    raw=subprocess.check_output(REMOTE+['cat',result['log']]);(OUT/(name+'.log')).write_bytes(raw)
    result['summaries']=[line for line in raw.decode(errors='replace').splitlines() if 'test result:' in line]
    archive=OUT/(Path(path).name+'.tar')
    with archive.open('xb') as f:
        subprocess.run(REMOTE+['tar','-C',str(Path(path).parent),'-cf','-','--',Path(path).name],stdout=f,check=True)
    h=hashlib.sha256()
    with tarfile.open(archive) as t, t.extractfile(Path(path).name) as f:
        for b in iter(lambda:f.read(1024*1024),b''):h.update(b)
    assert h.hexdigest()==result['sha256']
    result['archive']=str(archive)
    python('''import json,os,sys
r=json.loads(sys.stdin.read());s=os.stat(r['path']);assert (s.st_ino,s.st_size,s.st_mtime_ns)==(r['inode'],r['size'],r['mtime_ns']);os.unlink(r['path']);print('archived exact qualification executable')
''',json.dumps(row).encode())
    results.append(result);(OUT/'results.json').write_text(json.dumps(results,indent=2)+'\n')
    print(json.dumps({k:result[k] for k in ['target','returncode','seconds','summaries']}),flush=True)
print(json.dumps(dict(completed=len(results),failures=sum(x['returncode']!=0 for x in results))),flush=True)
