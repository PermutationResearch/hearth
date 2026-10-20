from pathlib import Path
import os,subprocess,signal,shutil,time,tarfile,json,re,sys
base=Path('/tmp/hearth-filesystem-20261018');base.mkdir(exist_ok=True);out=base/'red';out.mkdir();flag=base/'red.abort'
assert not flag.exists()
with tarfile.open('/tmp/hearth-fs-red-20261018.tgz') as t:t.extractall(out,filter='data')
env=dict(os.environ,RUSTC_WRAPPER='',CARGO_INCREMENTAL='0',CARGO_TARGET_DIR='/home/cno.guest/hearth-target',CARGO_TERM_COLOR='never')
log=base/'red.log';codes=[];reason=None;start=time.monotonic();minimum=shutil.disk_usage('/').free
with log.open('w') as stream:
 for cmd in [['cargo','generate-lockfile','--offline'],['cargo','test','--release','--locked','--offline','-j1','-p','hearth-host','--test','filesystem_isolation','--','--test-threads=1']]:
  proc=subprocess.Popen(cmd,cwd=out,env=env,stdout=stream,stderr=subprocess.STDOUT,start_new_session=True)
  while proc.poll() is None:
   minimum=min(minimum,shutil.disk_usage('/').free)
   reason='host-abort' if flag.exists() else 'guest-capacity' if minimum<1024**3 else 'timeout' if time.monotonic()-start>100 else None
   if reason:
    os.killpg(proc.pid,signal.SIGTERM)
    try:proc.wait(3)
    except subprocess.TimeoutExpired:os.killpg(proc.pid,signal.SIGKILL);proc.wait()
    break
   time.sleep(.5)
  codes.append(proc.returncode)
  if reason or (len(codes)==1 and proc.returncode):break
text=log.read_text();result={'codes':codes,'stop':reason,'guest_min_free':minimum,'guest_final_free':shutil.disk_usage('/').free,'intended_failures':text.count('guest filesystem was parsed on the host:')}
(base/'red-results.json').write_text(json.dumps(result,indent=2)+'\n');print(text);print(json.dumps(result));sys.exit(0 if codes==[0,101] and result['intended_failures']==3 and reason is None else 1)
