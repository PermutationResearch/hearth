import hashlib,json,subprocess,tarfile,time
from pathlib import Path
out=Path('/Volumes/HearthVM/abx-01a16eaa/closure-20261025/compiled-tests')
rows={x['target']:x for x in json.loads((out/'results.json').read_text())}
remote=['limactl','shell','fcnest','--']
results=[]
for target,args,label in [
 ('console_telemetry',['recovery_keeps_committed_progress_once_and_supplies_it_to_the_next_request','--exact','--nocapture'],'console-single'),
 ('console_telemetry',['--nocapture'],'console-parallel'),
 ('routines',['--nocapture'],'routines-parallel'),
 ('fleet_tools',['--nocapture'],'fleet-tools-parallel')]:
 row=rows[target];name=Path(row['path']).name
 with tarfile.open(row['archive']) as t:
  data=t.extractfile(name).read()
 assert hashlib.sha256(data).hexdigest()==row['sha256']
 code='''import sys,os,hashlib,subprocess,time,json
from pathlib import Path
name,digest,label,args=sys.argv[1],sys.argv[2],sys.argv[3],json.loads(sys.argv[4])
root=Path('/run/user/501/hearth-fleet-isolation-01a16eaa');root.mkdir(mode=0o700,exist_ok=True)
p=root/name;assert not p.exists();raw=sys.stdin.buffer.read();assert hashlib.sha256(raw).hexdigest()==digest;p.write_bytes(raw);del raw;p.chmod(0o700)
env={**os.environ,'HEARTH_TEST_DATABASE_URL':Path('/home/cno.guest/.hearth-fleet-test-db-01a16eaa').read_text().strip()}
log=Path('/home/cno.guest/hearth-fleet-closure-evidence/ecda44b77957')/('ssd-'+label+'.log')
t=time.monotonic()
try:
 with log.open('w') as f:r=subprocess.run([str(p),*args],cwd='/home/cno.guest/hearth-fleet-ecda44b77957',env=env,stdout=f,stderr=subprocess.STDOUT,timeout=600)
 print(json.dumps(dict(label=label,returncode=r.returncode,seconds=round(time.monotonic()-t,3),log=str(log),sha256=digest,source_commit='ecda44b779578b00d45d3470f6c40e3df5e34461',conditions='same executable; PostgreSQL16 Mac SSD over loopback SSH; executable in existing exec-enabled user tmpfs; original deadlines')),flush=True)
finally:
 assert hashlib.sha256(p.read_bytes()).hexdigest()==digest;p.unlink()
'''
 r=subprocess.run(remote+['python3','-u','-c',code,name,row['sha256'],label,json.dumps(args)],input=data,capture_output=True)
 del data
 if r.returncode:raise RuntimeError(r.stderr.decode(errors='replace'))
 result=json.loads(r.stdout);raw=subprocess.check_output(remote+['cat',result['log']]);(out/('ssd-'+label+'.log')).write_bytes(raw)
 result['summaries']=[s for s in raw.decode(errors='replace').splitlines() if 'test result:' in s]
 results.append(result);(out/'ssd-isolation.json').write_text(json.dumps(results,indent=2)+'\n');print(json.dumps(result),flush=True)
