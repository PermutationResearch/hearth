from pathlib import Path
import os,subprocess,signal,shutil,time,tarfile,json,re,sys,hashlib
base=Path('/tmp/hearth-filesystem-20261018');out=base/'ownership-mutant';out.mkdir();flag=base/'ownership.abort';assert not flag.exists()
with tarfile.open('/tmp/hearth-fs-ownership-mutant-20261018.tgz') as t:t.extractall(out,filter='data')
original=base/'green4';shutil.copy2(original/'Cargo.lock',out/'Cargo.lock')
env=dict(os.environ,RUSTC_WRAPPER='',CARGO_INCREMENTAL='0',CARGO_TARGET_DIR='/home/cno.guest/hearth-target',CARGO_TERM_COLOR='never');start=time.monotonic();minimum=shutil.disk_usage('/').free;results=[]
cmd=['cargo','test','--release','--locked','--offline','-j1','-p','hearth-host','--test','filesystem_recovery','uncertain_helper_blocks_every_disk_writer_and_retains_evidence_after_reboot','--','--exact','--test-threads=1']
for label,source,expected in [('ownership-red',out,101),('ownership-original-green',original,0)]:
 log=base/(label+'.log');reason=None
 with log.open('w') as stream:
  proc=subprocess.Popen(cmd,cwd=source,env=env,stdout=stream,stderr=subprocess.STDOUT,start_new_session=True)
  while proc.poll() is None:
   minimum=min(minimum,shutil.disk_usage('/').free);reason='host-abort' if flag.exists() else 'guest-capacity' if minimum<1024**3 else 'deadline' if time.monotonic()-start>25 else None
   if reason:
    os.killpg(proc.pid,signal.SIGTERM)
    try:proc.wait(3)
    except subprocess.TimeoutExpired:os.killpg(proc.pid,signal.SIGKILL);proc.wait()
    break
   time.sleep(.25)
 text=log.read_text();counts=re.findall(r'test result: \w+\. (\d+) passed; (\d+) failed;',text);intended=('assertion failed: host.start("beta").is_err()' in text) if expected else ('1 passed; 0 failed;' in text)
 results.append({'label':label,'exit':proc.returncode,'expected_exit':expected,'stop':reason,'counts':counts,'intended':intended});print(text,flush=True)
 if reason or proc.returncode!=expected or not intended:break
result={'results':results,'guest_min_free':minimum,'guest_final_free':shutil.disk_usage('/').free,'command':cmd};(base/'ownership-results.json').write_text(json.dumps(result,indent=2)+'\n');print(json.dumps(result),flush=True)
sys.exit(0 if len(results)==2 and all(i['stop'] is None and i['exit']==i['expected_exit'] and i['intended'] for i in results) else 1)
