from pathlib import Path
import os,subprocess,signal,json,shutil,time,tarfile,hashlib,sys,re
base=Path('/tmp/hearth-p0-20261018');out=base/'ruzstd-final';flag=base/'resume-b.abort';assert not flag.exists() and not out.exists();assert shutil.disk_usage('/').free>=1536*1024**2
out.mkdir()
with tarfile.open('/tmp/hearth-p0-ruzstd-source-20261018.tgz') as t:t.extractall(out,filter='data')
manifest=json.loads(Path('/tmp/hearth-p0-ruzstd-source-manifest.json').read_text());assert all(hashlib.sha256((out/p).read_bytes()).hexdigest()==sha for p,sha in manifest.items())
crate=Path('/tmp/hearth-p0-ruzstd-0.9.1.crate');assert hashlib.sha256(crate.read_bytes()).hexdigest()=='69e4ce4a039f42bf25920b95667e4d789e98749ab11bbb8d2c2936f788421bb5'
cache=Path.home()/'.cargo/registry/cache/index.crates.io-1949cf8c6b5b557f/ruzstd-0.9.1.crate';assert cache.parent.is_dir() and not cache.parent.is_symlink()
if cache.exists():assert hashlib.sha256(cache.read_bytes()).hexdigest()==hashlib.sha256(crate.read_bytes()).hexdigest()
else:shutil.copy2(crate,cache)
env=dict(os.environ,RUSTC_WRAPPER='',CARGO_INCREMENTAL='0',CARGO_TARGET_DIR='/home/cno.guest/hearth-target',HEARTH_TEST_DATABASE_URL='host=/var/run/postgresql dbname=postgres',CARGO_TERM_COLOR='never')
targets=['p0_access','p0_reconcile','p0_ssh_limits','service','renders','ahp','http_auth','oidc_verify','web_auth','ssh_certs','people_accounts','provider_runtime','gateway_proxy']
cmd=['cargo','test','--release','--locked','--offline','-j1','--config','profile.release.package.hearth-control.opt-level=0','-p','hearth-control']
for target in targets:cmd+=['--test',target]
cmd+=['--no-fail-fast','--','--test-threads=1'];log=base/'resume-b-tests.log';code=None;reason=None;minimum=shutil.disk_usage('/').free
with log.open('w') as stream:
 proc=subprocess.Popen(cmd,cwd=out,env=env,stdout=stream,stderr=subprocess.STDOUT,start_new_session=True);start=time.monotonic()
 while proc.poll() is None:
  minimum=min(minimum,shutil.disk_usage('/').free)
  reason='host-stop' if flag.exists() else 'guest-capacity-stop' if minimum<1024**3 else 'timeout' if time.monotonic()-start>330 else None
  with log.open('rb') as probe:probe.seek(max(0,log.stat().st_size-16384));tail=probe.read()
  if b'Input/output error' in tail or b'No space left on device' in tail:reason='storage-io-stop'
  if reason:
   os.killpg(proc.pid,signal.SIGTERM)
   try:proc.wait(5)
   except subprocess.TimeoutExpired:os.killpg(proc.pid,signal.SIGKILL);proc.wait()
   code=125;break
  time.sleep(1)
 if code is None:code=proc.returncode
text=log.read_text();counts=[dict(zip(['passed','failed','ignored','measured','filtered'],map(int,m))) for m in re.findall(r'test result: \w+\. (\d+) passed; (\d+) failed; (\d+) ignored; (\d+) measured; (\d+) filtered out',text)]
result={'command':cmd,'exit':code,'stop':reason,'source_manifest_sha256':hashlib.sha256(Path('/tmp/hearth-p0-ruzstd-source-manifest.json').read_bytes()).hexdigest(),'targets':targets,'counts':counts,'passed':sum(i['passed'] for i in counts),'failed':sum(i['failed'] for i in counts),'guest_min_free':minimum,'guest_final_free':shutil.disk_usage('/').free,'source_unchanged':all(hashlib.sha256((out/p).read_bytes()).hexdigest()==sha for p,sha in manifest.items())}
(base/'resume-b-results.json').write_text(json.dumps(result,indent=2)+'\n');print(json.dumps(result),flush=True);sys.exit(0 if code==0 and len(counts)==len(targets) and all(i['passed']>0 and i['failed']==0 for i in counts) else 1)
