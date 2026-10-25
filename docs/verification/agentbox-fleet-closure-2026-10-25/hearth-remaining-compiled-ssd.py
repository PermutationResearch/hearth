import hashlib,io,json,subprocess,tarfile
from pathlib import Path
out=Path('/Volumes/HearthVM/abx-01a16eaa/closure-20261025/compiled-tests')
old=json.loads((out/'results.json').read_text());done={r['target'] for r in old}
rows=[r for r in json.loads((out/'manifest.json').read_text()) if r['target'] not in done]
remote=['limactl','shell','fcnest','--'];results=[]
for row in rows:
 name=Path(row['path']).name
 check='''import sys,json,hashlib;from pathlib import Path;r=json.loads(sys.argv[1]);p=Path(r['path']);s=p.stat();assert (s.st_ino,s.st_size,s.st_mtime_ns)==(r['inode'],r['size'],r['mtime_ns']);print(hashlib.sha256(p.read_bytes()).hexdigest())'''
 digest=subprocess.check_output(remote+['python3','-c',check,json.dumps(row)],text=True).strip()
 archive=out/(name+'.tar')
 if not archive.exists():
  with archive.open('xb') as f:subprocess.run(remote+['tar','-C',str(Path(row['path']).parent),'-cf','-','--',name],stdout=f,check=True)
 with tarfile.open(archive) as t:data=t.extractfile(name).read()
 assert hashlib.sha256(data).hexdigest()==digest
 code='''import sys,json,hashlib,os,subprocess,time
from pathlib import Path
r=json.loads(sys.argv[1]);digest=sys.argv[2];root=Path('/run/user/501/hearth-fleet-isolation-01a16eaa');root.mkdir(mode=0o700,exist_ok=True);p=root/Path(r['path']).name;assert not p.exists();raw=sys.stdin.buffer.read();assert hashlib.sha256(raw).hexdigest()==digest;p.write_bytes(raw);del raw;p.chmod(0o700)
env={**os.environ,'HEARTH_TEST_DATABASE_URL':Path('/home/cno.guest/.hearth-fleet-test-db-01a16eaa').read_text().strip()};log=Path('/home/cno.guest/hearth-fleet-closure-evidence/ecda44b77957')/('ssd-'+r['target']+'-remaining.log');t=time.monotonic()
try:
 with log.open('w') as f:x=subprocess.run([str(p),'--nocapture'],cwd='/home/cno.guest/hearth-fleet-ecda44b77957',env=env,stdout=f,stderr=subprocess.STDOUT,timeout=900)
 print(json.dumps(dict(target=r['target'],sha256=digest,source_commit='ecda44b779578b00d45d3470f6c40e3df5e34461',returncode=x.returncode,seconds=round(time.monotonic()-t,3),log=str(log),conditions='private SSD PostgreSQL16 via loopback; original binary/deadlines; executable in user tmpfs')),flush=True)
finally:p.unlink()
'''
 r=subprocess.run(remote+['python3','-u','-c',code,json.dumps(row),digest],input=data,capture_output=True);del data
 assert r.returncode==0,r.stderr.decode(errors='replace')
 result=json.loads(r.stdout);raw=subprocess.check_output(remote+['cat',result['log']]);(out/('ssd-'+row['target']+'-remaining.log')).write_bytes(raw);result['summaries']=[s for s in raw.decode(errors='replace').splitlines() if 'test result:' in s];result['archive']=str(archive)
 results.append(result);(out/'remaining-ssd-results.json').write_text(json.dumps(results,indent=2)+'\n');print(json.dumps(result),flush=True)
 # The exact pre-existing executable is cold archived and every byte verified.
 unlink='''import sys,json;from pathlib import Path;r=json.loads(sys.argv[1]);p=Path(r['path']);s=p.stat();assert (s.st_ino,s.st_size,s.st_mtime_ns)==(r['inode'],r['size'],r['mtime_ns']);p.unlink()'''
 subprocess.run(remote+['python3','-c',unlink,json.dumps(row)],check=True)
