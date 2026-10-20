from pathlib import Path
import os,subprocess,signal,json,shutil,time,tarfile,hashlib,sys,re
base=Path('/tmp/hearth-p0-20261018');flag=base/'runtime-proof.abort';assert not flag.exists();assert shutil.disk_usage('/').free>=1280*1024**2
roots={}
for label in ['runtime-mutant','runtime']:
 out=base/(label+'-final');assert not out.exists();out.mkdir()
 with tarfile.open('/tmp/hearth-p0-'+label+'-source-20261018.tgz') as arc:arc.extractall(out,filter='data')
 mp=Path('/tmp/hearth-p0-'+label+'-source-manifest.json');manifest=json.loads(mp.read_text());assert all(hashlib.sha256((out/p).read_bytes()).hexdigest()==sha for p,sha in manifest.items());roots[label]=out
started=time.monotonic();minimum=shutil.disk_usage('/').free;results=[]
env=dict(os.environ,RUSTC_WRAPPER='',CARGO_INCREMENTAL='0',CARGO_TARGET_DIR='/home/cno.guest/hearth-target',HEARTH_TEST_DATABASE_URL='host=/var/run/postgresql dbname=postgres',CARGO_TERM_COLOR='never')
command=['cargo','test','--release','--locked','--offline','-j1','--config','profile.release.package.hearth-control.opt-level=0','-p','hearth-control','--features','synthetic-provider']
def run(cmd,root,name,limit):
 global minimum
 log=base/(name+'.log');reason=None;code=None;begin=time.monotonic()
 with log.open('w') as stream:
  proc=subprocess.Popen(cmd,cwd=root,env=env,stdout=stream,stderr=subprocess.STDOUT,start_new_session=True)
  while proc.poll() is None:
   minimum=min(minimum,shutil.disk_usage('/').free)
   reason='host-stop' if flag.exists() else 'guest-capacity-stop' if minimum<1024**3 else 'timeout' if time.monotonic()-begin>limit or time.monotonic()-started>230 else None
   with log.open('rb') as probe:probe.seek(max(0,log.stat().st_size-16384));tail=probe.read()
   if b'Input/output error' in tail or b'No space left on device' in tail:reason='storage-io-stop'
   if reason:
    os.killpg(proc.pid,signal.SIGTERM)
    try:proc.wait(5)
    except subprocess.TimeoutExpired:os.killpg(proc.pid,signal.SIGKILL);proc.wait()
    code=125;break
   time.sleep(1)
  if code is None:code=proc.returncode
 result={'phase':name,'command':cmd,'exit':code,'stop':reason};results.append(result);print(json.dumps(result),flush=True);return code
name='uncertain_native_verification_requires_reconciliation_without_completion'
red=run(command+['--test','provider_runtime','--','--exact',name,'--nocapture'],roots['runtime-mutant'],'runtime-proof-red',100)
text=(base/'runtime-proof-red.log').read_text();red_ok=red==101 and '0 passed; 1 failed' in text and 'the synthetic runtime must preserve the typed uncertain outcome' in text and 'panicked at' in text
if red not in [124,125]:
 green=run(command+['--test','ahp','--test','provider_runtime','--test','gateway_proxy','--no-fail-fast','--','--test-threads=1'],roots['runtime'],'runtime-proof-green',140)
 text=(base/'runtime-proof-green.log').read_text();counts=[dict(zip(['passed','failed','ignored','measured','filtered'],map(int,m))) for m in re.findall(r'test result: \w+\. (\d+) passed; (\d+) failed; (\d+) ignored; (\d+) measured; (\d+) filtered out',text)]
else:green=None;counts=[]
result={'proof_passed':red_ok and green==0 and len(counts)==3 and all(i['passed']>0 and i['failed']==0 for i in counts),'red_expected_assertion':red_ok,'green_counts':counts,'green_passed':sum(i['passed'] for i in counts),'results':results,'guest_min_free':minimum,'guest_final_free':shutil.disk_usage('/').free,'source_manifests':{label:hashlib.sha256(Path('/tmp/hearth-p0-'+label+'-source-manifest.json').read_bytes()).hexdigest() for label in roots}}
unchanged={label:all(hashlib.sha256((root/p).read_bytes()).hexdigest()==sha for p,sha in json.loads(Path('/tmp/hearth-p0-'+label+'-source-manifest.json').read_text()).items()) for label,root in roots.items()}
result['source_unchanged']=unchanged;result['proof_passed']=result['proof_passed'] and all(unchanged.values())
(base/'runtime-proof-results.json').write_text(json.dumps(result,indent=2)+'\n');print(json.dumps(result),flush=True);sys.exit(0 if result['proof_passed'] else 1)
