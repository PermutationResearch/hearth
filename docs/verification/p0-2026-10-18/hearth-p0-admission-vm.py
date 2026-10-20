from pathlib import Path
import os,subprocess,signal,json,shutil,time,tarfile,hashlib,sys
base=Path('/tmp/hearth-p0-20261018');original=base/'final';mutant=base/'admission-mutant';flag=base/'admission.abort'
assert not flag.exists() and not mutant.exists()
manifest=json.loads((base/'integration-source-manifest.json').read_text())
assert all(hashlib.sha256((original/p).read_bytes()).hexdigest()==sha for p,sha in manifest.items())
mutant.mkdir()
with tarfile.open('/tmp/hearth-p0-admission-mutant.tgz') as arc:arc.extractall(mutant,filter='data')
env=dict(os.environ,RUSTC_WRAPPER='',CARGO_INCREMENTAL='0',CARGO_TARGET_DIR='/home/cno.guest/hearth-target',HEARTH_TEST_DATABASE_URL='host=/var/run/postgresql dbname=postgres',CARGO_TERM_COLOR='never')
tests=['a_durable_cancel_request_stops_later_calls_even_without_a_local_signal','a_remote_cancel_uses_the_locked_state_when_a_run_pauses_concurrently','a_persisted_verify_reconciliation_flag_survives_failure_to_finish_the_turn']
results=[]
def run(cmd,cwd,name,limit=100):
 path=base/(name+'.log')
 with path.open('w') as log:
  proc=subprocess.Popen(cmd,cwd=cwd,env=env,stdout=log,stderr=subprocess.STDOUT,start_new_session=True);start=time.monotonic()
  while proc.poll() is None:
   reason='host-stop' if flag.exists() else 'guest-space' if shutil.disk_usage('/').free<1024**3 else 'timeout' if time.monotonic()-start>limit else None
   tail=path.read_bytes()[-16384:]
   if b'Input/output error' in tail or b'No space left on device' in tail:reason='storage-io'
   if reason:
    os.killpg(proc.pid,signal.SIGTERM)
    try:proc.wait(5)
    except subprocess.TimeoutExpired:os.killpg(proc.pid,signal.SIGKILL);proc.wait()
    results.append({'phase':name,'exit':125,'stop':reason});return 125
   time.sleep(1)
  results.append({'phase':name,'exit':proc.returncode});print(json.dumps(results[-1]),flush=True);return proc.returncode

def build(root,name):
 cmd=['cargo','test','--release','--locked','--offline','-j1','--config','profile.release.package.hearth-control.opt-level=0','-p','hearth-control','--test','thread_tools','--no-run','--message-format=json']
 rc=run(cmd,root,name)
 if rc:return None
 for line in (base/(name+'.log')).read_text().splitlines():
  try:item=json.loads(line)
  except ValueError:continue
  if item.get('reason')=='compiler-artifact' and item.get('target',{}).get('name')=='thread_tools' and item.get('executable'):binary=item['executable']
 return binary
ok=False
try:
 binary=build(mutant,'admission-mutant-build')
 if binary:
  red=[]
  for i,test in enumerate(tests):
   name=f'admission-red-{i+1}';rc=run([binary,'--exact',test,'--nocapture'],mutant,name,30);log=(base/(name+'.log')).read_text();red.append(rc==101 and '1 failed' in log and 'panicked at' in log and '0 passed' in log)
  ok=all(red)
finally:
 binary=build(original,'admission-original-build') if not flag.exists() and shutil.disk_usage('/').free>=1024**3 else None
 green=[]
 if binary:
  for i,test in enumerate(tests):
   name=f'admission-green-{i+1}';rc=run([binary,'--exact',test,'--nocapture'],original,name,30);log=(base/(name+'.log')).read_text();green.append(rc==0 and '1 passed' in log and '0 failed' in log)
 ok=ok and len(green)==3 and all(green)
 (base/'admission-results.json').write_text(json.dumps({'proof_passed':ok,'results':results,'guest_free':shutil.disk_usage('/').free},indent=2)+'\n')
 print('proof_passed',ok,'guest_free',shutil.disk_usage('/').free,flush=True)
sys.exit(0 if ok else 1)
